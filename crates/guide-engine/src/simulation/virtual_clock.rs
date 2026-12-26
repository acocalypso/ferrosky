// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/VirtualClock.cs

//! Deterministic virtual time source for tests and the closed-loop simulator.
//!
//! Semantics:
//!
//! - Time only moves when [`Clock::delay`], [`VirtualClock::advance`] or
//!   [`VirtualClock::advance_to`] are called. Nothing ever waits in real time.
//! - `delay` atomically advances the clock by the requested amount *when it is called* and returns
//!   an already-completed future. A caller that awaits it therefore continues synchronously, so a
//!   single async loop (expose → process → pulse → expose ...) driven by the simulator runs
//!   deterministically: every run with the same seeds produces the same sequence of virtual
//!   timestamps.
//! - Delays are serialised, not overlapped: two concurrent `delay` calls of 100 ms each advance the
//!   clock by 200 ms in total. Consequently "simultaneous" RA and Dec pulses are simulated
//!   back-to-back in virtual time (the resulting displacement is the same, only the elapsed time
//!   differs). Use [`SystemClock`](crate::core::clock::SystemClock) if true overlap matters.
//! - A delay whose token is already cancelled does not advance time and fails with
//!   [`Cancelled`]. Zero delays are no-ops (`std::time::Duration` cannot be negative).
//! - Because awaiting never yields, a loop that never stops would block its thread forever. Stop
//!   such a loop through a token from [`VirtualClock::cancel_at`], which is cancelled as soon as
//!   virtual time reaches the deadline; the loop's next `delay` then fails with [`Cancelled`].
//!
//! All members are thread-safe.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use jiff::SignedDuration;
use tokio_util::sync::CancellationToken;

use crate::core::clock::{Cancelled, Clock, Time};

/// 100 ns ticks per second (C# `TimeSpan.TicksPerSecond`).
pub const TICKS_PER_SECOND: i64 = 10_000_000;

/// 100 ns ticks per millisecond (C# `TimeSpan.TicksPerMillisecond`).
pub const TICKS_PER_MILLISECOND: i64 = 10_000;

/// Converts a duration to 100 ns ticks, truncating (saturates at `i64::MAX`).
#[must_use]
pub fn duration_to_ticks(d: Duration) -> i64 {
    i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX)
}

/// Converts non-negative 100 ns ticks to a duration (negative values give zero).
#[must_use]
pub fn ticks_to_duration(ticks: i64) -> Duration {
    let t = u64::try_from(ticks).unwrap_or(0);
    Duration::new(
        t / 10_000_000,
        u32::try_from((t % 10_000_000) * 100).unwrap_or(0),
    )
}

/// Deterministic virtual time source (see the module documentation).
#[derive(Debug)]
pub struct VirtualClock {
    epoch: Time,
    elapsed_ticks: AtomicI64,
    delay_count: AtomicI64,
    /// The C# `gate` lock and its deadline list.
    deadlines: Mutex<Vec<(i64, CancellationToken)>>,
}

impl Default for VirtualClock {
    fn default() -> Self {
        Self::new(None)
    }
}

impl VirtualClock {
    /// Default wall-clock time at virtual time zero: 2026-01-15T20:00:00Z.
    pub const DEFAULT_EPOCH: Time = Time::constant(1_768_507_200, 0);

    /// A clock at virtual time zero; `epoch` defaults to [`VirtualClock::DEFAULT_EPOCH`].
    #[must_use]
    pub fn new(epoch: Option<Time>) -> Self {
        Self {
            epoch: epoch.unwrap_or(Self::DEFAULT_EPOCH),
            elapsed_ticks: AtomicI64::new(0),
            delay_count: AtomicI64::new(0),
            deadlines: Mutex::new(Vec::new()),
        }
    }

    /// Wall-clock time corresponding to virtual time zero.
    #[must_use]
    pub fn epoch(&self) -> Time {
        self.epoch
    }

    /// Virtual time elapsed since construction, 100 ns ticks.
    #[must_use]
    pub fn elapsed_ticks(&self) -> i64 {
        self.elapsed_ticks.load(Ordering::SeqCst)
    }

    /// Virtual time elapsed since construction.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        ticks_to_duration(self.elapsed_ticks())
    }

    /// Virtual time elapsed since construction in seconds (full tick resolution).
    #[must_use]
    pub fn elapsed_seconds(&self) -> f64 {
        self.elapsed_ticks() as f64 / TICKS_PER_SECOND as f64
    }

    /// Number of non-trivial delays so far (diagnostics).
    #[must_use]
    pub fn delay_count(&self) -> i64 {
        self.delay_count.load(Ordering::SeqCst)
    }

    /// Advances virtual time by `d` unless `ct` is cancelled; the synchronous core of
    /// [`Clock::delay`].
    pub fn delay_now(&self, d: Duration, ct: &CancellationToken) -> Result<(), Cancelled> {
        if ct.is_cancelled() {
            return Err(Cancelled);
        }
        if d.is_zero() {
            return Ok(());
        }
        self.delay_count.fetch_add(1, Ordering::SeqCst);
        self.advance(d);
        Ok(())
    }

    /// Moves virtual time forward by `delta` (ignored when zero).
    pub fn advance(&self, delta: Duration) {
        let ticks = duration_to_ticks(delta);
        if ticks <= 0 {
            return;
        }
        let due = {
            let mut deadlines = self.lock();
            let now = self.elapsed_ticks.fetch_add(ticks, Ordering::SeqCst) + ticks;
            collect_due(&mut deadlines, now)
        };
        cancel_all(due);
    }

    /// Moves virtual time forward to `elapsed`; does nothing when already past it.
    pub fn advance_to(&self, elapsed: Duration) {
        let target = duration_to_ticks(elapsed);
        let due = {
            let mut deadlines = self.lock();
            if target <= self.elapsed_ticks.load(Ordering::SeqCst) {
                return;
            }
            self.elapsed_ticks.store(target, Ordering::SeqCst);
            collect_due(&mut deadlines, target)
        };
        cancel_all(due);
    }

    /// Returns a token that is cancelled once virtual time reaches `elapsed` (virtual time since
    /// construction). Already cancelled when that time has passed.
    #[must_use]
    pub fn cancel_at(&self, elapsed: Duration) -> CancellationToken {
        let token = CancellationToken::new();
        let deadline = duration_to_ticks(elapsed);
        {
            let mut deadlines = self.lock();
            if deadline > self.elapsed_ticks.load(Ordering::SeqCst) {
                deadlines.push((deadline, token.clone()));
                return token;
            }
        }
        token.cancel();
        token
    }

    /// Returns a token cancelled after `delta` of further virtual time.
    #[must_use]
    pub fn cancel_after(&self, delta: Duration) -> CancellationToken {
        self.cancel_at(self.elapsed() + delta)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(i64, CancellationToken)>> {
        self.deadlines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn collect_due(deadlines: &mut Vec<(i64, CancellationToken)>, now: i64) -> Vec<CancellationToken> {
    let mut due = Vec::new();
    let mut i = deadlines.len();
    while i > 0 {
        i -= 1;
        if deadlines[i].0 <= now {
            due.push(deadlines.remove(i).1);
        }
    }
    due
}

fn cancel_all(due: Vec<CancellationToken>) {
    for t in due {
        t.cancel();
    }
}

impl Clock for VirtualClock {
    fn utc_now(&self) -> Time {
        let ticks = self.elapsed_ticks();
        let d = SignedDuration::from_nanos(ticks.saturating_mul(100));
        self.epoch.saturating_add(d).unwrap_or(self.epoch)
    }

    fn elapsed_ms(&self) -> i64 {
        self.elapsed_ticks() / TICKS_PER_MILLISECOND
    }

    fn now_seconds(&self) -> f64 {
        self.elapsed_seconds()
    }

    fn delay<'a>(
        &'a self,
        d: Duration,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Cancelled>> {
        // Advance now, at the call, not when the future is polled: the C# method returns an
        // already-completed task.
        Box::pin(std::future::ready(self.delay_now(d, ct)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_epoch_is_2026_01_15_20z() {
        assert_eq!(
            VirtualClock::DEFAULT_EPOCH.to_string(),
            "2026-01-15T20:00:00Z"
        );
    }

    #[test]
    fn tick_conversions_round_trip() {
        let d = Duration::new(3, 123_456_700);
        assert_eq!(duration_to_ticks(d), 31_234_567);
        assert_eq!(ticks_to_duration(31_234_567), d);
        assert_eq!(ticks_to_duration(-5), Duration::ZERO);
    }
}
