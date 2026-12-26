// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cancellation, pause gates and the latest reference-star selection.

use ferrosky_core::CancellationToken;
use tokio::sync::watch;

use super::PaEvent;
use crate::workflow::seams::PaError;

#[derive(Clone, Copy, Debug, Default)]
struct Pause {
    active: bool,
    /// Pauses requested so far: a short one leaves a trace here.
    count: u64,
}

/// Commands for a live alignment session, safe to clone across tasks.
#[derive(Clone, Debug)]
pub struct PaControl {
    cancellation: CancellationToken,
    paused: watch::Sender<Pause>,
    selection: watch::Sender<Option<[f64; 2]>>,
}

impl PaControl {
    /// Bind the session to a cancellation token.
    #[must_use]
    pub fn new(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            paused: watch::channel(Pause::default()).0,
            selection: watch::channel(None).0,
        }
    }

    /// Suspend acquisition at the next operation boundary.
    pub fn pause(&self) {
        self.paused.send_if_modified(|pause| {
            let begins = !pause.active;
            if begins {
                pause.active = true;
                pause.count += 1;
            }
            begins
        });
    }

    /// Continue a paused session.
    pub fn resume(&self) {
        self.paused.send_modify(|pause| pause.active = false);
    }

    /// Whether pause has been requested.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.borrow().active
    }

    /// Pauses requested so far.
    pub(super) fn pauses(&self) -> u64 {
        self.paused.borrow().count
    }

    /// Wait for the first pause after the first `seen` ones.
    pub(super) async fn paused_after(&self, seen: u64) {
        let mut paused = self.paused.subscribe();
        if paused.wait_for(|pause| pause.count != seen).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Select a zero-based pixel to track on the latest solved image.
    pub fn select_reference(&self, point: [f64; 2]) -> Result<(), PaError> {
        if !point.iter().all(|axis| axis.is_finite() && *axis >= 0.0) {
            return Err(PaError::Invalid("reference-star coordinates"));
        }
        self.selection.send_replace(Some(point));
        Ok(())
    }

    /// Cancel acquisition and request safe motion cleanup.
    pub fn stop(&self) {
        self.cancellation.cancel();
    }

    /// The token shared by acquisition and its device adapters.
    #[must_use]
    pub const fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub(super) fn take_reference(&self) -> Option<[f64; 2]> {
        let mut point = None;
        self.selection.send_if_modified(|latest| {
            point = latest.take();
            point.is_some()
        });
        point
    }

    pub(super) async fn ready(
        &self,
        emit: &mut (impl FnMut(PaEvent) + Send),
    ) -> Result<(), PaError> {
        let mut paused = self.paused.subscribe();
        if paused.borrow_and_update().active {
            emit(PaEvent::Progress {
                status: "paused",
                fraction: None,
            });
        }
        while paused.borrow_and_update().active {
            tokio::select! {
                biased;
                () = self.cancellation.cancelled() => return Err(PaError::Cancelled),
                result = paused.changed() => result.map_err(|_| PaError::Cancelled)?,
            }
        }
        self.check()
    }

    pub(super) fn check(&self) -> Result<(), PaError> {
        if self.cancellation.is_cancelled() {
            return Err(PaError::Cancelled);
        }
        Ok(())
    }

    pub(super) async fn delay(&self, duration: std::time::Duration) -> Result<(), PaError> {
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => Err(PaError::Cancelled),
            () = tokio::time::sleep(duration) => Ok(()),
        }
    }
}
