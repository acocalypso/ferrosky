// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/KinematicMount.cs

//! Simple kinematic star/mount model without images (port of `KinematicMount.cs`): the star
//! moves by pulse x rate along per-axis camera vectors. East pulses move the star along
//! `east_angle_deg`, North pulses along `north_angle_deg`. Also the `CalibrationRunner` and
//! `FixedClock` helpers of the same file.

use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_guide_engine::calibration::CalibrationData;
use ferrosky_guide_engine::calibration::calibration_process::{
    CalibrationContext, CalibrationProcess, CalibrationSettings, CalibrationUpdate,
};
use ferrosky_guide_engine::calibration::mount_transform::{degrees, norm_angle};
use ferrosky_guide_engine::core::clock::{Cancelled, Clock, Time};
use ferrosky_guide_engine::core::directions::{GuideDirection, PierSide};
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::hardware::MountSnapshot;
use ferrosky_guide_engine::core::optics::GuideOptics;
use ferrosky_guide_engine::core::pulse_command::PulseCommand;
use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;
use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// Kinematic star/mount model.
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# helper")]
pub struct KinematicMount {
    pub rng: DotnetRandom,
    pub last_dec_direction: GuideDirection,
    pub dec_backlash_remaining: f64,
    pub ra_hours: f64,
    pub dec_coord_deg: f64,
    pub coords_initialised: bool,

    pub east_angle_deg: f64,
    pub north_angle_deg: f64,
    /// RA guide rate, x sidereal.
    pub guide_rate_ra: f64,
    pub guide_rate_dec: f64,
    pub report_guide_rates: bool,
    pub report_coordinates: bool,
    pub pixel_scale: f64,
    pub declination_deg: f64,
    /// Dec backlash, ms of pulse absorbed after a direction reversal.
    pub dec_backlash_ms: f64,
    pub noise_px: f64,
    pub west_efficiency: f64,
    pub east_efficiency: f64,
    pub dec_efficiency: f64,
    /// West pulse increases RA coordinate (reversed RA).
    pub odd_ra_parity: bool,
    /// North pulse decreases Dec coordinate.
    pub odd_dec_parity: bool,
    pub pier_side: PierSide,
    pub rotator_angle_deg: Option<f64>,
    pub position: GuidePoint,
    pub pulses: Vec<PulseCommand>,
}

impl Default for KinematicMount {
    fn default() -> Self {
        Self {
            rng: DotnetRandom::new(1),
            last_dec_direction: GuideDirection::South,
            dec_backlash_remaining: 0.0,
            ra_hours: 5.0,
            dec_coord_deg: 0.0,
            coords_initialised: false,
            east_angle_deg: 30.0,
            north_angle_deg: 120.0,
            guide_rate_ra: 0.5,
            guide_rate_dec: 0.5,
            report_guide_rates: true,
            report_coordinates: true,
            pixel_scale: 2.0,
            declination_deg: 0.0,
            dec_backlash_ms: 0.0,
            noise_px: 0.0,
            west_efficiency: 1.0,
            east_efficiency: 1.0,
            dec_efficiency: 1.0,
            odd_ra_parity: false,
            odd_dec_parity: false,
            pier_side: PierSide::East,
            rotator_angle_deg: None,
            position: GuidePoint::new(500.0, 400.0),
            pulses: Vec::new(),
        }
    }
}

impl KinematicMount {
    /// Sets the noise seed (C# `Seed` setter).
    pub fn set_seed(&mut self, seed: i32) {
        self.rng = DotnetRandom::new(seed);
    }

    pub fn ra_rate_px_per_ms(&self) -> f64 {
        self.guide_rate_ra * 15.0 * (self.declination_deg * PI / 180.0).cos()
            / self.pixel_scale
            / 1000.0
    }

    pub fn dec_rate_px_per_ms(&self) -> f64 {
        self.guide_rate_dec * 15.0 / self.pixel_scale / 1000.0
    }

    pub fn east_angle(&self) -> f64 {
        self.east_angle_deg * PI / 180.0
    }

    pub fn north_angle(&self) -> f64 {
        self.north_angle_deg * PI / 180.0
    }

    pub fn apply(&mut self, p: PulseCommand) {
        self.ensure_coords();
        self.pulses.push(p);
        let ms = f64::from(p.duration_ms);
        match p.direction {
            GuideDirection::East => {
                self.mv(
                    self.east_angle(),
                    ms * self.ra_rate_px_per_ms() * self.east_efficiency,
                );
                self.ra_hours +=
                    (if self.odd_ra_parity { -1.0 } else { 1.0 }) * self.guide_rate_ra * ms
                        / 1000.0
                        / 3600.0
                        * self.east_efficiency;
            }
            GuideDirection::West => {
                self.mv(
                    self.east_angle(),
                    -ms * self.ra_rate_px_per_ms() * self.west_efficiency,
                );
                self.ra_hours -=
                    (if self.odd_ra_parity { -1.0 } else { 1.0 }) * self.guide_rate_ra * ms
                        / 1000.0
                        / 3600.0
                        * self.west_efficiency;
            }
            _ => {
                if p.direction != self.last_dec_direction {
                    self.dec_backlash_remaining = self.dec_backlash_ms;
                    self.last_dec_direction = p.direction;
                }

                let effective =
                    f64::max(0.0, ms - self.dec_backlash_remaining) * self.dec_efficiency;
                self.dec_backlash_remaining = f64::max(0.0, self.dec_backlash_remaining - ms);
                let sign = if p.direction == GuideDirection::North {
                    1.0
                } else {
                    -1.0
                };
                self.mv(
                    self.north_angle(),
                    sign * effective * self.dec_rate_px_per_ms(),
                );
                self.dec_coord_deg += sign
                    * (if self.odd_dec_parity { -1.0 } else { 1.0 })
                    * self.guide_rate_dec
                    * 15.0
                    * effective
                    / 1000.0
                    / 3600.0;
            }
        }
    }

    pub fn observe(&mut self) -> GuidePoint {
        if self.noise_px > 0.0 {
            let gx = self.gauss() * self.noise_px;
            let gy = self.gauss() * self.noise_px;
            GuidePoint::new(self.position.x + gx, self.position.y + gy)
        } else {
            self.position
        }
    }

    pub fn snapshot(&mut self) -> MountSnapshot {
        self.ensure_coords();
        MountSnapshot {
            is_connected: true,
            declination_deg: self.report_coordinates.then_some(self.dec_coord_deg),
            right_ascension_hours: self.report_coordinates.then_some(self.ra_hours),
            pier_side: self.pier_side,
            guide_rate_ra: self.report_guide_rates.then_some(self.guide_rate_ra),
            guide_rate_dec: self.report_guide_rates.then_some(self.guide_rate_dec),
            rotator_angle_deg: self.rotator_angle_deg,
            ..MountSnapshot::default()
        }
    }

    pub fn gauss(&mut self) -> f64 {
        let u1 = 1.0 - self.rng.next_double();
        let u2 = self.rng.next_double();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }

    fn ensure_coords(&mut self) {
        if !self.coords_initialised {
            self.dec_coord_deg = self.declination_deg;
            self.coords_initialised = true;
        }
    }

    fn mv(&mut self, angle: f64, dist: f64) {
        self.position = GuidePoint::new(
            self.position.x + dist * angle.cos(),
            self.position.y + dist * angle.sin(),
        );
    }
}

/// Clock with a fixed UTC time.
pub struct FixedClock;

impl FixedClock {
    /// The fixed time (2026-09-23T22:00:00Z).
    pub fn utc_now() -> Time {
        "2026-09-23T22:00:00Z".parse().expect("valid timestamp")
    }
}

impl Clock for FixedClock {
    fn utc_now(&self) -> Time {
        Self::utc_now()
    }

    fn elapsed_ms(&self) -> i64 {
        0
    }

    fn delay<'a>(
        &'a self,
        _d: Duration,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), Cancelled>> {
        Box::pin(async { Ok(()) })
    }
}

/// Options of [`run_with`].
pub struct RunOptions<'a> {
    pub settings: CalibrationSettings,
    pub context: Option<CalibrationContext>,
    pub lost_frame: Option<&'a dyn Fn(i32) -> bool>,
    pub max_frames: i32,
}

impl Default for RunOptions<'_> {
    fn default() -> Self {
        Self {
            settings: CalibrationSettings::default(),
            context: None,
            lost_frame: None,
            max_frames: 2000,
        }
    }
}

/// `CalibrationRunner.Context`.
pub fn context(
    m: &KinematicMount,
    previous: Option<CalibrationData>,
    binning: i32,
) -> CalibrationContext {
    // choose optics that yield the model's pixel scale: scale = 206.265 * px * bin / fl
    let pixel = 3.8;
    let fl = 206.265 * pixel * f64::from(binning) / m.pixel_scale;
    CalibrationContext {
        optics: GuideOptics {
            focal_length_mm: fl,
            pixel_size_um: pixel,
            binning,
        },
        previous_calibration: previous,
        clock: Arc::new(FixedClock),
    }
}

/// `CalibrationRunner.Run` with the defaults.
pub fn run(m: &mut KinematicMount) -> (CalibrationProcess, Vec<CalibrationUpdate>) {
    run_with(m, RunOptions::default())
}

/// `CalibrationRunner.Run`: drives a `CalibrationProcess` against a `KinematicMount`.
pub fn run_with(
    m: &mut KinematicMount,
    options: RunOptions<'_>,
) -> (CalibrationProcess, Vec<CalibrationUpdate>) {
    let ctx = options.context.unwrap_or_else(|| context(m, None, 1));
    let mut p = CalibrationProcess::new(options.settings, ctx);
    let first = m.observe();
    let snap = m.snapshot();
    let mut updates = vec![p.begin(first, &snap).expect("begin")];
    if updates[0].is_failed() {
        return (p, updates);
    }

    for frame in 0..options.max_frames {
        let pos = if options.lost_frame.is_some_and(|f| f(frame)) {
            GuidePoint::INVALID
        } else {
            m.observe()
        };
        let snap = m.snapshot();
        let u = p.update(pos, &snap).expect("update");
        for pulse in u.pulses.clone() {
            m.apply(pulse);
        }

        let done = u.is_failed() || u.result.is_some();
        updates.push(u);
        if done {
            return (p, updates);
        }
    }

    panic!("calibration did not terminate");
}

/// `CalibrationRunner.AngleDiffDeg`.
pub fn angle_diff_deg(a: f64, b: f64) -> f64 {
    degrees(norm_angle(a - b)).abs()
}
