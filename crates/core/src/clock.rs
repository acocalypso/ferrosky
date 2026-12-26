// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Clock abstraction with a real and a manual implementation.

use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// Source of the current time and zone.
pub trait Clock: Send + Sync + 'static {
    /// Current instant.
    fn now(&self) -> jiff::Timestamp;
    /// Local time zone.
    fn zone(&self) -> jiff::tz::TimeZone;
}

/// Wall clock.
#[derive(Copy, Clone, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::now()
    }
    fn zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::system()
    }
}

/// Manually driven clock for tests and simulation. Zone is UTC.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<jiff::Timestamp>,
}

impl ManualClock {
    /// Create at the given instant.
    #[must_use]
    pub fn new(t: jiff::Timestamp) -> Self {
        Self { now: Mutex::new(t) }
    }
    /// Set the current instant.
    pub fn set(&self, t: jiff::Timestamp) {
        *self.now.lock() = t;
    }
    /// Advance by `d` (ignored on overflow).
    pub fn advance(&self, d: Duration) {
        let mut g = self.now.lock();
        if let Ok(next) = g.checked_add(d) {
            *g = next;
        }
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new(jiff::Timestamp::UNIX_EPOCH)
    }
}

impl Clock for ManualClock {
    fn now(&self) -> jiff::Timestamp {
        *self.now.lock()
    }
    fn zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::UTC
    }
}

/// A clock that reads another clock plus an adjustable offset.
///
/// The daemon installs one around its base clock so that a client or GNSS time can correct
/// observation timestamps (FITS `DATE-OBS`, scheduling, astrometry) without touching the host
/// clock. The offset is a lock-free atomic, so reading the time stays cheap.
pub struct OffsetClock {
    inner: Arc<dyn Clock>,
    offset_ns: AtomicI64,
}

impl OffsetClock {
    /// Wrap `inner` with a zero offset.
    #[must_use]
    pub fn new(inner: Arc<dyn Clock>) -> Self {
        Self {
            inner,
            offset_ns: AtomicI64::new(0),
        }
    }

    /// The wrapped clock, without the offset.
    #[must_use]
    pub fn base_now(&self) -> jiff::Timestamp {
        self.inner.now()
    }

    /// Current offset added to the wrapped clock.
    #[must_use]
    pub fn offset(&self) -> jiff::SignedDuration {
        jiff::SignedDuration::from_nanos(self.offset_ns.load(Ordering::Relaxed))
    }

    /// Replace the offset (saturating at about ±292 years).
    pub fn set_offset(&self, offset: jiff::SignedDuration) {
        let nanos = i64::try_from(offset.as_nanos()).unwrap_or(if offset.is_negative() {
            i64::MIN
        } else {
            i64::MAX
        });
        self.offset_ns.store(nanos, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for OffsetClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffsetClock")
            .field("offset", &self.offset())
            .finish_non_exhaustive()
    }
}

impl Clock for OffsetClock {
    fn now(&self) -> jiff::Timestamp {
        let base = self.inner.now();
        base.checked_add(self.offset()).unwrap_or(base)
    }
    fn zone(&self) -> jiff::tz::TimeZone {
        self.inner.zone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_advances() {
        let c = ManualClock::default();
        c.advance(Duration::from_secs(90));
        assert_eq!(c.now().as_second(), 90);
        c.set(jiff::Timestamp::UNIX_EPOCH);
        assert_eq!(c.now().as_second(), 0);
        assert!(SystemClock.now().as_second() > 1_600_000_000);
    }

    #[test]
    fn offset_clock_adds_and_removes_its_offset() {
        let base = Arc::new(ManualClock::new(jiff::Timestamp::UNIX_EPOCH));
        let clock = OffsetClock::new(base.clone());
        assert_eq!(clock.now().as_second(), 0);
        clock.set_offset(jiff::SignedDuration::from_secs(120));
        assert_eq!(clock.now().as_second(), 120);
        assert_eq!(clock.base_now().as_second(), 0);
        base.advance(Duration::from_secs(5));
        assert_eq!(clock.now().as_second(), 125);
        clock.set_offset(jiff::SignedDuration::from_secs(-30));
        assert_eq!(clock.now().as_second(), -25);
        assert_eq!(clock.offset().as_secs(), -30);
    }
}
