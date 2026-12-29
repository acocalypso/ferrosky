// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Phased shutdown and process signals.
//!
//! Order (ARCHITECTURE section 13, trimmed to what M1 has): stop accepting work, cancel jobs,
//! flush the save queue, disconnect devices, flush profiles. Every phase has a time limit so
//! the whole sequence stays within the caller's budget.

use crate::core::CoreHandle;
use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use tokio::time::Instant;

/// Total time allowed between a signal and process exit.
pub const BUDGET: Duration = Duration::from_secs(5);
/// Part of [`BUDGET`] given to the API server to drain connections.
pub const SERVER_GRACE: Duration = Duration::from_millis(1500);

/// Completes on Ctrl-C (all platforms) or SIGTERM (Unix) / console close and shutdown events
/// (Windows).
pub async fn signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        match (ctrl_break(), ctrl_close(), ctrl_shutdown()) {
            (Ok(mut brk), Ok(mut close), Ok(mut shut)) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = brk.recv() => {}
                    _ = close.recv() => {}
                    _ = shut.recv() => {}
                }
            }
            _ => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Time the other instances of the computer get beyond [`BUDGET`].
const OTHERS: Duration = Duration::from_secs(3);

async fn phase<F: Future>(name: &str, limit: Duration, fut: F) {
    let t = Instant::now();
    if tokio::time::timeout(limit, fut).await.is_err() {
        tracing::warn!(
            phase = name,
            limit_ms = limit.as_millis(),
            "shutdown phase timed out"
        );
    } else {
        tracing::debug!(
            phase = name,
            took_ms = t.elapsed().as_millis(),
            "shutdown phase done"
        );
    }
}

/// Stop the core: cancel the shutdown token, cancel jobs, flush images, disconnect devices,
/// flush profiles. Returns within `budget` (plus scheduling slack).
pub async fn shutdown(core: &CoreHandle, budget: Duration) {
    let deadline = Instant::now() + budget;
    let left = || deadline.saturating_duration_since(Instant::now());
    core.shutdown_token().cancel();
    core.instances().close();
    // Its axes stop before anything waits for a job to end.
    core.polar_adjuster().request_stop();

    phase(
        "jobs",
        budget.mul_f64(0.3),
        core.jobs().cancel_all(budget.mul_f64(0.3)),
    )
    .await;
    phase("polar adjuster", left().mul_f64(0.3), async {
        if let Err(error) = core.polar_adjuster().disconnect().await {
            tracing::error!(%error, "the polar adjuster did not confirm its stop");
        }
    })
    .await;
    let plugins = left().mul_f64(0.3);
    phase(
        "plugins",
        plugins + Duration::from_millis(200),
        core.plugins().stop_all(plugins),
    )
    .await;
    phase("guider", left().mul_f64(0.25), core.guider().shutdown()).await;
    phase("imaging", left().mul_f64(0.35), core.imaging().flush()).await;
    // Keep a slice for the profile flush.
    let reserve = Duration::from_millis(300).min(left().mul_f64(0.3));
    phase(
        "equipment",
        left().saturating_sub(reserve),
        core.equipment().shutdown(),
    )
    .await;
    phase("indi", left().saturating_sub(reserve), core.stop_indi()).await;
    phase("profiles", left(), async {
        if let Err(e) = core.profiles().flush().await {
            tracing::error!(error = %e, "could not flush profiles");
        }
    })
    .await;
    // The other instances have had the same time; the next start needs their ports and devices.
    phase("instances", left() + OTHERS, core.instances().ended()).await;
}
/// What the launcher should do after the running daemon has shut down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunExit {
    /// Exit successfully.
    Stop,
    /// Start a new daemon run after releasing the instance and listener.
    Restart,
}

#[derive(Default)]
pub(crate) struct ExitRequest(AtomicU8);

impl ExitRequest {
    pub(crate) fn request(&self, action: RunExit) -> bool {
        let value = match action {
            RunExit::Stop => 1,
            RunExit::Restart => 2,
        };
        match self
            .0
            .compare_exchange(0, value, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(existing) => existing == value,
        }
    }

    pub(crate) fn outcome(&self) -> RunExit {
        if self.0.load(Ordering::Acquire) == 2 {
            RunExit::Restart
        } else {
            RunExit::Stop
        }
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;

    #[test]
    fn exit_action_is_idempotent_and_cannot_be_replaced() {
        let exit = ExitRequest::default();
        assert!(exit.request(RunExit::Restart));
        assert!(exit.request(RunExit::Restart));
        assert!(!exit.request(RunExit::Stop));
        assert_eq!(exit.outcome(), RunExit::Restart);
    }
}
