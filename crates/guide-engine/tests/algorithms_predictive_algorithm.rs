// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PredictiveAlgorithmTests.cs

//! The Predictive algorithm on one synthetic mount axis whose true error is known: it moves by
//! drift, random wander and periodic error, the measurement adds seeing, and the correction the
//! algorithm asks for is applied (optionally with a calibration error). Compared with PHD2's
//! Hysteresis on the same noise.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::items_after_statements,
    clippy::too_many_lines,
    reason = "faithful port of the C# tests: exact comparisons and int/double conversions"
)]

use std::f64::consts::PI;
use std::rc::Rc;

use ferrosky_guide_engine::algorithms::factory;
use ferrosky_guide_engine::algorithms::hysteresis::HysteresisAlgorithm;
use ferrosky_guide_engine::algorithms::predictive::{
    PredictiveAlgorithm, PredictiveNote, PredictiveNoteKind, PredictivePhase, PredictiveState,
    as_predictive, as_predictive_mut,
};
use ferrosky_guide_engine::algorithms::{GuideAlgorithm, GuideAlgorithmBase, GuideAlgorithmKind};
use ferrosky_guide_engine::core::clock::Time;
use ferrosky_guide_engine::core::directions::GuideAxis;
use ferrosky_guide_engine::simulation::DotnetRandom;

const MIN_MOVE_PX: f64 = 0.15;

fn near(actual: f64, target: f64, tolerance: f64, because: &str) {
    assert!(
        (actual - target).abs() <= tolerance,
        "{actual} differs from {target} by more than {tolerance}: {because}"
    );
}

/// `DateTimeOffset.UnixEpoch + TimeSpan.FromSeconds(seconds)` (whole ticks).
fn at(seconds: f64) -> Time {
    add(Time::UNIX_EPOCH, seconds)
}

fn add(t: Time, seconds: f64) -> Time {
    let ticks = (seconds * 10_000_000.0) as i64;
    Time::from_nanosecond(t.as_nanosecond() + i128::from(ticks) * 100).unwrap()
}

fn predictive() -> PredictiveAlgorithm {
    let mut a = PredictiveAlgorithm::new(false);
    a.set_min_move(MIN_MOVE_PX);
    a
}

fn hysteresis() -> HysteresisAlgorithm {
    let mut h = HysteresisAlgorithm::new();
    h.set_min_move(MIN_MOVE_PX);
    h
}

fn p(a: &mut dyn GuideAlgorithm) -> &mut PredictiveAlgorithm {
    as_predictive_mut(a).unwrap()
}

/// One mount axis, frames every `interval_sec`; [`Plant::run`] returns the true RMS.
#[derive(Clone)]
struct Plant {
    seeing_px: f64,
    wander_px: f64,
    drift_px_per_sec: f64,
    periodic_px: f64,
    period_sec: f64,
    /// Applied correction = requested × this (a wrong calibration rate).
    calibration_error: f64,
    interval_sec: f64,
    seed: i32,
    /// Seeing from `change_frame` on (`None` = unchanged).
    seeing_px_after: Option<f64>,
    change_frame: i32,
    /// Frame at which the error jumps by `dither_px` and the algorithm hears of a dither (−1 =
    /// none).
    dither_frame: i32,
    dither_px: f64,
    /// Centroid σ of frame k (px), reported to a Predictive algorithm (`None` = none reported).
    centroid_sigma_px: Option<Rc<dyn Fn(i32) -> f64>>,
    /// Adds the centroid noise to the measurement (false: only report it).
    centroid_noise: bool,
    last_mean: f64,
    /// True error at each frame's measurement in the last run.
    last_errors: Vec<f64>,
    time: Time,
}

impl Default for Plant {
    fn default() -> Self {
        Self {
            seeing_px: 0.0,
            wander_px: 0.0,
            drift_px_per_sec: 0.0,
            periodic_px: 0.0,
            period_sec: 480.0,
            calibration_error: 1.0,
            interval_sec: 2.0,
            seed: 7,
            seeing_px_after: None,
            change_frame: i32::MAX,
            dither_frame: -1,
            dither_px: 0.0,
            centroid_sigma_px: None,
            centroid_noise: true,
            last_mean: 0.0,
            last_errors: Vec::new(),
            time: Time::UNIX_EPOCH,
        }
    }
}

impl Plant {
    fn run(&mut self, alg: &mut dyn GuideAlgorithm) -> f64 {
        self.run_with(alg, 3000, |_, _| {})
    }

    fn run_frames(&mut self, alg: &mut dyn GuideAlgorithm, frames: i32) -> f64 {
        self.run_with(alg, frames, |_, _| {})
    }

    /// True RMS of the error at the measurement times after the first 200 frames; `on_frame` is
    /// called after each frame with its index (C# `OnFrame`).
    fn run_with(
        &mut self,
        alg: &mut dyn GuideAlgorithm,
        frames: i32,
        mut on_frame: impl FnMut(i32, &mut dyn GuideAlgorithm),
    ) -> f64 {
        let mut rng = DotnetRandom::new(self.seed);
        let mut error = 0.0;
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        let mut n = 0;
        let mut errors = Vec::with_capacity(frames as usize);
        for k in 0..frames {
            let t = f64::from(k) * self.interval_sec;
            let pe = self.periodic_px * (2.0 * PI * t / self.period_sec).sin();
            let pe_prev =
                self.periodic_px * (2.0 * PI * (t - self.interval_sec) / self.period_sec).sin();
            error += self.drift_px_per_sec * self.interval_sec
                + self.wander_px * gauss(&mut rng)
                + if k > 0 { pe - pe_prev } else { 0.0 };
            errors.push(error);
            if k >= 200 {
                sum += error;
                sum_sq += error * error;
                n += 1;
            }

            if k == self.dither_frame {
                error += self.dither_px;
                alg.guiding_dithered(self.dither_px);
            }

            self.time = at(t);
            let seeing = match self.seeing_px_after {
                Some(after) if k >= self.change_frame => after,
                _ => self.seeing_px,
            };
            let mut measured = error + seeing * gauss(&mut rng);
            if let Some(centroid) = &self.centroid_sigma_px {
                let sigma = centroid(k);
                measured += if self.centroid_noise {
                    sigma * gauss(&mut rng)
                } else {
                    0.0
                };
                if let Some(predictive) = as_predictive_mut(alg) {
                    predictive.set_measurement_sigma_px(Some(sigma));
                }
            }

            let correction = alg.result_at(measured, self.time);
            alg.correction_applied(correction);
            error -= correction * self.calibration_error;
            on_frame(k, alg);
        }

        self.last_errors = errors;
        self.last_mean = sum / f64::from(n);
        (sum_sq / f64::from(n)).sqrt()
    }
}

fn gauss(rng: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
}

#[test]
fn does_not_chase_seeing() {
    let mut plant = Plant {
        seeing_px: 0.5,
        wander_px: 0.05,
        ..Plant::default()
    };
    let predictive = plant.run(&mut predictive());
    let hysteresis = plant.run(&mut hysteresis());
    println!("seeing-limited: predictive {predictive:.3} px, hysteresis {hysteresis:.3} px");
    assert!(predictive < hysteresis * 0.8);
}

#[test]
fn follows_a_wandering_mount() {
    let mut plant = Plant {
        seeing_px: 0.1,
        wander_px: 0.3,
        ..Plant::default()
    };
    let predictive = plant.run(&mut predictive());
    let hysteresis = plant.run(&mut hysteresis());
    println!("mount-limited: predictive {predictive:.3} px, hysteresis {hysteresis:.3} px");
    assert!(predictive < hysteresis * 1.05);
}

#[test]
fn cancels_drift_without_lag() {
    let mut plant = Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        drift_px_per_sec: 0.03,
        ..Plant::default()
    };
    let mut alg = predictive();
    let predictive = plant.run(&mut alg);
    let predictive_mean = plant.last_mean;
    let hysteresis = plant.run(&mut hysteresis());
    let hysteresis_mean = plant.last_mean;
    println!(
        "drift: predictive {predictive:.3} px (mean {predictive_mean:.3}), hysteresis {hysteresis:.3} px (mean {hysteresis_mean:.3})"
    );
    near(alg.drift_px_per_sec(), 0.03, 0.01, "drift");
    assert!(predictive < hysteresis);
    assert!(
        predictive_mean.abs() < hysteresis_mean.abs(),
        "the drift is predicted, not chased"
    );
    // with min move the error runs up to the min move before a correction: a sawtooth whose mean
    // is at most half of it
    assert!(predictive_mean.abs() < MIN_MOVE_PX / 2.0 + 0.01);
}

#[test]
fn tracks_periodic_error() {
    let mut plant = Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        periodic_px: 3.0,
        period_sec: 480.0,
        ..Plant::default()
    };
    let predictive = plant.run(&mut predictive());
    let hysteresis = plant.run(&mut hysteresis());
    println!("periodic error: predictive {predictive:.3} px, hysteresis {hysteresis:.3} px");
    assert!(predictive < hysteresis * 1.05);
}

#[test]
fn estimates_seeing_and_wander() {
    let mut alg = predictive();
    Plant {
        seeing_px: 0.4,
        wander_px: 0.1,
        ..Plant::default()
    }
    .run(&mut alg);
    println!(
        "estimated seeing {:.3} px, wander {:.3} px, gain {:.2}",
        alg.seeing_px(),
        alg.wander_px(),
        alg.last_gain()
    );
    near(alg.seeing_px(), 0.4, 0.4 * 0.25, "seeing");
    near(alg.wander_px(), 0.1, 0.1 * 0.6, "wander");
}

fn stays_stable_with_a_calibration_error(calibration_error: f64) {
    let mut plant = Plant {
        seeing_px: 0.3,
        wander_px: 0.1,
        ..Plant::default()
    };
    let exact = plant.run(&mut predictive());
    let mut off = Plant {
        calibration_error,
        ..plant.clone()
    };
    let wrong = off.run(&mut predictive());
    println!("calibration × {calibration_error}: {wrong:.3} px vs {exact:.3} px");
    assert!(wrong < exact * 2.0);
}

#[test]
fn stays_stable_with_a_calibration_error_0_6() {
    stays_stable_with_a_calibration_error(0.6);
}

#[test]
fn stays_stable_with_a_calibration_error_1_6() {
    stays_stable_with_a_calibration_error(1.6);
}

#[test]
fn dither_restarts_the_position_but_keeps_the_drift() {
    let mut alg = predictive();
    let mut plant = Plant {
        seeing_px: 0.2,
        wander_px: 0.05,
        drift_px_per_sec: 0.02,
        ..Plant::default()
    };
    plant.run_frames(&mut alg, 400);
    let drift = alg.drift_px_per_sec();

    alg.guiding_dithered(5.0);
    let t = plant.time;
    near(
        alg.result_at(5.0, t),
        5.0 + drift * 2.0,
        0.2,
        "the first frame after a dither is taken as it is",
    );
    alg.correction_applied(5.0 + drift * 2.0);
    alg.result_at(0.0, add(t, 2.0));
    near(
        alg.drift_px_per_sec(),
        drift,
        0.005,
        "a dither is not drift",
    );
}

#[test]
fn has_no_min_move_unless_set_explicitly() {
    // the guider's smart default is for the PHD2 filters: the factory must not apply it
    assert_eq!(
        factory::create_with_min_move(GuideAlgorithmKind::Predictive, GuideAxis::Ra, 0.25)
            .unwrap()
            .min_move(),
        -1.0
    );
    let mut alg = PredictiveAlgorithm::new(false);
    near(
        alg.result_at(0.01, Time::UNIX_EPOCH),
        0.01,
        1e-9,
        "no dead band",
    );
    assert!(alg.try_set_param("minMove", 0.2));
    assert_eq!(alg.min_move(), 0.2);
}

#[test]
fn ignores_offsets_below_min_move() {
    let mut alg = predictive();
    let t = Time::UNIX_EPOCH;
    assert_eq!(alg.result_at(0.05, t), 0.0);
    assert!(alg.result_at(1.0, add(t, 2.0)) > 0.0);
}

#[test]
fn pace_scales_the_position_and_is_bounded() {
    let mut alg = predictive();
    assert!(
        alg.settings_summary()
            .starts_with("Correction pace = 1.00, ")
    );
    assert!(alg.try_set_param("pace", 0.5));
    near(
        alg.result_at(2.0, Time::UNIX_EPOCH),
        0.5 * 2.0,
        1e-9,
        "the first frame is taken as it is",
    );
    assert!(
        !alg.try_set_param("pace", 1.5),
        "correcting more than the error overshoots"
    );
    assert_eq!(alg.pace(), PredictiveAlgorithm::DEFAULT_PACE);
    assert!(!alg.try_set_param("pace", 0.05));
    assert_eq!(alg.pace(), PredictiveAlgorithm::DEFAULT_PACE);
    let created = factory::create(GuideAlgorithmKind::Predictive, GuideAxis::Ra).unwrap();
    assert!(as_predictive(created.as_ref()).is_some());
    assert!(factory::is_supported(GuideAlgorithmKind::Predictive));
}

#[test]
fn pace_slows_the_position_but_not_the_drift() {
    // both see the same frames and the same corrections, so they hold the same estimate: the
    // paced one sends the drift until the next frame in full and half of the position
    let mut full = PredictiveAlgorithm::new(false);
    let mut paced = PredictiveAlgorithm::new(false);
    assert!(paced.try_set_param("pace", 0.5));
    let mut rng = DotnetRandom::new(3);
    let mut error = 0.0;
    let mut full_out = 0.0;
    let mut paced_out = 0.0;
    for k in 0..300 {
        let t = at(2.0 * f64::from(k));
        error += 0.02 * 2.0;
        let measured = error + 0.1 * (rng.next_double() - 0.5);
        full_out = full.result_at(measured, t);
        paced_out = paced.result_at(measured, t);
        full.correction_applied(full_out);
        paced.correction_applied(full_out);
        error -= full_out;
    }

    assert_eq!(paced.drift_px_per_sec(), full.drift_px_per_sec());
    near(full.drift_px_per_sec(), 0.02, 0.01, "drift");
    let motion = full.drift_px_per_sec() * 2.0;
    near(
        paced_out,
        0.5 * (full_out - motion) + motion,
        1e-9,
        "paced output",
    );
}

fn pace_takes_a_bump_out_over_a_few_frames_without_overshoot(pace: f64) {
    let mut alg = PredictiveAlgorithm::new(false);
    assert!(alg.try_set_param("pace", pace));
    let mut rng = DotnetRandom::new(11);
    let mut position = 0.0;
    let mut after = Vec::new();
    for k in 0..110 {
        if k == 100 {
            position += 1.0;
        }

        let measured = position + 0.01 * (rng.next_double() - 0.5);
        if k >= 100 {
            after.push(measured);
        }

        let correction = alg.result_at(measured, at(2.0 * f64::from(k)));
        alg.correction_applied(correction);
        position -= correction;
    }

    near(after[0], 1.0, 0.02, "the bump shows");
    assert!(
        after.iter().all(|&z| z > -0.05),
        "the error doesn't swing past zero"
    );
    if pace == 1.0 {
        assert!(after[1] < 0.05, "all of it at once");
    } else {
        near(after[1], 0.5, 0.05, "half of it in the first frame");
        near(after[2], 0.25, 0.05, "a quarter in the second");
        assert!(after[4] < 0.1, "most of it within a few frames");
    }
}

#[test]
fn pace_takes_a_bump_out_over_a_few_frames_without_overshoot_1_0() {
    pace_takes_a_bump_out_over_a_few_frames_without_overshoot(1.0);
}

#[test]
fn pace_takes_a_bump_out_over_a_few_frames_without_overshoot_0_5() {
    pace_takes_a_bump_out_over_a_few_frames_without_overshoot(0.5);
}

#[test]
fn reports_learning_progress_then_stays_adapted() {
    let mut alg = predictive();
    assert_eq!(alg.state().phase, PredictivePhase::Learning);
    assert_eq!(alg.state().progress, 0.0);

    let mut phases = Vec::new();
    let mut fit_notes = 0;
    fn record(
        a: &mut dyn GuideAlgorithm,
        phases: &mut Vec<PredictivePhase>,
        fit_notes: &mut usize,
    ) {
        let a = p(a);
        phases.push(a.state().phase);
        *fit_notes += a
            .take_notes()
            .iter()
            .filter(|n| n.kind == PredictiveNoteKind::Fit)
            .count();
    }
    let mut plant = Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        ..Plant::default()
    };
    plant.run_with(&mut alg, 61, |_, a| record(a, &mut phases, &mut fit_notes));
    assert_eq!(alg.state().phase, PredictivePhase::Learning);
    near(
        alg.state().progress,
        0.5,
        0.01,
        "the first frame starts the position, the next 60 are learned",
    );

    phases.clear();
    let mut alg = predictive();
    plant.run_with(&mut alg, 3000, |_, a| {
        record(a, &mut phases, &mut fit_notes);
    });
    assert_eq!(
        phases.iter().position(|&p| p == PredictivePhase::Adapted),
        Some(PredictiveAlgorithm::SCORE_WINDOW_FRAMES as usize)
    );
    assert!(
        phases
            .iter()
            .skip(PredictiveAlgorithm::SCORE_WINDOW_FRAMES as usize)
            .all(|&p| p == PredictivePhase::Adapted),
        "once learned it stays learned"
    );
    assert_eq!(alg.state().progress, 1.0);
    let fit = alg.state().fit.unwrap();
    assert!((0.5..=1.6).contains(&fit), "fit {fit}");
    assert_eq!(
        fit_notes, 0,
        "nothing changes: no false alarms in the debug log"
    );
}

fn the_score_memory_spans_240_seconds_and_at_least_120_frames(interval_sec: f64, frames: i32) {
    let mut alg = predictive();
    Plant {
        seeing_px: 0.2,
        wander_px: 0.05,
        interval_sec,
        ..Plant::default()
    }
    .run_frames(&mut alg, 50);
    near(
        alg.score_memory_frames(),
        f64::from(frames),
        1e-9,
        "score memory",
    );
}

#[test]
fn the_score_memory_spans_240_seconds_and_at_least_120_frames_0_5_480() {
    the_score_memory_spans_240_seconds_and_at_least_120_frames(0.5, 480);
}

#[test]
fn the_score_memory_spans_240_seconds_and_at_least_120_frames_1_0_240() {
    the_score_memory_spans_240_seconds_and_at_least_120_frames(1.0, 240);
}

#[test]
fn the_score_memory_spans_240_seconds_and_at_least_120_frames_2_0_120() {
    the_score_memory_spans_240_seconds_and_at_least_120_frames(2.0, 120);
}

#[test]
fn the_score_memory_spans_240_seconds_and_at_least_120_frames_8_0_120() {
    the_score_memory_spans_240_seconds_and_at_least_120_frames(8.0, 120);
}

#[test]
fn at_two_seconds_and_longer_the_scores_forget_exactly_as_before() {
    // 120 frames of memory at 2.1 s and more (2 s exposure plus download): λ is the constant the
    // algorithm was tuned with, to the bit
    for interval in [2.1, 2.35, 4.0] {
        let mut alg = predictive();
        Plant {
            seeing_px: 0.2,
            wander_px: 0.05,
            interval_sec: interval,
            ..Plant::default()
        }
        .run_frames(&mut alg, 20);
        assert_eq!(1.0 - 1.0 / alg.score_memory_frames(), 1.0 - 1.0 / 120.0);
    }
}

#[test]
fn at_short_frame_intervals_the_learning_takes_240_seconds_and_stays_learned_when_the_exposure_drops()
 {
    // 0.5 s frames: adapted once the learned frames span 240 s (480 frames), not after 120 frames
    let mut alg = predictive();
    let mut states: Vec<PredictiveState> = Vec::new();
    Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        interval_sec: 0.5,
        ..Plant::default()
    }
    .run_with(&mut alg, 700, |_, a| states.push(p(a).state().clone()));
    let first = states
        .iter()
        .find(|s| s.phase == PredictivePhase::Adapted)
        .unwrap();
    assert_eq!(first.frames_learned, 480);
    assert!(
        states
            .iter()
            .skip_while(|s| s.phase == PredictivePhase::Learning)
            .all(|s| s.phase == PredictivePhase::Adapted)
    );
    near(
        states
            .iter()
            .rev()
            .find(|s| s.phase == PredictivePhase::Learning)
            .unwrap()
            .progress,
        479.0 / 480.0,
        1e-9,
        "progress",
    );

    // learned at 2 s, then the exposure drops to 0.5 s: the memory grows to 480 frames, the phase
    // stays
    let mut alg = predictive();
    Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        interval_sec: 2.0,
        ..Plant::default()
    }
    .run_frames(&mut alg, 200);
    assert_eq!(alg.state().phase, PredictivePhase::Adapted);
    let mut phases = Vec::new();
    Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        interval_sec: 0.5,
        seed: 8,
        ..Plant::default()
    }
    .run_with(&mut alg, 200, |_, a| phases.push(p(a).state().phase));
    assert!(phases.iter().all(|&p| p == PredictivePhase::Adapted));
    near(
        alg.score_memory_frames(),
        480.0,
        1e-6,
        "the frame interval follows within a few frames",
    );
}

#[test]
fn without_time_windows_the_memories_are_frames_only() {
    // the comparison setting: today's behaviour before the windows were in time
    let mut alg = predictive();
    alg.set_time_windows(false);
    let mut phases = Vec::new();
    Plant {
        seeing_px: 0.3,
        wander_px: 0.05,
        interval_sec: 0.5,
        ..Plant::default()
    }
    .run_with(&mut alg, 300, |_, a| phases.push(p(a).state().phase));
    assert_eq!(
        alg.score_memory_frames(),
        f64::from(PredictiveAlgorithm::SCORE_WINDOW_FRAMES)
    );
    assert_eq!(
        alg.usual_sigma_window(),
        3 * PredictiveAlgorithm::SCORE_WINDOW_FRAMES
    );
    assert_eq!(
        phases.iter().position(|&p| p == PredictivePhase::Adapted),
        Some(PredictiveAlgorithm::SCORE_WINDOW_FRAMES as usize)
    );
}

fn the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames(
    interval_sec: f64,
    frames: i32,
) {
    let mut alg = predictive();
    Plant {
        seeing_px: 0.2,
        wander_px: 0.05,
        interval_sec,
        ..Plant::default()
    }
    .run_frames(&mut alg, 50);
    assert_eq!(alg.usual_sigma_window(), frames);
}

#[test]
fn the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames_0_1_4000() {
    the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames(0.1, 4000);
}

#[test]
fn the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames_0_5_1440() {
    the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames(0.5, 1440);
}

#[test]
fn the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames_2_0_360() {
    the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames(2.0, 360);
}

#[test]
fn the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames_8_0_360() {
    the_usual_noise_is_the_median_of_12_minutes_and_at_least_360_frames(8.0, 360);
}

#[test]
fn at_short_frame_intervals_a_four_minute_cloud_does_not_become_the_usual_noise() {
    // 480 cloudy frames: 4 minutes at 0.5 s, but 16 minutes at 2 s. At 0.5 s the median spans
    // 1440 frames and the cloud stays unusual throughout; at 2 s it spans 360 frames, and after
    // 180 cloudy ones the cloud is the new normal
    fn factors(interval_sec: f64) -> Vec<f64> {
        const CLOUD: i32 = 1500;
        let mut alg = predictive();
        let mut factors = Vec::new();
        Plant {
            seeing_px: 0.1,
            wander_px: 0.03,
            interval_sec,
            centroid_sigma_px: Some(Rc::new(|k| if k >= CLOUD { 0.3 } else { 0.03 })),
            ..Plant::default()
        }
        .run_with(&mut alg, CLOUD + 480, |k, a| {
            if k >= CLOUD {
                factors.push(p(a).last_noise_factor());
            }
        });
        factors
    }

    assert!(
        factors(0.5).iter().all(|&f| f > 2.0),
        "a cloud over a third of the window is no new normal"
    );
    assert!(
        factors(2.0).iter().skip(200).all(|&f| f == 1.0),
        "the frame window takes the cloud as the usual noise"
    );
}

fn notes_a_changed_sky_in_the_debug_log(seeing_before: f64, seeing_after: f64) {
    let mut alg = predictive();
    let mut fit_notes = Vec::new();
    const CHANGE: i32 = 1000;
    Plant {
        seeing_px: seeing_before,
        seeing_px_after: Some(seeing_after),
        change_frame: CHANGE,
        wander_px: 0.05,
        ..Plant::default()
    }
    .run_with(&mut alg, 1600, |k, a| {
        if p(a)
            .take_notes()
            .iter()
            .any(|n| n.kind == PredictiveNoteKind::Fit)
        {
            fit_notes.push(k);
        }
    });

    println!(
        "seeing {seeing_before} -> {seeing_after} px at frame {CHANGE}: fit notes at frames {fit_notes:?}"
    );
    assert_eq!(
        fit_notes.len(),
        2,
        "one when the error leaves its long-run level, one when it is back"
    );
    assert!((CHANGE..=CHANGE + 50).contains(&fit_notes[0]));
    assert!((fit_notes[0] + 1..=CHANGE + 300).contains(&fit_notes[1]));
    assert_eq!(
        alg.state().phase,
        PredictivePhase::Adapted,
        "the change is a note, not a phase"
    );
    near(
        alg.seeing_px(),
        seeing_after,
        seeing_after * 0.25,
        "seeing after",
    );
}

#[test]
fn notes_a_changed_sky_in_the_debug_log_0_2_0_6() {
    notes_a_changed_sky_in_the_debug_log(0.2, 0.6);
}

#[test]
fn notes_a_changed_sky_in_the_debug_log_0_6_0_2() {
    notes_a_changed_sky_in_the_debug_log(0.6, 0.2);
}

#[test]
fn learns_nothing_while_settling() {
    // a dither with a 30 % calibration error: the settling corrections miss by a lot more than
    // the seeing
    let mut alg = predictive();
    let mut before: Option<PredictiveState> = None;
    let mut settled: Option<PredictiveState> = None;
    let mut plant = Plant {
        seeing_px: 0.2,
        wander_px: 0.03,
        drift_px_per_sec: 0.01,
        calibration_error: 1.3,
        dither_frame: 300,
        dither_px: 5.0,
        ..Plant::default()
    };
    plant.run_with(&mut alg, 400, |k, a| {
        let a = p(a);
        if k == 299 {
            before = Some(a.state().clone());
        } else if k == 330 {
            settled = Some(a.state().clone());
        }

        a.set_settling((299..330).contains(&k)); // frames 300 … 330
    });

    let before = before.unwrap();
    let settled = settled.unwrap();
    assert_eq!(
        settled.frames_learned, before.frames_learned,
        "settling frames are not learned"
    );
    assert_eq!(settled.seeing_px, before.seeing_px);
    assert_eq!(
        settled.drift_px_per_sec, before.drift_px_per_sec,
        "the drift is held"
    );
    assert_eq!(settled.takeovers, before.takeovers);
    assert_eq!(settled.fit, before.fit);
    assert_eq!(
        alg.state().frames_learned,
        before.frames_learned + 69,
        "learning goes on after settling (frames 331 … 399)"
    );
}

#[test]
fn notes_what_happens_for_the_log() {
    let mut alg = predictive();
    Plant {
        seeing_px: 0.3,
        wander_px: 0.1,
        ..Plant::default()
    }
    .run_frames(&mut alg, 301);
    let notes = alg.take_notes();
    assert!(alg.take_notes().is_empty(), "taken notes are gone");

    assert_eq!(notes[0].kind, PredictiveNoteKind::Restart);
    assert!(notes[0].message.contains("first frame"));
    assert_eq!(
        notes
            .iter()
            .filter(|n| n.kind == PredictiveNoteKind::Learned)
            .count(),
        1
    );
    assert_eq!(
        notes
            .iter()
            .filter(|n| n.kind == PredictiveNoteKind::Summary)
            .count(),
        5,
        "every 50 frames, counted anew from the end of the learning: 50, 100, 170, 220, 270"
    );
    let takeovers: Vec<&PredictiveNote> = notes
        .iter()
        .filter(|n| n.kind == PredictiveNoteKind::Takeover)
        .collect();
    assert_eq!(takeovers.len(), alg.state().takeovers as usize);
    assert!(takeovers.iter().all(|n| n.message.contains("->")));
    assert!(
        notes
            .iter()
            .all(|n| !n.message.contains("NaN") && !n.message.contains('∞'))
    );

    alg.guiding_dithered(3.0);
    alg.result_at(3.0, at(700.0));
    let notes = alg.take_notes();
    let restarts: Vec<&PredictiveNote> = notes
        .iter()
        .filter(|n| n.kind == PredictiveNoteKind::Restart)
        .collect();
    assert_eq!(restarts.len(), 1);
    assert!(restarts[0].message.contains("dither"));

    alg.reset();
    assert_eq!(
        alg.take_notes()
            .iter()
            .filter(|n| n.kind == PredictiveNoteKind::Reset)
            .count(),
        1
    );
    assert_eq!(
        alg.state(),
        &PredictiveState {
            gain: 0.0,
            wander_ratio: 0.1,
            drift_ratio: 1e-3,
            ..PredictiveState::default()
        }
    );
}

#[test]
fn frames_no_noisier_than_usual_are_treated_as_before() {
    // frame weighting: the same run with the centroid σ reported but not added: frames within the
    // usual scatter of σ, better ones and unknown ones change nothing (a faint star: its centroid
    // noise is about the seeing's)
    let mut plant = Plant {
        seeing_px: 0.05,
        wander_px: 0.03,
        drift_px_per_sec: 0.01,
        periodic_px: 1.0,
        ..Plant::default()
    };
    let mut plain = predictive();
    let without = plant.run(&mut plain);
    let mut reported = predictive();
    let mut steady = Plant {
        centroid_sigma_px: Some(Rc::new(|k| {
            if k % 7 == 0 {
                f64::NAN
            } else {
                0.04 * (1.0 + 0.3 * f64::from(k).sin())
            }
        })),
        centroid_noise: false,
        ..plant.clone()
    };
    let with = steady.run(&mut reported);

    assert_eq!(with, without);
    assert_eq!(steady.last_errors, plant.last_errors);
    assert_eq!(reported.seeing_px(), plain.seeing_px());
    near(reported.usual_sigma_px(), 0.04, 0.003, "usual σ");
    assert_eq!(reported.last_noise_factor(), 1.0);
}

fn frame(alg: &mut PredictiveAlgorithm, t: &mut Time, interval: f64, sigma: Option<f64>) -> f64 {
    alg.set_measurement_sigma_px(sigma);
    *t = add(*t, interval);
    let correction = alg.result_at(0.0, *t);
    alg.correction_applied(correction);
    alg.last_noise_factor()
}

#[test]
fn a_noisier_frame_is_trusted_less_never_more() {
    let mut alg = predictive();
    let mut plant = Plant {
        seeing_px: 0.2,
        wander_px: 0.05,
        centroid_sigma_px: Some(Rc::new(|_| 0.05)),
        ..Plant::default()
    };
    plant.run_frames(&mut alg, 400);
    assert_eq!(alg.usual_sigma_px(), 0.05);
    let mut t = plant.time;
    let iv = plant.interval_sec;

    assert_eq!(
        frame(&mut alg, &mut t, iv, Some(0.05)),
        1.0,
        "a usual frame"
    );
    let usual_gain = alg.last_gain();
    assert_eq!(
        frame(&mut alg, &mut t, iv, Some(0.02)),
        1.0,
        "a better frame is not trusted more than the learned level"
    );
    assert_eq!(
        frame(&mut alg, &mut t, iv, Some(0.1)),
        1.0,
        "twice the usual σ, but next to the seeing the variance grows by less than a quarter"
    );
    assert_eq!(frame(&mut alg, &mut t, iv, None), 1.0, "unknown");
    assert_eq!(frame(&mut alg, &mut t, iv, Some(f64::NAN)), 1.0);
    assert_eq!(frame(&mut alg, &mut t, iv, Some(0.0)), 1.0);

    // the frame's centroid variance beyond the usual band adds to the learned measurement
    // variance r
    let r = alg.seeing_px() * alg.seeing_px();
    let band = (1.5 * 1.5 * 0.05 * 0.05_f64).max(0.05 * 0.05 + r / 4.0);
    let noisy = frame(&mut alg, &mut t, iv, Some(0.3));
    println!(
        "seeing σ {:.3} px: variance × {noisy:.2}, gain {:.2} instead of {usual_gain:.2}",
        alg.seeing_px(),
        alg.last_gain()
    );
    near(noisy, 1.0 + (0.3 * 0.3 - band) / r, 1e-9, "noise factor");
    assert!(alg.last_gain() < 0.6 * usual_gain);
    assert_eq!(frame(&mut alg, &mut t, iv, Some(5.0)), 100.0, "capped");

    alg.set_frame_weighting(false);
    assert_eq!(frame(&mut alg, &mut t, iv, Some(0.3)), 1.0, "switched off");

    alg.reset();
    assert_eq!(alg.usual_sigma_px(), 0.0);
    assert_eq!(alg.last_noise_factor(), 1.0);
}

#[test]
fn cloudy_stretches_are_trusted_less_and_do_not_teach_the_seeing() {
    // 30 of every 150 frames under thin clouds: the faint star's centroid gets 20× noisier
    fn cloudy(k: i32) -> bool {
        (100..130).contains(&(k % 150))
    }
    // during the clouds and 10 frames after
    fn cloudy_rms(e: &[f64]) -> f64 {
        let frames: Vec<usize> = (200..e.len())
            .filter(|&k| cloudy(k as i32) || cloudy(k as i32 - 10))
            .collect();
        (frames.iter().map(|&k| e[k] * e[k]).sum::<f64>() / frames.len() as f64).sqrt()
    }

    let mut plant = Plant {
        seeing_px: 0.15,
        wander_px: 0.05,
        drift_px_per_sec: 0.01,
        centroid_sigma_px: Some(Rc::new(|k| if cloudy(k) { 0.6 } else { 0.03 })),
        ..Plant::default()
    };
    let mut on = predictive();
    let rms_on = plant.run(&mut on);
    let errors_on = plant.last_errors.clone();
    let mut off = predictive();
    off.set_frame_weighting(false);
    let rms_off = plant.run(&mut off);
    let errors_off = plant.last_errors.clone();

    let cloudy_on = cloudy_rms(&errors_on);
    let cloudy_off = cloudy_rms(&errors_off);
    println!(
        "true RMS {rms_on:.3} px with frame weighting, {rms_off:.3} px without; in and after the clouds {cloudy_on:.3} / {cloudy_off:.3} px; seeing learned {:.3} / {:.3} px",
        on.seeing_px(),
        off.seeing_px()
    );

    near(
        on.seeing_px(),
        (0.15 * 0.15 + 0.03 * 0.03_f64).sqrt(),
        0.03,
        "the cloudy frames don't count as seeing",
    );
    assert!(off.seeing_px() > 1.5 * on.seeing_px());
    assert_eq!(on.usual_sigma_px(), 0.03);
    assert!(cloudy_on < 0.8 * cloudy_off);
    assert!(rms_on < rms_off);
}

/// C# `List.FindIndex(start, f => f == 1)`, −1 when there is none.
fn find_index_from(values: &[f64], start: usize, wanted: f64) -> i32 {
    values
        .iter()
        .enumerate()
        .skip(start)
        .find(|&(_, &f)| f == wanted)
        .map_or(-1, |(i, _)| i as i32)
}

#[test]
fn a_long_cloud_is_trusted_less_until_it_becomes_the_new_normal() {
    // 5 minutes of thin clouds (frames 500 … 649), later a star that stays 10× noisier (from
    // frame 1000 on)
    let mut alg = predictive();
    let mut factors = Vec::new();
    let mut seeing = Vec::new();
    let mut level_notes: Vec<(i32, String)> = Vec::new();
    Plant {
        seeing_px: 0.1,
        wander_px: 0.03,
        centroid_sigma_px: Some(Rc::new(|k| {
            if (500..650).contains(&k) || k >= 1000 {
                0.3
            } else {
                0.03
            }
        })),
        ..Plant::default()
    }
    .run_with(&mut alg, 1600, |k, a| {
        let a = p(a);
        factors.push(a.last_noise_factor());
        seeing.push(a.seeing_px());
        level_notes.extend(
            a.take_notes()
                .into_iter()
                .filter(|n| n.message.starts_with("new usual"))
                .map(|n| (k, n.message)),
        );
    });

    assert!(
        factors.iter().skip(500).take(150).all(|&f| f >= 2.0),
        "the whole cloud is trusted less"
    );
    assert!(
        seeing[649] < 1.3 * seeing[499],
        "and teaches the seeing little"
    );
    assert!(factors.iter().skip(650).take(350).all(|&f| f == 1.0));
    assert!(
        level_notes.iter().all(|n| n.0 >= 1000),
        "the cloud was no new usual level"
    );

    // once it has been noisier for more than half of the usual level's memory (180 frames) that
    // is the usual noise: its frames count as usual, and at the same frame the seeing estimate
    // takes over the difference to the level it was learned with (the frame before, the median
    // of an even count is halfway there)
    let normal = find_index_from(&factors, 1000, 1.0);
    println!(
        "new normal after {} frames; seeing {:.3} px before, {:.3} px then, {:.3} px at the end; {}",
        normal - 1000,
        seeing[normal as usize - 2],
        seeing[normal as usize],
        seeing[seeing.len() - 1],
        level_notes
            .iter()
            .map(|n| format!("{}: {}", n.0, n.1))
            .collect::<Vec<_>>()
            .join("; ")
    );
    assert!((1170..=1200).contains(&normal), "normal at {normal}");
    let normal = normal as usize;
    assert!(
        seeing[normal - 2] < 1.3 * seeing[999],
        "until then the extra noise was the frames' own"
    );
    near(
        seeing[normal],
        (0.1 * 0.1 + 0.3 * 0.3_f64).sqrt(),
        0.05,
        "taken over at once, not learned over the next hundred frames",
    );
    assert!(
        level_notes
            .iter()
            .all(|n| n.0 as usize == normal - 1 || n.0 as usize == normal)
    );
    assert!(
        level_notes
            .last()
            .unwrap()
            .1
            .starts_with("new usual centroid σ 0.300 px")
    );
    near(
        seeing[seeing.len() - 1],
        (0.1 * 0.1 + 0.3 * 0.3_f64).sqrt(),
        0.05,
        "seeing at the end",
    );
}

#[test]
fn a_new_usual_noise_level_is_taken_over_without_a_transient() {
    // a star that stays 10× noisier from frame 1000 on (fainter star after a slew, shorter
    // exposure, lasting haze): the 120 frames after its noise became the usual level, 8 seeds,
    // against the same runs without frame weighting
    const CHANGE: i32 = 1000;

    fn run(seed: i32, frame_weighting: bool, switch_frame: Option<i32>) -> (f64, i32, usize) {
        let mut alg = predictive();
        alg.set_frame_weighting(frame_weighting);
        let mut factors = Vec::new();
        let mut jump_frames = Vec::new();
        let mut plant = Plant {
            seeing_px: 0.1,
            wander_px: 0.03,
            seed,
            centroid_sigma_px: Some(Rc::new(|k| if k >= CHANGE { 0.3 } else { 0.03 })),
            ..Plant::default()
        };
        plant.run_with(&mut alg, CHANGE + 400, |k, a| {
            let a = p(a);
            factors.push(a.last_noise_factor());
            if a.take_notes()
                .iter()
                .any(|n| n.kind == PredictiveNoteKind::Jump)
            {
                jump_frames.push(k);
            }
        });
        let first = switch_frame.unwrap_or_else(|| find_index_from(&factors, CHANGE as usize, 1.0));
        let window: Vec<i32> = (first..first + PredictiveAlgorithm::SCORE_WINDOW_FRAMES).collect();
        let mean_sq = window
            .iter()
            .map(|&k| plant.last_errors[k as usize] * plant.last_errors[k as usize])
            .sum::<f64>()
            / window.len() as f64;
        (
            mean_sq.sqrt(),
            first,
            jump_frames.iter().filter(|k| window.contains(k)).count(),
        )
    }

    let mut sum_with = 0.0;
    let mut sum_without = 0.0;
    let mut jumps_with = 0;
    let mut jumps_without = 0;
    for seed in 1..=8 {
        let (rms_on, switch_frame, jumps) = run(seed, true, None);
        let (rms_off, _, jumps_off) = run(seed, false, Some(switch_frame));
        println!(
            "seed {seed}: new normal at frame {switch_frame}, true RMS {rms_on:.3} px with frame weighting, {rms_off:.3} px without; jumps {jumps} / {jumps_off}"
        );
        sum_with += rms_on;
        sum_without += rms_off;
        jumps_with += jumps;
        jumps_without += jumps_off;
    }

    println!(
        "mean true RMS {:.3} px with frame weighting, {:.3} px without; jumps {jumps_with} / {jumps_without}",
        sum_with / 8.0,
        sum_without / 8.0
    );
    assert!(sum_with <= sum_without);
    assert!(
        jumps_with <= jumps_without,
        "the frames of the new usual level are not trusted more than they deserve"
    );
}

#[test]
fn notes_frames_trusted_less_for_the_debug_log() {
    let mut alg = predictive();
    let mut notes: Vec<(i32, PredictiveNote)> = Vec::new();

    // 10 noisy frames in every 40: the stretches come faster than they may be noted
    Plant {
        seeing_px: 0.15,
        wander_px: 0.05,
        centroid_sigma_px: Some(Rc::new(|k| if k % 40 >= 30 { 0.5 } else { 0.03 })),
        ..Plant::default()
    }
    .run_with(&mut alg, 1000, |k, a| {
        notes.extend(p(a).take_notes().into_iter().map(|n| (k, n)));
    });

    let noise: Vec<&(i32, PredictiveNote)> = notes
        .iter()
        .filter(|n| n.1.kind == PredictiveNoteKind::Noise)
        .collect();
    let starts: Vec<&&(i32, PredictiveNote)> = noise
        .iter()
        .filter(|n| n.1.message.starts_with("frames trusted less"))
        .collect();
    let ends: Vec<&&(i32, PredictiveNote)> = noise
        .iter()
        .filter(|n| n.1.message.starts_with("measurement noise back to normal"))
        .collect();
    for n in noise.iter().take(4) {
        println!("{}: {}", n.0, n.1.message);
    }
    assert!(starts.len() > 8);
    assert!(
        starts
            .windows(2)
            .all(|p| p[1].0 - p[0].0 >= PredictiveAlgorithm::SUMMARY_FRAMES),
        "rate-limited"
    );
    assert!(
        starts[0]
            .1
            .message
            .contains("centroid σ 0.500 px, usually 0.030 px")
    );
    assert!(
        (starts.len() - 1..=starts.len()).contains(&ends.len()),
        "each noted stretch is noted again when it ends (the last one may not be over)"
    );
    assert!(
        starts
            .iter()
            .zip(ends.iter())
            .all(|(s, e)| e.0 > s.0 && e.0 - s.0 < 40)
    );
    assert!(ends[0].1.message.contains("10 of the last"));
    assert!(
        notes.iter().any(|n| n.1.kind == PredictiveNoteKind::Summary
            && n.1.message.contains("frames trusted less"))
    );
}
