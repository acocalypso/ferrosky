// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimulatedMount.cs

//! Simulated equatorial mount: a physical model of the pointing error in arcsec on the sky, driven by
//! tracking errors and guide pulses. Implements [`PulseOutput`] (pulse guiding) and [`MountState`].
//!
//! Conventions: the pointing error is where the telescope points relative to the target, RA positive
//! East (great-circle arcsec), Dec positive North. A star therefore appears displaced by the negative
//! pointing error. Time `t` is [`Clock::now_seconds`] of the shared clock.
//!
//! Guide pulses: West moves the pointing West (RA error decreases) by
//! `rate·15.041″/s·cos(dec)·duration` ([`SIDEREAL_ARCSEC_PER_SEC`]), East the opposite; North moves the
//! pointing North by `rate·15.041″/s·duration` (reversed on pier side West when
//! `dec_guide_reversed_on_west_pier`, and reversed again by the invert-Dec fault). Speeds are scaled per
//! direction (`ra_west_efficiency` ...), the first `ra_stiction_ms` / `dec_stiction_ms` of a pulse produce no
//! motion, and Dec reversals first take up the backlash dead band. The motion is spread linearly over the
//! pulse, and `pulse` advances the clock by the pulse duration.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "faithful port: literal C# integer conversions"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::config::{MountSimConfig, SkyOffset};
use super::sim_random::{SimRng, hash};
use crate::core::sidereal;
use crate::core::{
    Clock, GuideAxis, GuideDirection, MountSnapshot, MountState, PierSide, PulseError, PulseOutput,
};

/// Sidereal rate in arcsec of RA axis angle per second.
pub const SIDEREAL_ARCSEC_PER_SEC: f64 = sidereal::ARCSEC_PER_SECOND;

/// SI seconds per sidereal hour.
pub const SECONDS_PER_SIDEREAL_HOUR: f64 = sidereal::HOUR_SECONDS;

const WALK_STEP_SEC: f64 = 1.0;

/// Breakdown of the mount pointing error at one instant (all [`SkyOffset`] in arcsec on the sky).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PointingErrorBreakdown {
    /// Periodic error.
    pub periodic_error: SkyOffset,
    /// Constant drifts.
    pub drift: SkyOffset,
    /// Random walk.
    pub random_walk: SkyOffset,
    /// Wind gusts.
    pub wind: SkyOffset,
    /// Displacement by guide pulses.
    pub guiding: SkyOffset,
    /// Slews and the drift while tracking is off.
    pub moves: SkyOffset,
    /// Sudden jumps ([`SimulatedMount::bump`]), not seen by the mount's encoders.
    pub bumps: SkyOffset,
}

impl PointingErrorBreakdown {
    /// The sum of all components.
    #[must_use]
    pub fn total(&self) -> SkyOffset {
        self.periodic_error
            + self.drift
            + self.random_walk
            + self.wind
            + self.guiding
            + self.moves
            + self.bumps
    }
}

#[derive(Debug, Clone, Copy)]
struct MoveSegment {
    start: f64,
    end: f64,
    v_ra: f64,
    v_dec: f64,
}

#[derive(Debug, Clone, Copy)]
struct Gust {
    start: f64,
    duration: f64,
    ra: f64,
    dec: f64,
}

/// Non-overlapping guide motion segments of one axis with prefix sums for O(log n) evaluation.
#[derive(Debug)]
struct AxisPulses {
    starts: Vec<f64>,
    ends: Vec<f64>,
    velocities: Vec<f64>,
    /// `prefix[k]` = displacement of the first k segments.
    prefix: Vec<f64>,
}

impl AxisPulses {
    fn new() -> Self {
        Self {
            starts: Vec::new(),
            ends: Vec::new(),
            velocities: Vec::new(),
            prefix: vec![0.0],
        }
    }

    fn add(&mut self, start: f64, end: f64, velocity: f64) {
        if end <= start || velocity == 0.0 {
            return;
        }
        if let Some(&last_end) = self.ends.last()
            && last_end > start
        {
            self.truncate_at(start);
        }
        self.starts.push(start);
        self.ends.push(end);
        self.velocities.push(velocity);
        let last = self.prefix[self.prefix.len() - 1];
        self.prefix.push(last + velocity * (end - start));
    }

    /// Stops the last segment at `t` (a newer pulse or a cancellation replaces it).
    fn truncate_at(&mut self, t: f64) {
        let Some(k) = self.starts.len().checked_sub(1) else {
            return;
        };
        if self.ends[k] <= t {
            return;
        }
        if t <= self.starts[k] {
            self.starts.pop();
            self.ends.pop();
            self.velocities.pop();
            self.prefix.pop();
            return;
        }
        self.ends[k] = t;
        self.prefix[k + 1] = self.prefix[k] + self.velocities[k] * (t - self.starts[k]);
    }

    fn displacement_at(&self, t: f64) -> f64 {
        // number of segments completely finished by t
        let (mut lo, mut hi) = (0usize, self.ends.len());
        while lo < hi {
            let mid = usize::midpoint(lo, hi);
            if self.ends[mid] <= t {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut d = self.prefix[lo];
        if lo < self.starts.len() && t > self.starts[lo] {
            d += self.velocities[lo] * (t - self.starts[lo]);
        }
        d
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Ra,
    Dec,
}

#[allow(clippy::struct_excessive_bools, reason = "mirrors the C# fields")]
struct Inner {
    ra_pulses: AxisPulses,
    dec_pulses: AxisPulses,
    moves: Vec<MoveSegment>,
    bumps: Vec<(f64, SkyOffset)>,
    walk_ra: Vec<f64>,
    walk_dec: Vec<f64>,
    walk_rng: SimRng,
    gusts: Vec<Gust>,
    gust_rng: SimRng,
    gusts_generated_until: f64,
    max_gust_duration: f64,
    declination_deg: f64,
    guide_rate_ra: f64,
    guide_rate_dec: f64,
    pier_side: PierSide,
    is_parked: bool,
    is_tracking: bool,
    tracking_off_move: Option<usize>,
    slew_end: f64,
    not_responding_until: f64,
    invert_dec_until: f64,
    rotator_angle_deg: Option<f64>,
    rotator_moving: bool,
    rotator_turning: bool,
    /// Reported RA = true RA + this (a sync moves the reported coordinates, not the axis).
    sync_offset_hours: f64,
    /// Pier side from each time on, for the axis angle at past times.
    pier_sides: Vec<(f64, PierSide)>,
    /// Dec backlash: position of the motor inside the dead band, 0 .. `dec_backlash_arcsec`.
    backlash_play: f64,
    not_responding: bool,
    invert_dec_pulses: bool,
    reported_pier_side_override: Option<PierSide>,
    pulse_count: i32,
}

/// Simulated equatorial mount (see the module documentation).
pub struct SimulatedMount {
    /// The configuration.
    pub config: MountSimConfig,
    clock: Arc<dyn Clock>,
    is_connected: AtomicBool,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for SimulatedMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatedMount")
            .field("name", &self.config.name)
            .finish_non_exhaustive()
    }
}

impl SimulatedMount {
    /// Creates the mount on `clock`.
    #[must_use]
    pub fn new(config: MountSimConfig, clock: Arc<dyn Clock>) -> Self {
        let seed = i64::from(config.seed).cast_unsigned();
        let inner = Inner {
            ra_pulses: AxisPulses::new(),
            dec_pulses: AxisPulses::new(),
            moves: Vec::new(),
            bumps: Vec::new(),
            walk_ra: vec![0.0],
            walk_dec: vec![0.0],
            walk_rng: SimRng::from_keys(&[seed, 0x57A1C]),
            gusts: Vec::new(),
            gust_rng: SimRng::from_keys(&[seed, 0x6057]),
            gusts_generated_until: 0.0,
            max_gust_duration: 0.0,
            declination_deg: config.declination_deg,
            guide_rate_ra: config.guide_rate_ra,
            guide_rate_dec: config.guide_rate_dec,
            pier_side: config.pier_side,
            is_parked: false,
            is_tracking: true,
            tracking_off_move: None,
            slew_end: f64::NEG_INFINITY,
            not_responding_until: f64::NEG_INFINITY,
            invert_dec_until: f64::NEG_INFINITY,
            rotator_angle_deg: None,
            rotator_moving: false,
            rotator_turning: false,
            sync_offset_hours: 0.0,
            pier_sides: vec![(f64::NEG_INFINITY, config.pier_side)],
            backlash_play: 0.0,
            not_responding: false,
            invert_dec_pulses: false,
            reported_pier_side_override: None,
            pulse_count: 0,
        };
        Self {
            config,
            clock,
            is_connected: AtomicBool::new(true),
            inner: Mutex::new(inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Display name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// True while connected (settable).
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::SeqCst)
    }

    /// Connects or disconnects the mount.
    pub fn set_connected(&self, connected: bool) {
        self.is_connected.store(connected, Ordering::SeqCst);
    }

    /// Fault: pulses are accepted but produce no motion (mount not responding).
    pub fn set_not_responding(&self, on: bool) {
        self.lock().not_responding = on;
    }

    /// Fault: Dec pulses move in the opposite direction to the normal model (e.g. unexpected Dec reversal after a flip).
    pub fn set_invert_dec_pulses(&self, on: bool) {
        self.lock().invert_dec_pulses = on;
    }

    /// Fault: pulses produce no motion until `duration` from now (like [`Self::set_not_responding`], but timed).
    pub fn stop_responding_for(&self, duration: Duration) {
        let mut g = self.lock();
        g.not_responding_until = self.clock.now_seconds() + duration.as_secs_f64();
    }

    /// Fault: Dec pulses move the wrong way until `duration` from now (like [`Self::set_invert_dec_pulses`], but timed).
    pub fn invert_dec_pulses_for(&self, duration: Duration) {
        let mut g = self.lock();
        g.invert_dec_until = self.clock.now_seconds() + duration.as_secs_f64();
    }

    /// Fault: the pointing jumps by `offset` (arcsec on the sky) now, once, e.g. a knock against the tripod.
    /// The mount's encoders don't see it (reported coordinates are unchanged).
    pub fn bump(&self, offset: SkyOffset) {
        let mut g = self.lock();
        g.bumps.push((self.clock.now_seconds(), offset));
    }

    /// Fault: when set, the snapshot reports this pier side regardless of the physical one.
    pub fn set_reported_pier_side_override(&self, side: Option<PierSide>) {
        self.lock().reported_pier_side_override = side;
    }

    /// The pier side override of the snapshot.
    #[must_use]
    pub fn reported_pier_side_override(&self) -> Option<PierSide> {
        self.lock().reported_pier_side_override
    }

    /// Mechanical angle of a simulated rotator reported in the snapshot (degrees), `None` for none. It turns nothing by itself:
    /// a guide camera that turns with it is turned with `SimulatedCamera::rotate_camera`.
    #[must_use]
    pub fn rotator_angle_deg(&self) -> Option<f64> {
        self.lock().rotator_angle_deg
    }

    /// Sets the simulated rotator angle.
    pub fn set_rotator_angle_deg(&self, v: Option<f64>) {
        self.lock().rotator_angle_deg = v;
    }

    /// Whether the snapshot reports the simulated rotator's driver as moving.
    #[must_use]
    pub fn rotator_moving(&self) -> bool {
        self.lock().rotator_moving
    }

    /// Sets whether the rotator's driver reports moving.
    pub fn set_rotator_moving(&self, v: bool) {
        self.lock().rotator_moving = v;
    }

    /// Whether the snapshot reports the simulated rotator's angle as changing.
    #[must_use]
    pub fn rotator_turning(&self) -> bool {
        self.lock().rotator_turning
    }

    /// Sets whether the rotator's angle is reported as changing.
    pub fn set_rotator_turning(&self, v: bool) {
        self.lock().rotator_turning = v;
    }

    /// Physical pier side.
    #[must_use]
    pub fn pier_side(&self) -> PierSide {
        self.lock().pier_side
    }

    /// Declination, degrees.
    #[must_use]
    pub fn declination_deg(&self) -> f64 {
        self.lock().declination_deg
    }

    /// RA guide rate.
    #[must_use]
    pub fn guide_rate_ra(&self) -> f64 {
        self.lock().guide_rate_ra
    }

    /// Dec guide rate.
    #[must_use]
    pub fn guide_rate_dec(&self) -> f64 {
        self.lock().guide_rate_dec
    }

    /// Total number of pulses received (including ignored ones).
    #[must_use]
    pub fn pulse_count(&self) -> i32 {
        self.lock().pulse_count
    }

    /// Current Dec backlash take-up position, 0 .. `dec_backlash_arcsec` (diagnostics).
    #[must_use]
    pub fn dec_backlash_play(&self) -> f64 {
        self.lock().backlash_play
    }

    /// True while a slew runs.
    #[must_use]
    pub fn is_slewing(&self) -> bool {
        let g = self.lock();
        self.clock.now_seconds() < g.slew_end
    }

    /// Pointing error (arcsec on the sky) at time `t` seconds.
    #[must_use]
    pub fn get_pointing_error(&self, t: f64) -> SkyOffset {
        self.get_pointing_error_breakdown(t).total()
    }

    /// Pointing error now.
    #[must_use]
    pub fn get_pointing_error_now(&self) -> SkyOffset {
        self.get_pointing_error(self.clock.now_seconds())
    }

    /// Pointing error at time `t` split into its physical components.
    #[must_use]
    pub fn get_pointing_error_breakdown(&self, t: f64) -> PointingErrorBreakdown {
        let mut g = self.lock();
        g.breakdown(&self.config, t)
    }

    /// Periodic error on the sky (arcsec, RA) at time `t`.
    #[must_use]
    pub fn periodic_error_at(&self, t: f64) -> f64 {
        self.get_pointing_error_breakdown(t).periodic_error.ra
    }

    /// Changes the declination (affects cos(dec) scaling of RA pulses and periodic error from now on).
    pub fn set_declination(&self, deg: f64) {
        self.lock().declination_deg = deg;
    }

    /// Changes the guide rates.
    pub fn set_guide_rates(&self, ra_rate: f64, dec_rate: f64) {
        let mut g = self.lock();
        g.guide_rate_ra = ra_rate;
        g.guide_rate_dec = dec_rate;
    }

    /// Performs a meridian flip: the physical pier side toggles (image rotates by 180°).
    pub fn meridian_flip(&self) {
        let mut g = self.lock();
        let side = if g.pier_side == PierSide::West {
            PierSide::East
        } else {
            PierSide::West
        };
        g.set_pier_side(side, self.clock.now_seconds());
    }

    /// Sets the physical pier side.
    pub fn set_pier_side(&self, side: PierSide) {
        let mut g = self.lock();
        g.set_pier_side(side, self.clock.now_seconds());
    }

    /// A sync: the reported right ascension changes by `ra_offset_hours`, the axis does not move.
    pub fn sync(&self, ra_offset_hours: f64) {
        self.lock().sync_offset_hours += ra_offset_hours;
    }

    /// Local sidereal time (hours, not wrapped) at time `t` seconds.
    #[must_use]
    pub fn sidereal_time_hours(&self, t: f64) -> f64 {
        sidereal_time_hours(&self.config, t)
    }

    /// RA axis angle in tracking seconds at time `t`: hour angle of the true pointing, plus 12 h on the
    /// West pier side (the axis is turned by 180° for the same hour angle).
    #[must_use]
    pub fn axis_seconds_at(&self, t: f64) -> f64 {
        let g = self.lock();
        g.axis_seconds_at(&self.config, t)
    }

    /// Starts a slew that moves the pointing by the given offset (arcsec on the sky) linearly over
    /// `duration`. The snapshot's `is_slewing` is true meanwhile and pulses are ignored.
    pub fn start_slew(&self, offset: SkyOffset, duration: Duration) {
        let mut g = self.lock();
        let now = self.clock.now_seconds();
        let d = duration.as_secs_f64().max(1e-3);
        g.moves.push(MoveSegment {
            start: now,
            end: now + d,
            v_ra: offset.ra / d,
            v_dec: offset.dec / d,
        });
        g.slew_end = now + d;
    }

    /// Stops or starts sidereal tracking. With tracking off the pointing drifts East at the sidereal rate.
    pub fn set_tracking(&self, on: bool) {
        let mut g = self.lock();
        g.set_tracking(on, self.clock.now_seconds());
    }

    /// Parks the mount (tracking stops).
    pub fn park(&self) {
        let mut g = self.lock();
        g.is_parked = true;
        g.set_tracking(false, self.clock.now_seconds());
    }

    /// Unparks the mount (tracking resumes).
    pub fn unpark(&self) {
        let mut g = self.lock();
        g.is_parked = false;
        g.set_tracking(true, self.clock.now_seconds());
    }
}

fn sidereal_time_hours(config: &MountSimConfig, t: f64) -> f64 {
    config
        .sidereal_time_at_start_hours
        .unwrap_or(config.right_ascension_hours)
        + t / SECONDS_PER_SIDEREAL_HOUR
}

impl Inner {
    fn set_pier_side(&mut self, side: PierSide, now: f64) {
        self.pier_side = side;
        self.pier_sides.push((now, side));
    }

    fn pier_side_at(&self, t: f64) -> PierSide {
        for &(pt, side) in self.pier_sides.iter().rev() {
            if pt <= t {
                return side;
            }
        }
        self.pier_sides[0].1
    }

    // right ascension of the true pointing: follows slews and tracking-off drift (East = increasing RA), not tracking
    // errors (not wrapped). With tracking off it grows like the sidereal time, so the hour angle stands still.
    fn true_right_ascension_hours(&self, config: &MountSimConfig, t: f64) -> f64 {
        let cos_dec = (self.declination_deg * std::f64::consts::PI / 180.0)
            .cos()
            .max(1e-6);
        config.right_ascension_hours + self.moves_at(t).ra / (15.0 * 3600.0 * cos_dec)
    }

    fn axis_seconds_at(&self, config: &MountSimConfig, t: f64) -> f64 {
        let hours = sidereal_time_hours(config, t) - self.true_right_ascension_hours(config, t)
            + if self.pier_side_at(t) == PierSide::West {
                12.0
            } else {
                0.0
            };
        hours * SECONDS_PER_SIDEREAL_HOUR
    }

    fn set_tracking(&mut self, on: bool, now: f64) {
        if !on && self.is_tracking {
            let v = SIDEREAL_ARCSEC_PER_SEC
                * (self.declination_deg * std::f64::consts::PI / 180.0).cos();
            self.moves.push(MoveSegment {
                start: now,
                end: f64::INFINITY,
                v_ra: v,
                v_dec: 0.0,
            });
            self.tracking_off_move = Some(self.moves.len() - 1);
        } else if on
            && !self.is_tracking
            && let Some(i) = self.tracking_off_move
        {
            self.moves[i].end = now;
            self.tracking_off_move = None;
        }
        self.is_tracking = on;
    }

    fn breakdown(&mut self, config: &MountSimConfig, mut t: f64) -> PointingErrorBreakdown {
        if t < 0.0 {
            t = 0.0;
        }
        let cos_dec = (self.declination_deg * std::f64::consts::PI / 180.0).cos();
        // the worm turns with the RA axis: its angle in tracking seconds, or the plain time
        let tau = if config.periodic_error_follows_axis {
            self.axis_seconds_at(config, t)
        } else {
            t
        };
        let mut pe = 0.0;
        for (i, term) in config.periodic_error.iter().enumerate() {
            let amplitude = term.amplitude_arcsec
                * (1.0
                    + wander(
                        config,
                        term.amplitude_change,
                        term.amplitude_change_sec,
                        i,
                        0,
                        tau,
                    ));
            let phase = term.phase_rad
                + wander(
                    config,
                    term.phase_change_rad,
                    term.phase_change_sec,
                    i,
                    1,
                    tau,
                );
            pe += amplitude * (2.0 * std::f64::consts::PI * tau / term.period_sec + phase).sin();
        }

        let dec_drift = config.dec_drift_arcsec_per_min * t / 60.0
            + config.dec_drift_change_per_hour * t * t / (2.0 * 3600.0 * 60.0);
        let drift = SkyOffset::new(config.ra_drift_arcsec_per_min * t / 60.0, dec_drift);
        PointingErrorBreakdown {
            periodic_error: SkyOffset::new(pe * cos_dec, 0.0),
            drift,
            random_walk: self.random_walk_at(config, t),
            wind: self.wind_at(config, t),
            guiding: SkyOffset::new(
                self.ra_pulses.displacement_at(t),
                self.dec_pulses.displacement_at(t),
            ),
            moves: self.moves_at(t),
            bumps: self.bumps_at(t),
        }
    }

    fn moves_at(&self, t: f64) -> SkyOffset {
        let (mut ra, mut dec) = (0.0, 0.0);
        for m in &self.moves {
            if t <= m.start {
                continue;
            }
            let dt = t.min(m.end) - m.start;
            ra += m.v_ra * dt;
            dec += m.v_dec * dt;
        }
        SkyOffset::new(ra, dec)
    }

    fn bumps_at(&self, t: f64) -> SkyOffset {
        let mut sum = SkyOffset::ZERO;
        for &(bt, offset) in &self.bumps {
            if bt < t {
                sum = sum + offset;
            }
        }
        sum
    }

    fn random_walk_at(&mut self, config: &MountSimConfig, t: f64) -> SkyOffset {
        let sigma = config.random_walk_arcsec_per_sqrt_sec;
        if sigma <= 0.0 {
            return SkyOffset::ZERO;
        }
        let i = (t / WALK_STEP_SEC).floor() as i32 as usize;
        while self.walk_ra.len() < i + 2 {
            let s = sigma * WALK_STEP_SEC.sqrt();
            let last_ra = self.walk_ra[self.walk_ra.len() - 1];
            let g = self.walk_rng.next_gaussian();
            self.walk_ra.push(last_ra + s * g);
            let last_dec = self.walk_dec[self.walk_dec.len() - 1];
            let g = self.walk_rng.next_gaussian();
            self.walk_dec.push(last_dec + s * g);
        }
        let f = t / WALK_STEP_SEC - i as f64;
        SkyOffset::new(
            self.walk_ra[i] + (self.walk_ra[i + 1] - self.walk_ra[i]) * f,
            self.walk_dec[i] + (self.walk_dec[i + 1] - self.walk_dec[i]) * f,
        )
    }

    fn wind_at(&mut self, config: &MountSimConfig, t: f64) -> SkyOffset {
        let Some(w) = config.wind else {
            return SkyOffset::ZERO;
        };
        if w.gusts_per_minute <= 0.0 || w.duration_sec <= 0.0 {
            return SkyOffset::ZERO;
        }
        while self.gusts_generated_until <= t {
            self.gusts_generated_until += self.gust_rng.next_exponential(60.0 / w.gusts_per_minute);
            let amp = w.amplitude_arcsec * self.gust_rng.uniform(0.5, 1.0);
            let ang = self.gust_rng.uniform(0.0, 2.0 * std::f64::consts::PI);
            self.gusts.push(Gust {
                start: self.gusts_generated_until,
                duration: w.duration_sec,
                ra: amp * ang.cos(),
                dec: amp * ang.sin(),
            });
            self.max_gust_duration = self.max_gust_duration.max(w.duration_sec);
        }

        let (mut ra, mut dec) = (0.0, 0.0);
        for g in self.gusts.iter().rev() {
            if g.start + self.max_gust_duration < t {
                break;
            }
            if t <= g.start || t >= g.start + g.duration {
                continue;
            }
            let s = (std::f64::consts::PI * (t - g.start) / g.duration).sin();
            ra += g.ra * s;
            dec += g.dec * s;
        }
        SkyOffset::new(ra, dec)
    }

    fn register_pulse(
        &mut self,
        config: &MountSimConfig,
        direction: GuideDirection,
        duration_ms: i32,
        now: f64,
    ) -> Option<Axis> {
        if self.not_responding
            || now < self.not_responding_until
            || self.is_parked
            || now < self.slew_end
        {
            return None;
        }

        let dur = f64::from(duration_ms) / 1000.0;
        if direction.axis() == GuideAxis::Ra {
            let stiction = dur.min(config.ra_stiction_ms / 1000.0);
            let mut v = self.guide_rate_ra
                * SIDEREAL_ARCSEC_PER_SEC
                * (self.declination_deg * std::f64::consts::PI / 180.0).cos();
            v *= if direction == GuideDirection::West {
                config.ra_west_efficiency
            } else {
                config.ra_east_efficiency
            };
            if direction == GuideDirection::West {
                v = -v;
            }
            self.ra_pulses.add(now + stiction, now + dur, v);
            return Some(Axis::Ra);
        }

        // Dec: stiction delays the start, then backlash acts on the motor; motor "North" = +.
        let dec_stiction = dur.min(config.dec_stiction_ms / 1000.0);
        let speed = self.guide_rate_dec
            * SIDEREAL_ARCSEC_PER_SEC
            * if direction == GuideDirection::North {
                config.dec_north_efficiency
            } else {
                config.dec_south_efficiency
            };
        let motor_sign = if direction == GuideDirection::North {
            1.0
        } else {
            -1.0
        };
        let motion = speed * (dur - dec_stiction);
        let mut take_up = 0.0;
        let band = config.dec_backlash_arcsec;
        if band > 0.0 {
            if motor_sign > 0.0 {
                take_up = motion.min(band - self.backlash_play);
                self.backlash_play += take_up;
            } else {
                take_up = motion.min(self.backlash_play);
                self.backlash_play -= take_up;
            }
        }

        let mut sky_sign = motor_sign;
        if self.pier_side == PierSide::West && config.dec_guide_reversed_on_west_pier {
            sky_sign = -sky_sign;
        }
        if self.invert_dec_pulses || now < self.invert_dec_until {
            sky_sign = -sky_sign;
        }
        let start = now + dec_stiction + if speed > 0.0 { take_up / speed } else { dur };
        self.dec_pulses.add(start, now + dur, sky_sign * speed);
        Some(Axis::Dec)
    }

    fn truncate(&mut self, axis: Axis, t: f64) {
        match axis {
            Axis::Ra => self.ra_pulses.truncate_at(t),
            Axis::Dec => self.dec_pulses.truncate_at(t),
        }
    }
}

// slow change of a periodic error term (PeriodicErrorTerm remarks): values evenly within ± size at knots lengthSec
// apart, joined by a smoothstep; 0 when off
fn wander(
    config: &MountSimConfig,
    size: f64,
    length_sec: f64,
    term: usize,
    kind: u64,
    tau: f64,
) -> f64 {
    if size == 0.0 || length_sec.is_nan() || length_sec <= 0.0 {
        return 0.0;
    }
    let x = tau / length_sec;
    let k = x.floor();
    let f = x - k;
    let stream = 0x9E00 + 2 * term as u64 + kind;
    let a = knot_value(config, stream, k as i64);
    let b = knot_value(config, stream, k as i64 + 1);
    size * (a + (b - a) * f * f * (3.0 - 2.0 * f))
}

fn knot_value(config: &MountSimConfig, stream: u64, knot: i64) -> f64 {
    2.0 * ((hash::combine3(
        i64::from(config.seed).cast_unsigned(),
        stream,
        knot.cast_unsigned(),
    ) >> 11) as f64
        * (1.0 / (1u64 << 53) as f64))
        - 1.0
}

impl MountState for SimulatedMount {
    fn snapshot(&self) -> MountSnapshot {
        let mut g = self.lock();
        let now = self.clock.now_seconds();

        // reported coordinates follow slews (commanded moves) but not tracking errors, like real encoders
        let moved = g.breakdown(&self.config, now).moves;
        let dec = g.declination_deg + moved.dec / 3600.0;
        let mut ra = g.true_right_ascension_hours(&self.config, now) + g.sync_offset_hours;
        ra = ((ra % 24.0) + 24.0) % 24.0;
        MountSnapshot {
            is_connected: self.is_connected(),
            declination_deg: Some(dec),
            right_ascension_hours: Some(ra),
            sidereal_time_hours: Some(
                ((sidereal_time_hours(&self.config, now) % 24.0) + 24.0) % 24.0,
            ),
            pier_side: g.reported_pier_side_override.unwrap_or(g.pier_side),
            is_slewing: now < g.slew_end,
            is_parked: g.is_parked,
            is_homing: false,
            is_tracking: g.is_tracking && !g.is_parked,
            guide_rate_ra: Some(g.guide_rate_ra),
            guide_rate_dec: Some(g.guide_rate_dec),
            rotator_angle_deg: g.rotator_angle_deg,
            rotator_moving: g.rotator_moving,
            rotator_turning: g.rotator_turning,
        }
    }
}

impl PulseOutput for SimulatedMount {
    fn name(&self) -> String {
        self.config.name.clone()
    }

    fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::SeqCst)
    }

    fn supports_simultaneous_pulses(&self) -> bool {
        self.config.supports_simultaneous_pulses
    }

    /// Issues a guide pulse; completes after the pulse duration on the clock.
    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(async move {
            if ct.is_cancelled() {
                return Err(PulseError::Cancelled);
            }
            if !self.is_connected() {
                return Err(PulseError::Failed(
                    "simulated mount is not connected".to_owned(),
                ));
            }
            if duration_ms <= 0 {
                return Ok(());
            }

            let axis = {
                let mut g = self.lock();
                g.pulse_count += 1;
                g.register_pulse(&self.config, dir, duration_ms, self.clock.now_seconds())
            };

            let delay = Duration::from_millis(u64::from(duration_ms.unsigned_abs()));
            if self.clock.delay(delay, ct).await.is_err() {
                if let Some(axis) = axis {
                    let mut g = self.lock();
                    g.truncate(axis, self.clock.now_seconds());
                }
                return Err(PulseError::Cancelled);
            }
            Ok(())
        })
    }
}
