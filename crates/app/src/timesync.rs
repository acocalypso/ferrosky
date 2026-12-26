// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Time sync (M14, T139): a daemon clock offset by default, and the host clock only through the
//! Linux timedate1 helper when `[security] allowHostClock` is on.
//!
//! The offset lives in an [`OffsetClock`] that wraps the daemon's base clock at start, so every
//! service (imaging timestamps, astrometry, scheduler, jobs) sees the corrected time. Nothing
//! here ever changes the host clock unless the operator enabled it and the platform supports it.

use ferrosky_core::clock::{Clock, OffsetClock};
use ferrosky_proto::{
    TimeClockSource, TimeSyncApplied, TimeSyncMode, TimeSyncResult, TimeSyncSource, Timestamp,
};
use futures::future::BoxFuture;
use jiff::SignedDuration;
use parking_lot::Mutex;
use std::sync::Arc;

/// Why the host clock could not be set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostClockError {
    /// `[security] allowHostClock` is off.
    #[error("setting the host clock is disabled in the daemon configuration")]
    Disabled,
    /// The platform has no supported mechanism (anything but Linux with systemd-timedated).
    #[error("setting the host clock requires Linux with systemd-timedated")]
    NotSupported,
    /// The operating system refused (for example while NTP is active) or could not be reached.
    #[error("the operating system did not accept the host clock change")]
    Refused,
}

impl HostClockError {
    /// Short stable word for the `detail` argument of `clock-set-not-permitted`.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NotSupported => "unsupported",
            Self::Refused => "refused",
        }
    }
}

/// The mechanism that sets the host clock. Tests replace it with a fake; the real one is
/// [`Timedate1`].
pub trait HostClock: Send + Sync {
    /// Whether [`HostClock::set_relative`] can succeed in principle.
    fn can_set(&self) -> bool;
    /// Move the host clock by `delta` (positive = forward).
    fn set_relative(&self, delta: SignedDuration) -> BoxFuture<'_, Result<(), HostClockError>>;
}

/// Sets the host clock through `org.freedesktop.timedate1` (`busctl`), the way
/// [`crate::power`] talks to logind: non-interactive, with the operating system's policy
/// deciding. Off unless `enabled`.
#[derive(Debug, Clone, Copy)]
pub struct Timedate1 {
    enabled: bool,
}

impl Timedate1 {
    /// A helper that does nothing unless `enabled`.
    #[must_use]
    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }
}

/// The `busctl` arguments of a relative `SetTime` call (`x usec_utc, b relative,
/// b user_interaction`).
#[cfg(any(target_os = "linux", test))]
fn command(delta: SignedDuration) -> Vec<String> {
    let micros = i64::try_from(delta.as_micros()).unwrap_or(i64::MAX);
    [
        "--system",
        "--allow-interactive-authorization=no",
        "call",
        "org.freedesktop.timedate1",
        "/org/freedesktop/timedate1",
        "org.freedesktop.timedate1",
        "SetTime",
        "xbb",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([micros.to_string(), "true".to_owned(), "false".to_owned()])
    .collect()
}

#[cfg(target_os = "linux")]
const BUSCTL: &str = "/usr/bin/busctl";

impl HostClock for Timedate1 {
    fn can_set(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.enabled && std::path::Path::new(BUSCTL).exists()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn set_relative(&self, delta: SignedDuration) -> BoxFuture<'_, Result<(), HostClockError>> {
        Box::pin(async move {
            if !self.enabled {
                return Err(HostClockError::Disabled);
            }
            submit(delta).await
        })
    }
}

#[cfg(target_os = "linux")]
async fn submit(delta: SignedDuration) -> Result<(), HostClockError> {
    use std::{io, process::Stdio, time::Duration};
    let mut process = tokio::process::Command::new(BUSCTL);
    process
        .args(command(delta))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(4), process.status()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            Err(HostClockError::NotSupported)
        }
        _ => Err(HostClockError::Refused),
    }
}

#[cfg(not(target_os = "linux"))]
async fn submit(_delta: SignedDuration) -> Result<(), HostClockError> {
    std::future::ready(Err(HostClockError::NotSupported)).await
}

/// A time sync that could not be carried out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimeSyncError {
    /// `mode: host` was requested and the host clock cannot be set; the word says why
    /// (`disabled`, `unsupported`, `refused`).
    #[error("the host clock cannot be set ({0})")]
    ClockSetNotPermitted(&'static str),
}

/// What the daemon knows about its clock, for `GET /system/time`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimeInfo {
    /// Where the clock comes from.
    pub clock_source: TimeClockSource,
    /// Offset against the host clock in seconds.
    pub offset_s: f64,
    /// Time of the last applied sync.
    pub last_sync_at: Option<jiff::Timestamp>,
    /// Source of the last applied sync.
    pub last_sync_source: Option<TimeSyncSource>,
    /// Whether the host clock may be set.
    pub can_set_host_clock: bool,
}

#[derive(Default)]
struct Last {
    at: Option<jiff::Timestamp>,
    source: Option<TimeSyncSource>,
}

/// The time sync service.
pub struct TimeService {
    clock: Arc<OffsetClock>,
    host: Arc<dyn HostClock>,
    min_offset_s: f64,
    last: Mutex<Last>,
}

impl TimeService {
    /// A service adjusting `clock`; differences below `min_offset_s` seconds are ignored.
    #[must_use]
    pub fn new(clock: Arc<OffsetClock>, host: Arc<dyn HostClock>, min_offset_s: f64) -> Self {
        Self {
            clock,
            host,
            min_offset_s,
            last: Mutex::new(Last::default()),
        }
    }

    /// The daemon clock (base clock plus offset).
    #[must_use]
    pub fn clock(&self) -> &Arc<OffsetClock> {
        &self.clock
    }

    /// The current clock state.
    #[must_use]
    pub fn info(&self) -> TimeInfo {
        let offset = self.clock.offset();
        let last = self.last.lock();
        TimeInfo {
            clock_source: if offset.is_zero() {
                TimeClockSource::System
            } else {
                TimeClockSource::Offset
            },
            offset_s: offset.as_secs_f64(),
            last_sync_at: last.at,
            last_sync_source: last.source,
            can_set_host_clock: self.host.can_set(),
        }
    }

    /// Bring the daemon clock to `target` (the true UTC at this moment).
    ///
    /// A difference below the configured minimum changes nothing. `mode: host` fails with
    /// [`TimeSyncError::ClockSetNotPermitted`] when the host clock cannot be set; `auto` then
    /// falls back to the offset and says why in `fallback_reason`.
    pub async fn sync(
        &self,
        target: jiff::Timestamp,
        source: TimeSyncSource,
        mode: TimeSyncMode,
    ) -> Result<TimeSyncResult, TimeSyncError> {
        let current = self.clock.now();
        let delta = target.duration_since(current);
        let result = |applied, fallback: Option<&'static str>| TimeSyncResult {
            applied,
            source,
            delta_s: delta.as_secs_f64(),
            offset_s: self.clock.offset().as_secs_f64(),
            utc: Timestamp(self.clock.now()),
            fallback_reason: fallback.map(str::to_owned),
        };
        if delta.as_secs_f64().abs() < self.min_offset_s {
            return Ok(result(TimeSyncApplied::None, None));
        }
        let mut fallback = None;
        let host_error = match mode {
            TimeSyncMode::Offset => None,
            TimeSyncMode::Host | TimeSyncMode::Auto => {
                if mode == TimeSyncMode::Auto && !self.host.can_set() {
                    fallback = Some("clock-set-not-permitted");
                    None
                } else {
                    // The host moves by the distance between the target and its own clock.
                    let relative = target.duration_since(self.clock.base_now());
                    match self.host.set_relative(relative).await {
                        Ok(()) => {
                            self.clock.set_offset(SignedDuration::ZERO);
                            self.record(source);
                            return Ok(result(TimeSyncApplied::Host, None));
                        }
                        Err(error) => Some(error),
                    }
                }
            }
        };
        if let Some(error) = host_error {
            if mode == TimeSyncMode::Host {
                return Err(TimeSyncError::ClockSetNotPermitted(error.word()));
            }
            fallback = Some("clock-set-not-permitted");
        }
        let offset = self
            .clock
            .offset()
            .checked_add(delta)
            .unwrap_or(self.clock.offset());
        self.clock.set_offset(offset);
        self.record(source);
        Ok(result(TimeSyncApplied::Offset, fallback))
    }

    fn record(&self, source: TimeSyncSource) {
        let mut last = self.last.lock();
        last.at = Some(self.clock.now());
        last.source = Some(source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::clock::ManualClock;
    use std::sync::atomic::{AtomicI64, Ordering};

    /// A host clock helper that only records the requested change.
    struct Fake {
        can: bool,
        refuse: bool,
        asked_us: AtomicI64,
    }

    impl HostClock for Fake {
        fn can_set(&self) -> bool {
            self.can
        }
        fn set_relative(&self, delta: SignedDuration) -> BoxFuture<'_, Result<(), HostClockError>> {
            Box::pin(async move {
                if self.refuse {
                    return Err(HostClockError::Refused);
                }
                self.asked_us
                    .store(i64::try_from(delta.as_micros()).unwrap(), Ordering::SeqCst);
                Ok(())
            })
        }
    }

    fn setup(can: bool, refuse: bool) -> (TimeService, Arc<Fake>, Arc<ManualClock>) {
        let base = Arc::new(ManualClock::new("2027-03-20T22:00:00Z".parse().unwrap()));
        let host = Arc::new(Fake {
            can,
            refuse,
            asked_us: AtomicI64::new(0),
        });
        let service = TimeService::new(Arc::new(OffsetClock::new(base.clone())), host.clone(), 2.0);
        (service, host, base)
    }

    fn at(offset_s: i64, base: &ManualClock) -> jiff::Timestamp {
        base.now() + SignedDuration::from_secs(offset_s)
    }

    #[tokio::test]
    async fn offset_mode_installs_an_offset_and_remembers_the_sync() {
        let (service, host, base) = setup(true, false);
        let result = service
            .sync(at(120, &base), TimeSyncSource::Client, TimeSyncMode::Offset)
            .await
            .unwrap();
        assert_eq!(result.applied, TimeSyncApplied::Offset);
        assert!((result.delta_s - 120.0).abs() < 1e-6);
        assert!((result.offset_s - 120.0).abs() < 1e-6);
        assert_eq!(host.asked_us.load(Ordering::SeqCst), 0, "host untouched");
        let info = service.info();
        assert_eq!(info.clock_source, TimeClockSource::Offset);
        assert_eq!(info.last_sync_source, Some(TimeSyncSource::Client));
        assert!(info.last_sync_at.is_some());
        assert_eq!(
            service.clock().now(),
            "2027-03-20T22:02:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        // A second sync to the true time removes the offset again.
        let back = service
            .sync(base.now(), TimeSyncSource::Gnss, TimeSyncMode::Offset)
            .await
            .unwrap();
        assert!((back.offset_s).abs() < 1e-6);
        assert_eq!(service.info().clock_source, TimeClockSource::System);
    }

    #[tokio::test]
    async fn a_small_difference_changes_nothing() {
        let (service, _, base) = setup(true, false);
        let result = service
            .sync(at(1, &base), TimeSyncSource::Client, TimeSyncMode::Auto)
            .await
            .unwrap();
        assert_eq!(result.applied, TimeSyncApplied::None);
        let info = service.info();
        assert_eq!(info.clock_source, TimeClockSource::System);
        assert!(info.last_sync_at.is_none());
    }

    #[tokio::test]
    async fn host_mode_uses_the_helper_and_clears_the_offset() {
        let (service, host, base) = setup(true, false);
        service
            .sync(at(30, &base), TimeSyncSource::Client, TimeSyncMode::Offset)
            .await
            .unwrap();
        // Truth is now base + 100 s; the host must move 100 s from its own reading.
        let result = service
            .sync(at(100, &base), TimeSyncSource::Client, TimeSyncMode::Host)
            .await
            .unwrap();
        assert_eq!(result.applied, TimeSyncApplied::Host);
        assert_eq!(host.asked_us.load(Ordering::SeqCst), 100_000_000);
        assert!(service.clock().offset().is_zero());
    }

    #[tokio::test]
    async fn host_mode_without_permission_fails_and_auto_falls_back() {
        // Like the real helper, a host clock that may not be set refuses the change.
        let (service, _, base) = setup(false, true);
        let error = service
            .sync(at(60, &base), TimeSyncSource::Client, TimeSyncMode::Host)
            .await
            .unwrap_err();
        assert_eq!(error, TimeSyncError::ClockSetNotPermitted("refused"));
        assert_eq!(service.info().clock_source, TimeClockSource::System);
        let auto = service
            .sync(at(60, &base), TimeSyncSource::Client, TimeSyncMode::Auto)
            .await
            .unwrap();
        assert_eq!(auto.applied, TimeSyncApplied::Offset);
        assert_eq!(
            auto.fallback_reason.as_deref(),
            Some("clock-set-not-permitted")
        );
    }

    #[tokio::test]
    async fn auto_falls_back_when_the_helper_refuses() {
        let (service, _, base) = setup(true, true);
        let auto = service
            .sync(at(60, &base), TimeSyncSource::Gnss, TimeSyncMode::Auto)
            .await
            .unwrap();
        assert_eq!(auto.applied, TimeSyncApplied::Offset);
        assert_eq!(
            auto.fallback_reason.as_deref(),
            Some("clock-set-not-permitted")
        );
        assert!((service.info().offset_s - 60.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn the_real_helper_is_inert_when_disabled() {
        let helper = Timedate1::new(false);
        assert!(!helper.can_set());
        assert_eq!(
            helper.set_relative(SignedDuration::from_secs(5)).await,
            Err(HostClockError::Disabled)
        );
    }

    #[test]
    fn the_busctl_call_is_non_interactive_and_relative() {
        let args = command(SignedDuration::from_secs(-90));
        assert_eq!(args[1], "--allow-interactive-authorization=no");
        assert_eq!(
            &args[3..],
            &[
                "org.freedesktop.timedate1",
                "/org/freedesktop/timedate1",
                "org.freedesktop.timedate1",
                "SetTime",
                "xbb",
                "-90000000",
                "true",
                "false"
            ]
        );
    }
}
