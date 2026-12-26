// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/MountAdapters.cs

//! Pulse outputs (`MountPulseOutput`, `CameraSt4PulseOutput`) and `FerroskyMountState`. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/MountAdapters.cs`.
//!
//! In PINS the adapters wait for the driver's busy flag after the nominal pulse duration. Here
//! the device actors already complete a pulse when the driver reports it finished, so the
//! outputs only translate directions and errors. Both outputs record every pulse (issue time,
//! return time, commanded duration, direction) in a ring buffer for the timing-jitter metric.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::coords::PierSide as CorePierSide;
use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_equipment::{CameraHandle, GuideDirection as EqDirection, MountHandle, RotatorHandle};
use ferrosky_guide_engine::core::{
    Clock, GuideDirection, MountSnapshot, MountState, PierSide, PulseError, PulseOutput,
    SystemClock, Time,
};
use futures::future::BoxFuture;

/// Pulses kept by a [`PulseLog`] unless another capacity is given.
pub const DEFAULT_PULSE_LOG_CAPACITY: usize = 1024;

/// One logged guide pulse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseRecord {
    /// Monotonic time the pulse command was issued.
    pub issued: Instant,
    /// Monotonic time the pulse call returned (pulse finished, failed or cancelled).
    pub returned: Instant,
    /// Wall-clock time of issue.
    pub issued_at: Time,
    /// Commanded duration, ms.
    pub commanded_ms: i32,
    /// Direction.
    pub direction: GuideDirection,
    /// True when the pulse call succeeded.
    pub ok: bool,
}

impl PulseRecord {
    /// Time from issue to return, ms.
    #[must_use]
    pub fn round_trip_ms(&self) -> f64 {
        self.returned.duration_since(self.issued).as_secs_f64() * 1000.0
    }

    /// Round trip minus the commanded duration, ms: the latency the pulse path adds on top of
    /// the pulse itself (the jitter metric looks at its spread).
    #[must_use]
    pub fn overrun_ms(&self) -> f64 {
        self.round_trip_ms() - f64::from(self.commanded_ms)
    }
}

/// Bounded, shareable ring buffer of [`PulseRecord`]s. Cloning shares the buffer.
#[derive(Debug, Clone)]
pub struct PulseLog {
    inner: Arc<Mutex<VecDeque<PulseRecord>>>,
    capacity: usize,
}

impl Default for PulseLog {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_PULSE_LOG_CAPACITY)
    }
}

impl PulseLog {
    /// A log keeping the last `capacity` pulses (at least one).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Arc::new(Mutex::new(VecDeque::with_capacity(capacity.min(4096)))),
            capacity,
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<PulseRecord>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Appends a record, dropping the oldest when full.
    pub fn record(&self, record: PulseRecord) {
        let mut q = self.lock();
        if q.len() >= self.capacity {
            q.pop_front();
        }
        q.push_back(record);
    }

    /// The logged pulses, oldest first.
    #[must_use]
    pub fn snapshot(&self) -> Vec<PulseRecord> {
        self.lock().iter().copied().collect()
    }

    /// Number of logged pulses.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when nothing is logged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Forgets all records.
    pub fn clear(&self) {
        self.lock().clear();
    }
}

fn eq_direction(d: GuideDirection) -> EqDirection {
    match d {
        GuideDirection::North => EqDirection::North,
        GuideDirection::South => EqDirection::South,
        GuideDirection::East => EqDirection::East,
        GuideDirection::West => EqDirection::West,
    }
}

/// A device error from a pulse. `Busy` means the device refused the pulse without being faulty
/// (e.g. it is slewing): the guider treats the pulse as not sent and keeps guiding.
fn pulse_error(e: &DeviceError) -> PulseError {
    match e.kind {
        ErrorKind::Cancelled => PulseError::Cancelled,
        ErrorKind::Busy => PulseError::Rejected(e.message.clone()),
        _ => PulseError::Failed(e.message.clone()),
    }
}

/// Runs a pulse call and logs it.
async fn logged<F>(
    log: &PulseLog,
    direction: GuideDirection,
    duration_ms: i32,
    call: F,
) -> Result<(), PulseError>
where
    F: std::future::Future<Output = Result<(), DeviceError>>,
{
    let issued_at = Time::now();
    let issued = Instant::now();
    let result = call.await;
    let returned = Instant::now();
    log.record(PulseRecord {
        issued,
        returned,
        issued_at,
        commanded_ms: duration_ms,
        direction,
        ok: result.is_ok(),
    });
    result.map_err(|e| pulse_error(&e))
}

fn duration_of(ms: i32) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// Pulse guiding through the connected mount (any driver type). The mount actor serializes
/// pulses and completes each when the driver reports it finished, so RA and Dec pulses never
/// run at the same time.
pub struct MountPulseOutput {
    mount: MountHandle,
    log: PulseLog,
}

impl MountPulseOutput {
    /// An output over the mount slot's handle.
    #[must_use]
    pub fn new(mount: MountHandle) -> Self {
        Self::with_log(mount, PulseLog::default())
    }

    /// An output that records into `log`.
    #[must_use]
    pub fn with_log(mount: MountHandle, log: PulseLog) -> Self {
        Self { mount, log }
    }

    /// The recorded pulses, oldest first.
    #[must_use]
    pub fn pulse_log(&self) -> Vec<PulseRecord> {
        self.log.snapshot()
    }

    /// The shared log, for readers that outlive the output.
    #[must_use]
    pub fn pulse_log_handle(&self) -> PulseLog {
        self.log.clone()
    }

    async fn send(
        &self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &CancellationToken,
    ) -> Result<(), PulseError> {
        if duration_ms <= 0 {
            return Ok(());
        }
        let state = self.mount.state();
        if !state.connected {
            return Err(PulseError::Failed("mount not connected".to_owned()));
        }
        if state.status.as_ref().is_some_and(|s| s.at_park) {
            return Err(PulseError::Failed("mount is parked".to_owned()));
        }
        if state
            .capabilities
            .as_ref()
            .is_some_and(|c| !c.can_pulse_guide)
        {
            // any driver type: the pulse would only be a warning and counted as sent
            return Err(PulseError::Failed(
                "the mount cannot pulse guide".to_owned(),
            ));
        }
        logged(
            &self.log,
            dir,
            duration_ms,
            self.mount
                .pulse_guide_lean(eq_direction(dir), duration_of(duration_ms), ct),
        )
        .await
    }
}

impl PulseOutput for MountPulseOutput {
    fn name(&self) -> String {
        "Mount".to_owned()
    }

    fn is_connected(&self) -> bool {
        self.mount.is_connected()
    }

    /// The mount actor serves one pulse at a time.
    fn supports_simultaneous_pulses(&self) -> bool {
        false
    }

    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(self.send(dir, duration_ms, ct))
    }
}

/// Pulse guiding through the guide camera's ST4 port. A pulse the camera rejects is an output
/// failure, which the guider counts towards its limit: a port that cannot guide stops guiding
/// instead of "correcting" into nothing.
pub struct CameraSt4PulseOutput {
    camera: CameraHandle,
    log: PulseLog,
}

impl CameraSt4PulseOutput {
    /// An output over the guide camera's handle.
    #[must_use]
    pub fn new(camera: CameraHandle) -> Self {
        Self::with_log(camera, PulseLog::default())
    }

    /// An output that records into `log`.
    #[must_use]
    pub fn with_log(camera: CameraHandle, log: PulseLog) -> Self {
        Self { camera, log }
    }

    /// The recorded pulses, oldest first.
    #[must_use]
    pub fn pulse_log(&self) -> Vec<PulseRecord> {
        self.log.snapshot()
    }

    /// The shared log, for readers that outlive the output.
    #[must_use]
    pub fn pulse_log_handle(&self) -> PulseLog {
        self.log.clone()
    }

    async fn send(
        &self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &CancellationToken,
    ) -> Result<(), PulseError> {
        if duration_ms <= 0 {
            return Ok(());
        }
        if !self.camera.is_connected() {
            return Err(PulseError::Failed("guide camera not connected".to_owned()));
        }
        logged(
            &self.log,
            dir,
            duration_ms,
            self.camera
                .pulse_guide(eq_direction(dir), duration_of(duration_ms), ct),
        )
        .await
        .map_err(|e| match e {
            PulseError::Failed(m) | PulseError::Rejected(m) => {
                PulseError::Failed(format!("ST4 pulse failed: {m}"))
            }
            PulseError::Cancelled => PulseError::Cancelled,
        })?;
        tracing::trace!(?dir, duration_ms, "InternalGuider: ST4 pulse");
        Ok(())
    }
}

impl PulseOutput for CameraSt4PulseOutput {
    fn name(&self) -> String {
        "Camera ST4".to_owned()
    }

    fn is_connected(&self) -> bool {
        self.camera.is_connected()
            && self
                .camera
                .state()
                .capabilities
                .is_some_and(|c| c.can_pulse_guide)
    }

    fn supports_simultaneous_pulses(&self) -> bool {
        false
    }

    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(self.send(dir, duration_ms, ct))
    }
}

/// Sidereal rate in arcseconds per second, as PINS divides the mount's guide rate by it.
pub const SIDEREAL_ARCSEC_PER_SEC: f64 = 15.041;

/// The largest change of the rotator angle that does not count as a move (degrees).
pub const ROTATOR_CHANGE_DEG: f64 = 0.05;

/// An angle change seen across a longer gap between two reads does not count as turning: no
/// guide frames were taken (e.g. while the app centered and rotated with guiding stopped), so
/// the move is over unless the driver says otherwise. Well above the frame spacing of long
/// guide exposures, which see every change across a gap of several seconds.
pub const ROTATOR_READ_GAP_LIMIT: Duration = Duration::from_secs(60);

/// How long after its angle last changed the rotator still counts as turning by default.
pub const DEFAULT_ROTATOR_SETTLE: Duration = Duration::from_secs(4);

/// Most slewing and tracking changes logged per [`LOG_WINDOW`].
const MAX_LOGGED_CHANGES: u32 = 30;
/// Window of [`MAX_LOGGED_CHANGES`].
const LOG_WINDOW_MS: i64 = 10 * 60 * 1000;
/// See [`LOG_WINDOW_MS`].
const LOG_WINDOW: Duration = Duration::from_secs(600);

/// A predicate evaluated on each snapshot (the `pauseWhen...` options of PINS).
pub type Switch = Arc<dyn Fn() -> bool + Send + Sync>;

/// Options of [`FerroskyMountState`].
#[derive(Clone)]
pub struct MountStateOptions {
    /// Report a slew as slewing only while this is true (default: always).
    pub pause_when_slewing: Switch,
    /// Report tracking off only while this is true (default: always).
    pub pause_when_tracking_off: Switch,
    /// Without a connected mount report a connected, tracking mount of unknown pier side
    /// (ST4 guiding works without a mount connection).
    pub mount_optional: bool,
    /// How long after its angle last changed the rotator still counts as turning. The host sees
    /// the rotator only every device poll, so a driver that reports the end of a move late, or
    /// not at all, would otherwise look stopped between two polls.
    pub rotator_settle: Duration,
}

impl Default for MountStateOptions {
    fn default() -> Self {
        Self {
            pause_when_slewing: Arc::new(|| true),
            pause_when_tracking_off: Arc::new(|| true),
            mount_optional: false,
            rotator_settle: DEFAULT_ROTATOR_SETTLE,
        }
    }
}

#[derive(Default)]
struct RotatorMemory {
    /// The angle at the last change that counted (so a slow turn adds up).
    anchor: Option<f64>,
    /// Clock time (ms) of the last counted change.
    changed_at: Option<i64>,
    /// Clock time (ms) the angle was last read.
    read_at: Option<i64>,
}

#[derive(Default)]
struct ChangeLog {
    last: Option<(bool, bool)>,
    window_start: Option<i64>,
    logged: u32,
}

/// Mount state from the mount and rotator slots.
pub struct FerroskyMountState {
    mount: Option<MountHandle>,
    rotator: Option<RotatorHandle>,
    options: MountStateOptions,
    clock: Arc<dyn Clock>,
    rotator_memory: Mutex<RotatorMemory>,
    changes: Mutex<ChangeLog>,
}

impl FerroskyMountState {
    /// State of `mount` (None without a mount slot) and `rotator` on the system clock.
    #[must_use]
    pub fn new(mount: Option<MountHandle>, rotator: Option<RotatorHandle>) -> Self {
        Self::with_options(
            mount,
            rotator,
            MountStateOptions::default(),
            Arc::new(SystemClock),
        )
    }

    /// Full constructor; tests pass a virtual clock.
    #[must_use]
    pub fn with_options(
        mount: Option<MountHandle>,
        rotator: Option<RotatorHandle>,
        options: MountStateOptions,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            mount,
            rotator,
            options,
            clock,
            rotator_memory: Mutex::new(RotatorMemory::default()),
            changes: Mutex::new(ChangeLog::default()),
        }
    }

    /// The angle, whether the driver reports the rotator moving, and whether the angle changed
    /// within the settle time.
    fn read_rotator(&self) -> (Option<f64>, bool, bool) {
        let Some(rotator) = &self.rotator else {
            return (None, false, false);
        };
        let state = rotator.state();
        let (Some(status), true) = (state.status, state.connected) else {
            return (None, false, false);
        };
        let Some(angle) = status.mechanical_position_deg.filter(|a| a.is_finite()) else {
            return (None, false, false);
        };
        let moving = status.moving;
        let now = self.clock.elapsed_ms();
        let settle_ms = i64::try_from(self.options.rotator_settle.as_millis()).unwrap_or(i64::MAX);
        let gap_limit_ms = i64::try_from(
            self.options
                .rotator_settle
                .max(ROTATOR_READ_GAP_LIMIT)
                .as_millis(),
        )
        .unwrap_or(i64::MAX);
        let mut m = self
            .rotator_memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match m.anchor {
            None => m.anchor = Some(angle),
            Some(anchor) => {
                let change = norm(angle - anchor, -180.0, 180.0);
                if change.abs() > ROTATOR_CHANGE_DEG {
                    m.anchor = Some(angle);
                    // seen between two guide frames it may still be turning, also with long
                    // guide exposures; after a long gap (no guide frames) the move is over
                    // unless the driver says so
                    if m.read_at.is_some_and(|read| now - read <= gap_limit_ms) {
                        m.changed_at = Some(now);
                    }
                }
            }
        }
        m.read_at = Some(now);
        let turning = m.changed_at.is_some_and(|at| now - at < settle_ms);
        (Some(angle), moving, turning)
    }

    /// Logs every change of the driver's slewing and tracking flags (at most
    /// [`MAX_LOGGED_CHANGES`] per [`LOG_WINDOW`]): drivers that report a slew around guide
    /// pulses pause guiding, and the log shows what the driver reported.
    fn log_state_change(&self, status: &ferrosky_equipment::MountStatus) {
        let current = (status.slewing, status.tracking);
        let mut c = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.last == Some(current) {
            return;
        }
        let first = c.last.is_none();
        c.last = Some(current);
        if first {
            return;
        }
        let now = self.clock.elapsed_ms();
        if c.window_start.is_none_or(|s| now - s > LOG_WINDOW_MS) {
            c.window_start = Some(now);
            c.logged = 0;
        }
        c.logged += 1;
        if c.logged > MAX_LOGGED_CHANGES {
            if c.logged == MAX_LOGGED_CHANGES + 1 {
                tracing::info!(
                    "InternalGuider: further mount slewing/tracking changes are not logged for {} minutes",
                    LOG_WINDOW.as_secs() / 60
                );
            }
            return;
        }
        tracing::info!(
            "InternalGuider: mount reports slewing={} tracking={} pulseGuiding={} parked={} RA={:.5}h Dec={:.4}deg",
            status.slewing,
            status.tracking,
            status.pulse_guiding,
            status.at_park,
            status.coordinates.ra.hours(),
            status.coordinates.dec.deg()
        );
    }

    fn sidereal_time(&self, status: &ferrosky_equipment::MountStatus) -> Option<f64> {
        // the mount's own sidereal time (its RA follows its clock); the computer's for a driver
        // that doesn't report one
        let own = status.sidereal_time.hours();
        if (0.0..24.0).contains(&own) {
            return Some(own);
        }
        let lon = status.site.as_ref()?.longitude.deg();
        lon.is_finite()
            .then(|| local_mean_sidereal_time(self.clock.utc_now(), lon))
    }
}

/// PHD2 `norm(val, start, end)`: `val` wrapped into `[start, end)`.
fn norm(val: f64, start: f64, end: f64) -> f64 {
    let range = end - start;
    val - ((val - start) / range).floor() * range
}

/// Local mean sidereal time in hours from UTC and the east longitude: USNO's approximate GMST
/// (<https://aa.usno.navy.mil/faq/GAST>), within 0.1 s of the IAU 2006 GMST this century. The
/// worm phase only needs it consistent from night to night.
#[must_use]
pub fn local_mean_sidereal_time(utc: Time, longitude_deg: f64) -> f64 {
    // 2000-01-01T12:00:00Z
    const J2000_UNIX_MS: f64 = 946_728_000_000.0;
    #[allow(
        clippy::cast_precision_loss,
        reason = "milliseconds fit an f64 exactly"
    )]
    let days = (utc.as_millisecond() as f64 - J2000_UNIX_MS) / 86_400_000.0;
    let hours = (18.697_374_558 + 24.065_709_824_419_08 * days + longitude_deg / 15.0) % 24.0;
    if hours < 0.0 { hours + 24.0 } else { hours }
}

fn rate(sidereal: Option<f64>) -> Option<f64> {
    sidereal.filter(|r| r.is_finite() && *r > 0.0)
}

impl MountState for FerroskyMountState {
    fn snapshot(&self) -> MountSnapshot {
        let state = self.mount.as_ref().map(|m| m.state());
        if let Some(status) = state
            .as_ref()
            .filter(|s| s.connected)
            .and_then(|s| s.status.as_ref())
        {
            self.log_state_change(status);
        }
        let (rotator_angle_deg, rotator_moving, rotator_turning) = self.read_rotator();
        let rotator = MountSnapshot {
            rotator_angle_deg,
            rotator_moving,
            rotator_turning,
            ..MountSnapshot::default()
        };

        let connected = state.as_ref().filter(|s| s.connected);
        let Some(status) = connected.and_then(|s| s.status.as_ref()) else {
            // ST4 guiding works without a mount connection; pier side and declination are then
            // unknown
            return if self.options.mount_optional {
                MountSnapshot {
                    is_connected: true,
                    is_tracking: true,
                    pier_side: PierSide::Unknown,
                    ..rotator
                }
            } else {
                MountSnapshot {
                    is_connected: false,
                    ..rotator
                }
            };
        };

        let finite = |v: f64| v.is_finite().then_some(v);
        MountSnapshot {
            is_connected: true,
            declination_deg: finite(status.coordinates.dec.deg()),
            right_ascension_hours: finite(status.coordinates.ra.hours()),
            sidereal_time_hours: self.sidereal_time(status),
            pier_side: match status.pier_side {
                CorePierSide::East => PierSide::East,
                CorePierSide::West => PierSide::West,
                CorePierSide::Unknown => PierSide::Unknown,
            },
            is_slewing: status.slewing && (self.options.pause_when_slewing)(),
            is_parked: status.at_park,
            is_homing: false,
            is_tracking: status.tracking || !(self.options.pause_when_tracking_off)(),
            guide_rate_ra: rate(status.guide_rate_ra_sidereal),
            guide_rate_dec: rate(status.guide_rate_dec_sidereal),
            ..rotator
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_wraps_into_the_range() {
        assert!((norm(190.0, -180.0, 180.0) + 170.0).abs() < 1e-12);
        assert!((norm(-190.0, -180.0, 180.0) - 170.0).abs() < 1e-12);
        assert!((norm(10.0, -180.0, 180.0) - 10.0).abs() < 1e-12);
    }

    #[test]
    fn sidereal_time_at_j2000_greenwich() {
        let t = Time::from_millisecond(946_728_000_000).unwrap();
        assert!((local_mean_sidereal_time(t, 0.0) - 18.697_374_558).abs() < 1e-9);
        let east = local_mean_sidereal_time(t, 15.0);
        assert!((east - 19.697_374_558).abs() < 1e-9);
    }

    #[test]
    fn pulse_log_is_a_ring() {
        let log = PulseLog::with_capacity(2);
        let now = Instant::now();
        for ms in [1, 2, 3] {
            log.record(PulseRecord {
                issued: now,
                returned: now,
                issued_at: Time::UNIX_EPOCH,
                commanded_ms: ms,
                direction: GuideDirection::North,
                ok: true,
            });
        }
        let kept: Vec<i32> = log.snapshot().iter().map(|r| r.commanded_ms).collect();
        assert_eq!(kept, [2, 3]);
        log.clear();
        assert!(log.is_empty());
    }
}
