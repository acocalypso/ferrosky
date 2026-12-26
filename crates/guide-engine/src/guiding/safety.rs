// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Safety.cs

//! Port of `Guiding/Safety.cs`. T48 ports the [`SafetySettings`] record; T55 adds the runaway
//! detector, the mount-response monitor, the reacquire policy and the slow-processing monitor.
//! (`CoachMountGate` is an M7 Coach part; its M5 stand-in lives in `crate::coach`.)

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::{GuideAxis, MountSnapshot, PierSide, Time};

/// Safety limits. Defaults are deliberately conservative: they must never trip on normal guiding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafetySettings {
    /// Stop when an axis' pulse duty over `duty_window_sec` exceeds this fraction (0.5).
    pub max_pulse_duty: f64,
    /// Duty window, s (60).
    pub duty_window_sec: f64,
    /// Frames examined by the runaway detector (6).
    pub runaway_window: i32,
    /// Of `runaway_window` corrected frames, this many must have increased the error (5).
    pub runaway_min_increasing: i32,
    /// Minimum error (px) before a runaway can be declared (3).
    pub runaway_min_error_px: f64,
    /// Error must have grown by this factor over the window (2.5).
    pub runaway_growth_factor: f64,
    /// Consecutive large pulses without the expected star movement before "mount not
    /// responding" (3).
    pub not_responding_pulses: i32,
    /// A pulse counts as large when its expected move is at least this many pixels (3).
    pub not_responding_min_expected_px: f64,
    /// Observed move below this fraction of the expected move counts as "no response" (0.25).
    pub not_responding_fraction: f64,
    /// Lost-star reacquire timeout, s: a critical alert is raised, then (see
    /// `stop_on_lost_star_timeout`) guiding stops or keeps searching (60).
    pub reacquire_timeout_sec: f64,
    /// Stop guiding (Failed) at the lost-star timeout. Default false: keep searching like PHD2
    /// and resume when the star returns.
    pub stop_on_lost_star_timeout: bool,
    /// Seconds of searching near the last position before full-frame searches start (10).
    pub reacquire_local_search_sec: f64,
    /// During the full-frame phase, run a full-frame search every N frames (2).
    pub reacquire_full_frame_every: i32,
    /// Reacquired star mass must be within [1/f, f] of the lost star's mass (2.5).
    pub reacquire_mass_factor: f64,
    /// Reacquired star SNR must be at least this fraction of the lost star's SNR (0.4).
    pub reacquire_min_snr_fraction: f64,
    /// Exposure retries before reconnecting the camera (2).
    pub camera_retries: i32,
    /// Camera reconnects before failing (1).
    pub camera_reconnects: i32,
    /// Pointing change (arcmin) during an auto-pause beyond which guiding only resumes on
    /// request (5).
    pub large_move_arcmin: f64,
    /// Processing time per frame, ms (500). The slow-processing warning comes when the median of
    /// the last minute is above it; a single frame above it only gets a note (see
    /// `SlowProcessingMonitor`). With guide cycles over 30 s a minute holds too few frames for a
    /// median, so only notes come.
    pub slow_processing_ms: f64,
    /// Guiding Coach: seconds a Slewing/Homing/TrackingOff report must persist before it
    /// interrupts a session (8). Must exceed the longest pulse plus INDI's 3 s coordinate-motion
    /// window, which can report "slewing" briefly after guide pulses.
    pub coach_mount_interrupt_seconds: f64,
}

impl Default for SafetySettings {
    fn default() -> Self {
        Self {
            max_pulse_duty: 0.5,
            duty_window_sec: 60.0,
            runaway_window: 6,
            runaway_min_increasing: 5,
            runaway_min_error_px: 3.0,
            runaway_growth_factor: 2.5,
            not_responding_pulses: 3,
            not_responding_min_expected_px: 3.0,
            not_responding_fraction: 0.25,
            reacquire_timeout_sec: 60.0,
            stop_on_lost_star_timeout: false,
            reacquire_local_search_sec: 10.0,
            reacquire_full_frame_every: 2,
            reacquire_mass_factor: 2.5,
            reacquire_min_snr_fraction: 0.4,
            camera_retries: 2,
            camera_reconnects: 1,
            large_move_arcmin: 5.0,
            slow_processing_ms: 500.0,
            coach_mount_interrupt_seconds: 8.0,
        }
    }
}

/// Seconds between two timestamps, as .NET `TimeSpan.TotalSeconds` (100 ns ticks).
#[allow(
    clippy::cast_precision_loss,
    reason = "tick counts stay far below 2^53"
)]
fn seconds_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000_000.0
}

/// `Math.Sign` for doubles (0 for zero).
fn sign(x: f64) -> i32 {
    if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    }
}

/// Result of a safety check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyVerdict {
    /// Nothing wrong.
    Ok,
    /// Guiding makes things worse.
    Runaway,
    /// The mount ignores guide pulses.
    MountNotResponding,
}

/// Why [`RunawayDetector`] declared a runaway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunawayCause {
    /// The error kept growing in the same direction despite the corrections.
    ErrorGrowing,
    /// The pulse duty was implausibly high, also when the error stayed small (e.g. corrections
    /// swinging between North and South): no evidence of corrections with the wrong sign.
    PulseDuty,
}

#[derive(Debug, Clone)]
struct AxisHistory {
    s: SafetySettings,
    frames: VecDeque<(f64, bool)>,
    pulses: VecDeque<(Time, i32)>,
    pulse_ms_in_window: i64,
}

impl AxisHistory {
    fn new(s: SafetySettings) -> Self {
        Self {
            s,
            frames: VecDeque::new(),
            pulses: VecDeque::new(),
            pulse_ms_in_window: 0,
        }
    }

    fn reset(&mut self) {
        self.frames.clear();
        self.pulses.clear();
        self.pulse_ms_in_window = 0;
    }

    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "window sizes are small; pulse sums are far below 2^53"
    )]
    fn record(&mut self, time: Time, error: f64, pulse_ms: i32) -> Option<RunawayCause> {
        let s = &self.s;
        self.frames.push_back((error, pulse_ms != 0));
        while self.frames.len() as i64 > i64::from(s.runaway_window) + 1 {
            self.frames.pop_front();
        }

        if pulse_ms != 0 {
            let a = pulse_ms.wrapping_abs();
            self.pulses.push_back((time, a));
            self.pulse_ms_in_window += i64::from(a);
        }

        while let Some(&(t, ms)) = self.pulses.front() {
            if seconds_between(time, t) > s.duty_window_sec {
                self.pulse_ms_in_window -= i64::from(ms);
                self.pulses.pop_front();
            } else {
                break;
            }
        }

        // duty: only meaningful once the window is (nearly) filled
        if let Some(&(t, _)) = self.pulses.front()
            && seconds_between(time, t) >= s.duty_window_sec * 0.8
            && self.pulse_ms_in_window as f64 > s.max_pulse_duty * s.duty_window_sec * 1000.0
        {
            return Some(RunawayCause::PulseDuty);
        }

        if (self.frames.len() as i64) < i64::from(s.runaway_window) + 1 {
            return None;
        }

        let f: Vec<(f64, bool)> = self.frames.iter().copied().collect();
        let mut increasing = 0;
        let sgn = sign(f[f.len() - 1].0);
        for i in 1..f.len() {
            // a correction was issued after frame i-1 and the error grew with unchanged sign
            if f[i - 1].1
                && sign(f[i].0) == sgn
                && sign(f[i - 1].0) == sgn
                && f[i].0.abs() > f[i - 1].0.abs()
            {
                increasing += 1;
            }
        }

        let first = f[0].0.abs();
        let last = f[f.len() - 1].0.abs();
        if increasing >= s.runaway_min_increasing
            && last >= s.runaway_min_error_px
            && last >= s.runaway_growth_factor * first.max(0.5)
        {
            Some(RunawayCause::ErrorGrowing)
        } else {
            None
        }
    }
}

/// Detects guiding that makes things worse: per axis, the error keeps growing in the same
/// direction despite corrections, or the pulse duty is implausibly high. Operates on mount-axis
/// pixels.
#[derive(Debug, Clone)]
pub struct RunawayDetector {
    ra: AxisHistory,
    dec: AxisHistory,
    cause: Option<RunawayCause>,
}

impl RunawayDetector {
    /// A detector with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            ra: AxisHistory::new(settings.clone()),
            dec: AxisHistory::new(settings.clone()),
            cause: None,
        }
    }

    /// Why the last [`SafetyVerdict::Runaway`] was declared; `None` while none was.
    #[must_use]
    pub fn cause(&self) -> Option<RunawayCause> {
        self.cause
    }

    /// Forgets the history and the cause.
    pub fn reset(&mut self) {
        self.ra.reset();
        self.dec.reset();
        self.cause = None;
    }

    /// Records a guide frame: mount-axis error (px) and the pulse issued in response (signed ms,
    /// 0 = none). Returns the verdict and, for a runaway, the axis.
    pub fn record(
        &mut self,
        time: Time,
        ra_error: f64,
        ra_pulse_ms: i32,
        dec_error: f64,
        dec_pulse_ms: i32,
    ) -> (SafetyVerdict, Option<GuideAxis>) {
        if let Some(c) = self.ra.record(time, ra_error, ra_pulse_ms) {
            self.cause = Some(c);
            return (SafetyVerdict::Runaway, Some(GuideAxis::Ra));
        }
        if let Some(c) = self.dec.record(time, dec_error, dec_pulse_ms) {
            self.cause = Some(c);
            return (SafetyVerdict::Runaway, Some(GuideAxis::Dec));
        }
        (SafetyVerdict::Ok, None)
    }
}

/// Detects a mount that ignores guide pulses: several consecutive large pulses whose expected
/// star movement did not happen.
#[derive(Debug, Clone)]
pub struct MountResponseMonitor {
    settings: SafetySettings,
    consecutive: i32,
    pending: Option<(GuideAxis, f64, f64)>,
}

impl MountResponseMonitor {
    /// A monitor with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            settings: settings.clone(),
            consecutive: 0,
            pending: None,
        }
    }

    /// Forgets the counter and the pending pulse.
    pub fn reset(&mut self) {
        self.consecutive = 0;
        self.pending = None;
    }

    /// Records a pulse just issued. `expected_move_px` is the signed expected change of the
    /// mount-axis error (usually -error x aggressiveness for a guide correction).
    pub fn pulse_issued(&mut self, axis: GuideAxis, error_before: f64, expected_move_px: f64) {
        if expected_move_px.abs() >= self.settings.not_responding_min_expected_px {
            self.pending = Some((axis, error_before, expected_move_px));
        }
    }

    /// Evaluates the next frame's mount-axis errors. Returns true when the mount is deemed
    /// unresponsive.
    pub fn evaluate(&mut self, ra_error: f64, dec_error: f64) -> bool {
        let Some((axis, error_before, expected)) = self.pending.take() else {
            return false;
        };
        let after = if axis == GuideAxis::Ra {
            ra_error
        } else {
            dec_error
        };
        let observed = after - error_before;

        // observed movement in the expected direction, as a fraction of what was expected
        let fraction = observed / expected;
        if fraction < self.settings.not_responding_fraction {
            self.consecutive += 1;
        } else {
            self.consecutive = 0;
        }

        self.consecutive >= self.settings.not_responding_pulses
    }

    /// A frame passed without a large pulse to evaluate; does not reset the counter.
    pub fn no_pulse(&mut self) {
        self.pending = None;
    }
}

/// Why guiding is auto-paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MountPauseReason {
    /// Guiding may run.
    #[default]
    None,
    /// The mount slews.
    Slewing,
    /// The mount is parked.
    Parked,
    /// The mount homes.
    Homing,
    /// Tracking is off.
    TrackingOff,
    /// The mount is disconnected.
    Disconnected,
}

/// Decides when guiding must be auto-paused based on the mount state, and whether a resume needs
/// a request.
#[derive(Debug, Clone)]
pub struct MountStateWatcher {
    settings: SafetySettings,
    paused_at: Option<MountSnapshot>,
    current_reason: MountPauseReason,
    requires_explicit_resume: bool,
}

impl MountStateWatcher {
    /// A watcher with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            settings: settings.clone(),
            paused_at: None,
            current_reason: MountPauseReason::None,
            requires_explicit_resume: false,
        }
    }

    /// The reason of the last update.
    #[must_use]
    pub fn current_reason(&self) -> MountPauseReason {
        self.current_reason
    }

    /// True when the mount moved more than the threshold while paused; resume then needs an
    /// explicit request.
    #[must_use]
    pub fn requires_explicit_resume(&self) -> bool {
        self.requires_explicit_resume
    }

    /// The pause reason a snapshot implies.
    #[must_use]
    pub fn evaluate(m: &MountSnapshot) -> MountPauseReason {
        if !m.is_connected {
            MountPauseReason::Disconnected
        } else if m.is_parked {
            MountPauseReason::Parked
        } else if m.is_homing {
            MountPauseReason::Homing
        } else if m.is_slewing {
            MountPauseReason::Slewing
        } else if !m.is_tracking {
            MountPauseReason::TrackingOff
        } else {
            MountPauseReason::None
        }
    }

    /// Updates with the latest snapshot; returns the pause reason (`None` = guiding may run).
    pub fn update(&mut self, m: &MountSnapshot) -> MountPauseReason {
        let reason = Self::evaluate(m);
        if reason != MountPauseReason::None && self.current_reason == MountPauseReason::None {
            self.paused_at = Some(*m);
            self.requires_explicit_resume = false;
        }

        if reason != MountPauseReason::None
            && self
                .paused_at
                .as_ref()
                .is_some_and(|p| self.moved_far(p, m))
        {
            self.requires_explicit_resume = true;
        }

        if reason == MountPauseReason::None
            && self.current_reason != MountPauseReason::None
            && self
                .paused_at
                .as_ref()
                .is_some_and(|p| self.moved_far(p, m))
        {
            self.requires_explicit_resume = true;
        }

        self.current_reason = reason;
        reason
    }

    /// Clears the explicit-resume requirement.
    pub fn clear_explicit_resume(&mut self) {
        self.requires_explicit_resume = false;
        self.paused_at = None;
    }

    fn moved_far(&self, a: &MountSnapshot, b: &MountSnapshot) -> bool {
        Self::moved_far_limit(a, b, self.settings.large_move_arcmin)
    }

    /// True when the pier side changed or the pointing moved more than `limit_arcmin`.
    #[must_use]
    pub fn moved_far_limit(a: &MountSnapshot, b: &MountSnapshot, limit_arcmin: f64) -> bool {
        (a.pier_side != PierSide::Unknown
            && b.pier_side != PierSide::Unknown
            && a.pier_side != b.pier_side)
            || Self::separation_arcmin(a, b).is_some_and(|sep| sep > limit_arcmin)
    }

    /// Pointing separation between two snapshots (arcmin), `None` without coordinates.
    #[must_use]
    pub fn separation_arcmin(a: &MountSnapshot, b: &MountSnapshot) -> Option<f64> {
        let (ra1, ra2, d1, d2) = (
            a.right_ascension_hours?,
            b.right_ascension_hours?,
            a.declination_deg?,
            b.declination_deg?,
        );
        let mut dra = (ra2 - ra1) * 15.0;
        dra = ((dra + 540.0) % 360.0) - 180.0;
        Some(
            ((dra * (d1 * std::f64::consts::PI / 180.0).cos()).powi(2) + (d2 - d1).powi(2)).sqrt()
                * 60.0,
        )
    }
}

/// What to do after a failed exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraFailureAction {
    /// Retry the exposure.
    Retry,
    /// Reconnect the camera.
    Reconnect,
    /// Give up.
    Fail,
}

/// Camera failure escalation: retry exposure, reconnect, fail. A successful frame resets it.
#[derive(Debug, Clone)]
pub struct CameraRetryPolicy {
    settings: SafetySettings,
    retries: i32,
    reconnects: i32,
}

impl CameraRetryPolicy {
    /// A policy with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            settings: settings.clone(),
            retries: 0,
            reconnects: 0,
        }
    }

    /// A frame arrived: start over.
    pub fn success(&mut self) {
        self.retries = 0;
        self.reconnects = 0;
    }

    /// An exposure failed: the next escalation step.
    pub fn failure(&mut self) -> CameraFailureAction {
        if self.retries < self.settings.camera_retries {
            self.retries += 1;
            return CameraFailureAction::Retry;
        }
        if self.reconnects < self.settings.camera_reconnects {
            self.reconnects += 1;
            self.retries = 0;
            return CameraFailureAction::Reconnect;
        }
        CameraFailureAction::Fail
    }
}

/// Result of [`SlowProcessingMonitor::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowProcessingVerdict {
    /// Nothing to report.
    None,
    /// A slow frame while most frames are processed in time: a note for the log.
    SlowFrame,
    /// The median of the last minute is above the limit: the slow-processing warning.
    SlowMedian,
}

/// Watches how long the guider takes to process a frame. A single slow frame is normal when the
/// computer is busy with other work for a moment, so it only gets a note. The warning comes when
/// the median of the last minute is above `SafetySettings::slow_processing_ms`. Each is reported
/// at most every [`SlowProcessingMonitor::REPORT_INTERVAL`]. Times are monotonic (since the guider
/// started), so setting the clock during the night does not silence it.
#[derive(Debug, Clone)]
pub struct SlowProcessingMonitor {
    settings: SafetySettings,
    frames: VecDeque<(Duration, f64)>,
    first_frame: Duration,
    last_warning: Option<Duration>,
    last_note: Option<Duration>,
    pending_frames: i32,
    pending_max_ms: f64,
    unreported_slow_frames: i32,
    unreported_max_ms: f64,
}

impl SlowProcessingMonitor {
    /// The frames of this last span make the median.
    pub const WINDOW: Duration = Duration::from_secs(60);
    /// Shortest time between two warnings, and between two notes.
    pub const REPORT_INTERVAL: Duration = Duration::from_secs(300);
    // With long exposures a minute holds only a few frames, and one slow frame of two must not
    // make the median.
    const MIN_FRAMES: usize = 3;

    /// A monitor with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            settings: settings.clone(),
            frames: VecDeque::new(),
            first_frame: Duration::ZERO,
            last_warning: None,
            last_note: None,
            pending_frames: 0,
            pending_max_ms: 0.0,
            unreported_slow_frames: 0,
            unreported_max_ms: 0.0,
        }
    }

    /// Slow frames since the previous note that got no report of their own; set when a note is
    /// returned.
    #[must_use]
    pub fn unreported_slow_frames(&self) -> i32 {
        self.unreported_slow_frames
    }

    /// The longest processing time (ms) of [`Self::unreported_slow_frames`].
    #[must_use]
    pub fn unreported_max_ms(&self) -> f64 {
        self.unreported_max_ms
    }

    /// Records the processing time of a frame at monotonic time `now`. The returned median is the
    /// median of the last minute when it was computed (for a slow frame, once a minute of frames
    /// is in), otherwise NaN.
    pub fn record(&mut self, now: Duration, processing_ms: f64) -> (SlowProcessingVerdict, f64) {
        let mut median_ms = f64::NAN;
        while let Some(&(t, _)) = self.frames.front() {
            if now.saturating_sub(t) > Self::WINDOW {
                self.frames.pop_front();
            } else {
                break;
            }
        }

        if self.frames.is_empty() {
            self.first_frame = now;
        }

        self.frames.push_back((now, processing_ms));

        // The median is only computed for a slow frame: while it is above the limit, at least
        // half of the frames are slow, so one comes soon, and the usual fast frame costs nothing.
        if processing_ms <= self.settings.slow_processing_ms {
            return (SlowProcessingVerdict::None, median_ms);
        }

        if now.saturating_sub(self.first_frame) >= Self::WINDOW
            && self.frames.len() >= Self::MIN_FRAMES
        {
            median_ms = self.median();
            if median_ms > self.settings.slow_processing_ms {
                // still slow after a warning: no note for each slow frame in between
                if let Some(w) = self.last_warning
                    && now.saturating_sub(w) < Self::REPORT_INTERVAL
                {
                    return (self.count_unreported(processing_ms), median_ms);
                }

                self.last_warning = Some(now);
                return (SlowProcessingVerdict::SlowMedian, median_ms);
            }
        }

        if let Some(n) = self.last_note
            && now.saturating_sub(n) < Self::REPORT_INTERVAL
        {
            return (self.count_unreported(processing_ms), median_ms);
        }

        self.last_note = Some(now);
        self.unreported_slow_frames = self.pending_frames;
        self.unreported_max_ms = self.pending_max_ms;
        self.pending_frames = 0;
        self.pending_max_ms = 0.0;
        (SlowProcessingVerdict::SlowFrame, median_ms)
    }

    fn count_unreported(&mut self, processing_ms: f64) -> SlowProcessingVerdict {
        self.pending_frames += 1;
        self.pending_max_ms = self.pending_max_ms.max(processing_ms);
        SlowProcessingVerdict::None
    }

    fn median(&self) -> f64 {
        let mut values: Vec<f64> = self.frames.iter().map(|f| f.1).collect();
        values.sort_by(f64::total_cmp);
        let n = values.len();
        if n % 2 == 1 {
            values[n / 2]
        } else {
            f64::midpoint(values[(n / 2) - 1], values[n / 2])
        }
    }
}

/// What the lost-star search does this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReacquireAction {
    /// Search around the last known position only.
    SearchLocal,
    /// Run a full-frame star search this frame.
    SearchFullFrame,
    /// Timeout reached: fail.
    GiveUp,
}

/// Lost-star reacquisition policy with a plausibility check on candidate stars.
#[derive(Debug, Clone)]
pub struct ReacquirePolicy {
    settings: SafetySettings,
    lost_since: Option<Time>,
    frames: i64,
    lost_mass: f64,
    lost_snr: f64,
    give_up_search_interval: Duration,
    next_give_up_search: Option<Time>,
}

impl ReacquirePolicy {
    /// First interval of the full-frame search after the timeout; it doubles up to
    /// [`Self::GIVE_UP_SEARCH_MAX_INTERVAL`].
    pub const GIVE_UP_SEARCH_FIRST_INTERVAL: Duration = Duration::from_secs(2);
    /// Longest interval of the full-frame search after the timeout.
    pub const GIVE_UP_SEARCH_MAX_INTERVAL: Duration = Duration::from_secs(30);

    /// A policy with the given limits.
    #[must_use]
    pub fn new(settings: &SafetySettings) -> Self {
        Self {
            settings: settings.clone(),
            lost_since: None,
            frames: 0,
            lost_mass: 0.0,
            lost_snr: 0.0,
            give_up_search_interval: Duration::ZERO,
            next_give_up_search: None,
        }
    }

    /// True while a star is lost.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.lost_since.is_some()
    }

    /// When the star was lost.
    #[must_use]
    pub fn lost_since(&self) -> Option<Time> {
        self.lost_since
    }

    /// The guide star was lost (ignored while already lost).
    pub fn star_lost(&mut self, now: Time, last_good_mass: f64, last_good_snr: f64) {
        if self.lost_since.is_some() {
            return;
        }
        self.lost_since = Some(now);
        self.frames = 0;
        self.lost_mass = last_good_mass;
        self.lost_snr = last_good_snr;
        self.give_up_search_interval = Self::GIVE_UP_SEARCH_FIRST_INTERVAL;
        self.next_give_up_search = None;
    }

    /// After the timeout ([`ReacquireAction::GiveUp`] while the guider keeps searching): whether a
    /// full-frame search is due. The interval doubles from
    /// [`Self::GIVE_UP_SEARCH_FIRST_INTERVAL`] up to [`Self::GIVE_UP_SEARCH_MAX_INTERVAL`]. The
    /// search near the last position still runs on every frame.
    pub fn full_frame_search_due(&mut self, now: Time) -> bool {
        if self.lost_since.is_none() || self.next_give_up_search.is_some_and(|n| now < n) {
            return false;
        }

        let step = jiff::SignedDuration::try_from(self.give_up_search_interval)
            .unwrap_or(jiff::SignedDuration::MAX);
        self.next_give_up_search = Some(now.checked_add(step).unwrap_or(now));
        self.give_up_search_interval =
            (self.give_up_search_interval * 2).min(Self::GIVE_UP_SEARCH_MAX_INTERVAL);
        true
    }

    /// Forgets the loss.
    pub fn reset(&mut self) {
        self.lost_since = None;
    }

    /// Seconds since the loss (0 when none).
    #[must_use]
    pub fn elapsed_sec(&self, now: Time) -> f64 {
        self.lost_since.map_or(0.0, |l| seconds_between(now, l))
    }

    /// The next action; `None` when no star is lost (C# throws).
    pub fn next(&mut self, now: Time) -> Option<ReacquireAction> {
        self.lost_since?;
        let elapsed = self.elapsed_sec(now);
        if elapsed >= self.settings.reacquire_timeout_sec {
            return Some(ReacquireAction::GiveUp);
        }

        self.frames += 1;
        if elapsed < self.settings.reacquire_local_search_sec {
            return Some(ReacquireAction::SearchLocal);
        }

        let every = i64::from(self.settings.reacquire_full_frame_every.max(1));
        Some(if self.frames % every == 0 {
            ReacquireAction::SearchFullFrame
        } else {
            ReacquireAction::SearchLocal
        })
    }

    /// Whether a candidate star is plausibly the lost guide star (mass/SNR close to the last good
    /// values).
    #[must_use]
    pub fn is_plausible(&self, mass: f64, snr: f64) -> bool {
        if self.lost_mass > 0.0 {
            let ratio = mass / self.lost_mass;
            if ratio > self.settings.reacquire_mass_factor
                || ratio < 1.0 / self.settings.reacquire_mass_factor
            {
                return false;
            }
        }

        self.lost_snr <= 0.0 || snr >= self.settings.reacquire_min_snr_fraction * self.lost_snr
    }
}
