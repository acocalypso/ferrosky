// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/DecPlayLoop.cs

//! A Dec-only closed loop around [`AxisCorrector`] with a mount whose gear has a soft play: the
//! motor drives the output through several elastic stages of different play (a physical take-up
//! independent of the play model's code), the sky drifts and wanders, and the measurement adds
//! seeing. Defaults follow the `OnStepX` guide log of 2026-10-12: Dec rate 3.09 px/s, 1.3 s
//! frames, seeing σ ≈ 0.17 px, almost no drift, and a play the 900 ms compensation never crossed
//! (most of it 1–3 s of motor time).

use std::f64::consts::PI;
use std::fmt;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::axis_corrector::{AxisCorrector, GuideCorrection};
use ferrosky_guide_engine::algorithms::backlash_compensation::BacklashCompensation;
use ferrosky_guide_engine::algorithms::factory;
use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashCompensation as IBacklashCompensation;
use ferrosky_guide_engine::algorithms::move_options::MoveOptions;
use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelBacklash;
use ferrosky_guide_engine::algorithms::pulse_limiter::SharedPulseLimiter;
use ferrosky_guide_engine::calibration::calibration_data::DecTakeUpPoint;
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::core::directions::{GuideAxis, GuideDirection};
use ferrosky_guide_engine::simulation::DotnetRandom;

/// The backlash compensation a corrector gets (C# `IBacklashCompensation?`; `Off` = null).
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "test helper, moved once into a corrector"
)]
pub enum Backlash {
    /// No compensation: a disabled fixed one sharing the limiter.
    Off,
    /// PHD2's fixed compensation.
    Fixed(BacklashCompensation),
    /// The play model (gets the corrector's limiter).
    Play(PlayModelBacklash),
}

/// A callback after every step (C# `Action<AxisCorrector, GuideCorrection>`).
pub type OnStep<'a> = &'a mut dyn FnMut(&AxisCorrector, &GuideCorrection);

/// The loop's mount, sky and camera.
#[derive(Debug, Clone)]
pub struct DecPlayLoop {
    pub y_rate_px_per_ms: f64,
    pub frame_sec: f64,
    pub seeing_sigma_px: f64,
    /// Dec drift of the sky (px/s); positive grows the offset positive (corrected by South).
    pub drift_px_per_sec: f64,
    /// Random walk of the sky per frame (px).
    pub wander_px_per_frame: f64,
    /// A slow wander of the star (px σ) that follows an AR(1) process with `slow_wander_phi`.
    pub slow_wander_px: f64,
    pub slow_wander_phi: f64,
    /// Play of the gear stages (motor ms) and their share of the output.
    pub stages: Vec<(f64, f64)>,
    /// Each stage's play varies by this factor, redrawn every `play_change_frames` frames.
    pub play_variation: f64,
    pub play_change_frames: i32,
    pub seed: i32,
    /// A dither every this many frames (0 = none).
    pub dither_every_frames: i32,
    pub dither_px: f64,
    /// A dither is moved back as Guider does by default (fast recenter).
    pub fast_recenter: bool,
    /// A dither has settled once the true offset stayed below this (px) for `settle_frames`.
    pub settle_px: f64,
    pub settle_frames: i32,
    /// The measured offset snaps to multiples of this (px); 0 = it does not.
    pub measurement_quantum_px: f64,
    /// Dec reversals of at least this many ms are not carried out; `None` = all are.
    pub drop_reversals_from_ms: Option<i32>,
    /// The mount reports a reversal it did not carry out.
    pub report_dropped: bool,
    /// The Dec rate the corrector sizes its pulses with, as a share of the mount's.
    pub corrector_rate_factor: f64,
}

impl Default for DecPlayLoop {
    fn default() -> Self {
        Self {
            y_rate_px_per_ms: 0.00309,
            frame_sec: 1.3,
            seeing_sigma_px: 0.17,
            drift_px_per_sec: 0.0002,
            wander_px_per_frame: 0.01,
            slow_wander_px: 0.0,
            slow_wander_phi: 0.84,
            stages: vec![
                (150.0, 0.1),
                (900.0, 0.2),
                (1500.0, 0.3),
                (2200.0, 0.25),
                (3000.0, 0.15),
            ],
            play_variation: 0.0,
            play_change_frames: 300,
            seed: 1,
            dither_every_frames: 0,
            dither_px: 3.0,
            fast_recenter: false,
            settle_px: 0.3,
            settle_frames: 3,
            measurement_quantum_px: 0.0,
            drop_reversals_from_ms: None,
            report_dropped: false,
            corrector_rate_factor: 1.0,
        }
    }
}

/// What the sky saw during a run (C# `DecPlayLoop.Result`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub true_rms_px: f64,
    pub measured_rms_px: f64,
    pub reversals: i32,
    pub dec_pulse_sec: f64,
    pub frames: i32,
    pub held: i32,
    pub hours: f64,
    /// Mean frames from a dither until it settled (NaN without dithers).
    pub settle_frames_mean: f64,
    /// RMS of the true offset outside the settling after dithers (px).
    pub guiding_rms_px: f64,
    /// RMS of the measured offset outside the settling (px).
    pub measured_guiding_rms_px: f64,
    /// Dec pulses the mount did not carry out.
    pub dropped: i32,
    /// Dec pulses of the corrector's max duration.
    pub limit_pulses: i32,
}

impl RunResult {
    pub fn reversals_per_hour(&self) -> f64 {
        f64::from(self.reversals) / self.hours
    }

    pub fn pulse_sec_per_hour(&self) -> f64 {
        self.dec_pulse_sec / self.hours
    }
}

impl fmt::Display for RunResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "true RMS {:.3} px, guiding {:.3} px, settle {:.1} frames, measured {:.3} px, {:.0} reversals/h, {:.0} s pulses/h, held {}",
            self.true_rms_px,
            self.guiding_rms_px,
            self.settle_frames_mean,
            self.measured_rms_px,
            self.reversals_per_hour(),
            self.pulse_sec_per_hour(),
            self.held
        )
    }
}

/// `DateTimeOffset.AddSeconds(double)` (.NET 7+: whole seconds plus the truncated fraction in
/// ticks).
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# (long) conversions of AddUnits"
)]
pub fn add_seconds(t: Time, value: f64) -> Time {
    let integral = value.trunc();
    let fractional = value - integral;
    let ticks = (integral as i64) * 10_000_000 + (fractional * 10_000_000.0) as i64;
    Time::from_nanosecond(t.as_nanosecond() + i128::from(ticks) * 100).unwrap()
}

/// The loop's Gaussian (Box–Muller of two .NET `Random` doubles).
pub fn gauss(rng: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
}

/// The play model inside a corrector, if it has one (C# `corrector.Backlash is PlayModelBacklash`).
pub fn play_of(corrector: &AxisCorrector) -> Option<&PlayModelBacklash> {
    corrector
        .backlash()
        .as_any()
        .downcast_ref::<PlayModelBacklash>()
}

impl DecPlayLoop {
    /// Runs `frames` guide frames with the corrector and returns what the sky saw.
    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        reason = "1:1 port of DecPlayLoop.Run"
    )]
    pub fn run(
        &self,
        corrector: &mut AxisCorrector,
        frames: i32,
        mut on_step: Option<OnStep<'_>>,
    ) -> RunResult {
        let mut rng = DotnetRandom::new(self.seed);
        let n = self.stages.len();
        let mut play: Vec<f64> = self.stages.iter().map(|s| s.0).collect();
        let mut gap = vec![0.0_f64; n]; // motor position relative to the stage's centre, ±play/2
        let mut sky = 0.0; // where the sky put the star (px)
        let mut mount = 0.0; // what the gear moved it back (px)
        let t0: Time = "2026-10-12T21:31:00Z".parse().unwrap();
        let (mut sum_true, mut sum_measured) = (0.0, 0.0);
        let (mut reversals, mut held, mut dropped, mut limit_pulses) = (0, 0, 0, 0);
        let mut pulse_ms = 0.0;
        let mut last: Option<GuideDirection> = None;
        let mut lock_offset = 0.0;
        let mut recenter_px = 0.0;
        let mut slow = 0.0;
        let (mut since_dither, mut calm, mut settled_count) = (-1, 0, 0);
        let (mut settle_sum, mut guiding_sum, mut measured_guiding_sum) = (0.0, 0.0, 0.0);
        let mut guiding_frames = 0;
        let rate = self.y_rate_px_per_ms * self.corrector_rate_factor;

        for f in 0..frames {
            if self.play_variation > 0.0 && f % self.play_change_frames == 0 {
                for i in 0..n {
                    play[i] = self.stages[i].0
                        * (1.0 + self.play_variation * (2.0 * rng.next_double() - 1.0));
                    gap[i] = gap[i].clamp(-play[i] / 2.0, play[i] / 2.0);
                }
            }

            sky +=
                self.drift_px_per_sec * self.frame_sec + self.wander_px_per_frame * gauss(&mut rng);
            let slow_before = slow;
            slow = self.slow_wander_phi * slow
                + self.slow_wander_px
                    * (1.0 - self.slow_wander_phi * self.slow_wander_phi).sqrt()
                    * gauss(&mut rng);
            sky += slow - slow_before;
            let now = add_seconds(t0, f64::from(f) * self.frame_sec);
            if self.dither_every_frames > 0 && f > 0 && f % self.dither_every_frames == 0 {
                let before = lock_offset;
                lock_offset = self.dither_px * (2.0 * rng.next_double() - 1.0);
                since_dither = 0;
                calm = 0;
                if self.fast_recenter {
                    // Guider.DitherCore: the lock moved by the mount delta, the offset it
                    // creates is its negative
                    corrector.guiding_dithered(0.0, lock_offset - before, now);
                    recenter_px = before - lock_offset;
                }
            }

            let truth = sky - mount - lock_offset;
            let guiding_frame = since_dither < 0;
            if since_dither >= 0 {
                calm = if truth.abs() < self.settle_px {
                    calm + 1
                } else {
                    0
                };
                if calm >= self.settle_frames {
                    settle_sum += f64::from(since_dither - self.settle_frames + 1);
                    settled_count += 1;
                    since_dither = -1;
                } else {
                    since_dither += 1;
                }
            } else {
                guiding_sum += truth * truth;
                guiding_frames += 1;
            }

            let mut measured = truth + self.seeing_sigma_px * gauss(&mut rng);
            if self.measurement_quantum_px > 0.0 {
                // the grid is fixed to the sensor; the lock position sits somewhere on it
                const GRID_PHASE: f64 = 0.07;
                measured = self.measurement_quantum_px
                    * ((measured + GRID_PHASE) / self.measurement_quantum_px).round_ties_even()
                    - GRID_PHASE;
            }

            sum_true += truth * truth;
            sum_measured += measured * measured;
            if guiding_frame {
                measured_guiding_sum += measured * measured;
            }

            let recenter_move = recenter_px != 0.0;
            let corr = if recenter_move {
                // Guider with FastRecenter: one open-loop recovery move of the dither, past the
                // algorithms and the gate, the Dec pulse clamped to the max pulse
                let c = corrector
                    .move_offset(0.0, recenter_px, 1.0, rate, MoveOptions::RECOVERY_MOVE, now)
                    .unwrap();
                corrector.direct_move_applied(0.0, recenter_px);
                recenter_px = 0.0;
                c
            } else {
                corrector.guide_step(0.0, measured, 1.0, rate, now)
            };

            if let Some(step) = on_step.as_mut() {
                step(corrector, &corr);
            }
            if corr.dec_held_by_backlash {
                held += 1;
            }

            let mut reported = false;
            let max_dec = corrector.limiter.lock().max_dec_duration_ms();
            for computed in corr
                .pulses
                .iter()
                .filter(|p| p.direction.axis() == GuideAxis::Dec)
            {
                let mut p = *computed;
                if recenter_move {
                    p.duration_ms = p.duration_ms.min(max_dec);
                }
                pulse_ms += f64::from(p.duration_ms);
                if p.duration_ms >= max_dec {
                    limit_pulses += 1;
                }

                let reversal = last.is_some_and(|l| l != p.direction);
                if reversal {
                    reversals += 1;
                }

                last = Some(p.direction);
                if reversal
                    && self
                        .drop_reversals_from_ms
                        .is_some_and(|d| p.duration_ms >= d)
                {
                    dropped += 1;
                    reported |= self.report_dropped;
                    continue;
                }

                let motor = f64::from(if p.direction == GuideDirection::South {
                    1
                } else {
                    -1
                }) * f64::from(p.duration_ms);
                let mut moved = 0.0;
                for i in 0..n {
                    let before = gap[i];
                    gap[i] = (gap[i] + motor).clamp(-play[i] / 2.0, play[i] / 2.0);
                    moved += self.stages[i].1 * (motor - (gap[i] - before));
                }

                mount += moved * self.y_rate_px_per_ms;
            }

            if reported {
                // Guider.PlayModelPulsesNotSent
                if play_of(corrector).is_some() {
                    corrector.backlash_mut().reset_state();
                }
            } else {
                corrector.corrections_applied(0.0, corr.dec_correction_px);
            }
        }

        let hours = f64::from(frames) * self.frame_sec / 3600.0;
        let frames_f = f64::from(frames);
        RunResult {
            true_rms_px: (sum_true / frames_f).sqrt(),
            measured_rms_px: (sum_measured / frames_f).sqrt(),
            reversals,
            dec_pulse_sec: pulse_ms / 1000.0,
            frames,
            held,
            hours,
            settle_frames_mean: if settled_count > 0 {
                settle_sum / f64::from(settled_count)
            } else {
                f64::NAN
            },
            guiding_rms_px: if guiding_frames > 0 {
                (guiding_sum / f64::from(guiding_frames)).sqrt()
            } else {
                f64::NAN
            },
            measured_guiding_rms_px: if guiding_frames > 0 {
                (measured_guiding_sum / f64::from(guiding_frames)).sqrt()
            } else {
                f64::NAN
            },
            dropped,
            limit_pulses,
        }
    }

    /// The take-up after a reversal from a fully engaged gear, as a calibration's Dec return
    /// would measure it.
    pub fn calibration_take_up(&self, step_ms: i32, steps: i32) -> Vec<DecTakeUpPoint> {
        let mut points = Vec::new();
        for k in 1..=steps {
            let u = f64::from(k * step_ms);
            let mut moved = 0.0;
            for s in &self.stages {
                moved += s.1 * (u - s.0).max(0.0);
            }
            points.push(DecTakeUpPoint {
                pulse_ms: u,
                moved_px: moved * self.y_rate_px_per_ms,
            });
        }

        points
    }

    /// `DecPlayLoop.Corrector`: Hysteresis on RA, `kind` on Dec, a limiter with a 2500 ms Dec
    /// max duration (shared with a play model), and the backlash compensation.
    pub fn corrector(backlash: Backlash, kind: GuideAlgorithmKind, min_move: f64) -> AxisCorrector {
        let limiter = SharedPulseLimiter::new();
        limiter.lock().set_max_dec_duration(2500);
        let backlash: Box<dyn IBacklashCompensation> = match backlash {
            Backlash::Off => Box::new(BacklashCompensation::disabled(Some(limiter.clone()))),
            Backlash::Fixed(b) => Box::new(b),
            Backlash::Play(mut p) => {
                p.set_limiter(Some(limiter.clone()));
                Box::new(p)
            }
        };

        let ra =
            factory::create_with_min_move(GuideAlgorithmKind::Hysteresis, GuideAxis::Ra, min_move)
                .unwrap();
        let dec = factory::create_with_min_move(kind, GuideAxis::Dec, min_move).unwrap();
        AxisCorrector::new(ra, dec, Some(limiter), Some(backlash))
    }

    /// `DecPlayLoop.Corrector(backlash, kind)` with the default min-move 0.05.
    pub fn corrector_with(backlash: Backlash, kind: GuideAlgorithmKind) -> AxisCorrector {
        Self::corrector(backlash, kind, 0.05)
    }
}
