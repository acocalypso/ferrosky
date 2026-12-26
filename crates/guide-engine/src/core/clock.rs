// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/IClock.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/VirtualClock.cs

//! Time source for the engine so tests and the simulator can run in virtual time.
//!
//! The C# extension `ClockExtensions.NowSeconds` (in `VirtualClock.cs`) is the
//! [`Clock::now_seconds`] trait method here; [`VirtualClock`](crate::simulation::virtual_clock::VirtualClock)
//! overrides it with full tick resolution.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// Wall-clock instant (C# `DateTimeOffset`).
pub type Time = jiff::Timestamp;

/// A delay or wait was cancelled (C# `OperationCanceledException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, thiserror::Error)]
#[error("operation cancelled")]
pub struct Cancelled;

/// Time source for the engine (C# `IClock`).
pub trait Clock: Send + Sync {
    /// Current UTC time.
    fn utc_now(&self) -> Time;

    /// Monotonic milliseconds since an arbitrary epoch.
    fn elapsed_ms(&self) -> i64;

    /// Seconds since the clock's epoch; full resolution for the virtual clock, otherwise
    /// `elapsed_ms() / 1000` (C# `ClockExtensions.NowSeconds`).
    fn now_seconds(&self) -> f64 {
        self.elapsed_ms() as f64 / 1000.0
    }

    /// Waits for `d`; fails with [`Cancelled`] when `ct` is or becomes cancelled.
    fn delay<'a>(
        &'a self,
        d: Duration,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Cancelled>>;
}

/// The real-time clock (C# `SystemClock`). All instances share one monotonic epoch (the C#
/// `SystemClock.Instance` stopwatch), taken on first use.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

fn process_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

impl Clock for SystemClock {
    fn utc_now(&self) -> Time {
        Time::now()
    }

    fn elapsed_ms(&self) -> i64 {
        i64::try_from(process_start().elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn delay<'a>(
        &'a self,
        d: Duration,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Cancelled>> {
        Box::pin(async move {
            // C# `delay <= Zero ? CompletedTask : Task.Delay(delay, ct)`.
            if d.is_zero() {
                return Ok(());
            }
            tokio::select! {
                biased;
                () = ct.cancelled() => Err(Cancelled),
                () = tokio::time::sleep(d) => Ok(()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn system_clock_delay_and_cancel() {
        let c = SystemClock;
        let ct = CancellationToken::new();
        assert_eq!(c.delay(Duration::ZERO, &ct).await, Ok(()));
        assert_eq!(c.delay(Duration::from_millis(10), &ct).await, Ok(()));
        ct.cancel();
        assert_eq!(
            c.delay(Duration::from_millis(10), &ct).await,
            Err(Cancelled)
        );
        // A zero delay completes even with a cancelled token, as in C#.
        assert_eq!(c.delay(Duration::ZERO, &ct).await, Ok(()));
        assert!(c.elapsed_ms() >= 0);
    }
}
