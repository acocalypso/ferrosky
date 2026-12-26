// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/DecDriftEstimatorTests.cs

//! The open-loop drift of a known synthetic mount, from the same observations the guider sees.

use ferrosky_guide_engine::{
    algorithms::dec_drift_estimator::DecDriftEstimator, core::clock::Time,
    simulation::sim_random::SimRng,
};
use jiff::SignedDuration;

fn at(seconds: f64) -> Time {
    "2026-09-26T22:00:00Z"
        .parse::<Time>()
        .unwrap()
        .checked_add(SignedDuration::from_secs_f64(seconds))
        .unwrap()
}

fn near(actual: f64, target: f64, tolerance: f64) {
    assert!(
        (actual - target).abs() <= tolerance,
        "{actual} differs from {target} by more than {tolerance}"
    );
}

#[test]
fn needs_two_minutes_and_twenty_frames() {
    let mut axis = Axis::new(0.01, 0.1);
    axis.run(118.0);
    assert!(axis.estimator.estimate().is_none());
    axis.run(4.0);
    assert!(axis.estimator.estimate().is_some());

    let mut sparse = Axis::new(0.01, 0.1);
    sparse.frame_sec = 10.0;
    sparse.run(180.0);
    assert!(sparse.estimator.estimate().is_none());
}

#[test]
fn long_exposures_extend_the_window_and_wander_still_ignores_gusts() {
    let mut axis = Axis::new(0.005, 0.1);
    axis.frame_sec = 16.0;
    axis.run(480.0);
    assert_eq!(
        axis.estimator.window_length_sec(),
        DecDriftEstimator::WINDOW_FRAMES as f64 * 16.0
    );
    let drift = axis.estimator.estimate().unwrap();
    assert!(drift.span_sec > DecDriftEstimator::WINDOW_SEC);
    near(drift.px_per_sec, 0.005, 3.0 * drift.sigma_px_per_sec);

    let wander = |step| {
        let mut gusty = Axis::new(0.005, 0.1);
        gusty.frame_sec = 16.0;
        gusty.run(240.0);
        gusty.jump(step, false);
        gusty.run(480.0);
        assert_eq!(gusty.estimator.jumps(), 0);
        gusty.estimator.wander_rate(0.0)
    };
    assert!(wander(6.0) < 1.3 * wander(3.0));
}

#[test]
fn finds_the_drift_behind_the_corrections() {
    let mut axis = Axis::new(0.012, 0.15);
    axis.run(360.0);
    let drift = axis.estimator.estimate().unwrap();
    let mean =
        axis.offsets.iter().map(|offset| offset.abs()).sum::<f64>() / axis.offsets.len() as f64;
    assert!(mean < 0.3);
    near(drift.px_per_sec, 0.012, 3.0 * drift.sigma_px_per_sec);
    assert!(drift.sigmas() > 5.0);
    near(drift.noise_px, 0.15, 0.03);
    near(drift.span_sec, DecDriftEstimator::WINDOW_SEC, 3.0);
}

fn check_uncertainty(drift: f64, wander: f64) {
    let mut z = Vec::new();
    for seed in 1..=60 {
        let mut axis = Axis::new(drift, 0.12);
        axis.wander = wander;
        axis.rng = SimRng::new(seed);
        for k in 0..4 {
            axis.run(if k == 0 { 600.0 } else { 420.0 });
            let fitted = axis.estimator.estimate().unwrap();
            z.push((fitted.px_per_sec - drift) / fitted.sigma_px_per_sec);
        }
    }
    let beyond = z.iter().filter(|score| score.abs() >= 2.5).count() as f64 / z.len() as f64;
    let spread = (z.iter().map(|score| score * score).sum::<f64>() / z.len() as f64).sqrt();
    assert!(beyond < 0.05, "outlier fraction {beyond}");
    assert!(spread < 1.35, "RMS z {spread}");
}

#[test]
fn uncertainty_with_no_drift_or_wander() {
    check_uncertainty(0.0, 0.0);
}

#[test]
fn uncertainty_with_drift_but_no_wander() {
    check_uncertainty(0.005, 0.0);
}

#[test]
fn uncertainty_with_wander_but_no_drift() {
    check_uncertainty(0.0, 0.02);
}

#[test]
fn uncertainty_with_both_drift_and_wander() {
    check_uncertainty(-0.008, 0.02);
}

#[test]
fn wander_is_learned_from_the_session() {
    let mut calm = Axis::new(0.0, 0.1);
    let mut wandering = Axis::new(0.0, 0.1);
    calm.rng = SimRng::new(3);
    wandering.rng = SimRng::new(3);
    wandering.wander = 0.03;
    calm.run(1800.0);
    wandering.run(1800.0);
    let prior = 0.1 * 0.1 / DecDriftEstimator::PRIOR_WANDER_SEC;
    assert!(calm.estimator.wander_rate(0.0) < 0.4 * prior);
    assert!((9e-4 / 3.0..=9e-4 * 1.5).contains(&wandering.estimator.wander_rate(0.0)));
    assert_eq!(calm.estimator.backlash_px(), 0.0);
    assert_eq!(wandering.estimator.backlash_px(), 0.0);
    assert!(
        calm.estimator.estimate().unwrap().sigma_px_per_sec
            < wandering.estimator.estimate().unwrap().sigma_px_per_sec
    );
}

#[test]
fn a_dither_starts_a_new_segment_and_keeps_the_drift() {
    let mut axis = Axis::new(0.01, 0.05);
    axis.run(180.0);
    axis.dither(4.0);
    axis.run(180.0);
    near(axis.estimator.estimate().unwrap().px_per_sec, 0.01, 0.002);
}

#[test]
fn a_jump_stays_out_of_the_drift() {
    for (px, announce, jumps) in [(3.0, true, 0), (3.0, false, 1), (0.2, false, 0)] {
        let mut axis = Axis::new(0.01, 0.05);
        axis.run(150.0);
        axis.jump(px, announce);
        axis.run(150.0);
        if announce || px > 1.0 {
            near(axis.estimator.estimate().unwrap().px_per_sec, 0.01, 0.002);
        }
        assert_eq!(axis.estimator.jumps(), jumps);
    }
}

#[test]
fn a_doubted_dead_band_makes_the_drift_uncertain() {
    let mut axis = Axis::new(0.005, 0.1);
    axis.wander = 0.03;
    axis.rng = SimRng::new(3);
    axis.run(1200.0);
    let plain = axis.estimator.estimate().unwrap();
    axis.estimator.set_doubt_backlash(true);
    let doubted = axis.estimator.estimate().unwrap();
    assert_eq!(axis.estimator.backlash_px(), 0.0);
    assert_eq!(doubted.px_per_sec, plain.px_per_sec);
    assert!(doubted.sigma_px_per_sec > 1.5 * plain.sigma_px_per_sec);
}

#[test]
fn reset_forgets_everything() {
    let mut axis = Axis::new(0.01, 0.1);
    axis.run(300.0);
    axis.estimator.reset();
    assert_eq!(axis.estimator.count(), 0);
    assert!(axis.estimator.estimate().is_none());
    near(
        axis.estimator.wander_rate(0.01),
        0.01 / DecDriftEstimator::PRIOR_WANDER_SEC,
        1e-12,
    );
}

#[test]
fn while_one_direction_is_guided_backlash_after_a_reversal_is_left_out() {
    let mut axis = Axis::new(0.01, 0.05);
    axis.backlash = 3.0;
    axis.estimator.set_guard_reversals(true);
    axis.run(180.0);
    axis.dither(2.0);
    axis.run(2.0);
    assert!(axis.estimator.taking_up_backlash());
    let frames = axis.estimator.count();
    axis.run(2.0);
    assert_eq!(axis.estimator.count(), frames);
    axis.run(180.0);
    let drift = axis.estimator.estimate().unwrap();
    assert!(axis.reversals >= 2);
    near(
        drift.px_per_sec,
        0.01,
        (3.0 * drift.sigma_px_per_sec).max(0.001),
    );
}

#[test]
fn learns_the_dead_band_from_frequent_reversals() {
    let make = |backlash| {
        let mut axis = Axis::new(0.008, 0.15);
        axis.aggression = 1.0;
        axis.min_move = 0.0;
        axis.backlash = backlash;
        axis.run(1200.0);
        axis
    };
    let axis = make(3.0);
    let plain = make(0.0);
    assert!(axis.reversals > 100);
    let drift = axis.estimator.estimate().unwrap();
    assert_eq!(axis.estimator.backlash_px(), 3.0);
    assert_eq!(axis.estimator.jumps(), 0);
    near(drift.px_per_sec, 0.008, 3.0 * drift.sigma_px_per_sec);
    assert!(drift.sigmas() > 3.0);
    assert_eq!(plain.estimator.backlash_px(), 0.0);
}

#[test]
fn the_take_up_ends_when_the_mount_follows_or_after_the_timeout() {
    let mut estimator = DecDriftEstimator::default();
    estimator.set_guard_reversals(true);
    for i in 0..10 {
        estimator.add(at(f64::from(i) * 2.0), 0.5);
        estimator.correction_applied(0.2);
    }

    estimator.correction_applied(-0.2);
    assert!(estimator.taking_up_backlash());
    let before = estimator.count();
    estimator.add(at(20.0), -0.4);
    assert_eq!(estimator.count(), before);
    estimator.add(at(22.0), 0.1);
    assert!(!estimator.taking_up_backlash());
    assert_eq!(estimator.count(), before + 1);

    estimator.correction_applied(0.3);
    assert!(estimator.taking_up_backlash());
    estimator.add(at(24.0), 1.0);
    estimator.add(at(24.0 + DecDriftEstimator::TAKE_UP_TIMEOUT_SEC), 1.0);
    assert!(!estimator.taking_up_backlash());

    estimator.set_guard_reversals(false);
    estimator.correction_applied(-0.1);
    assert!(!estimator.taking_up_backlash());
}

struct Axis {
    estimator: DecDriftEstimator,
    drift: f64,
    seeing: f64,
    wander: f64,
    frame_sec: f64,
    backlash: f64,
    aggression: f64,
    min_move: f64,
    offsets: Vec<f64>,
    rng: SimRng,
    now: f64,
    position: f64,
    lock_position: f64,
    play: f64,
    last_sign: i8,
    reversals: usize,
}

impl Axis {
    fn new(drift: f64, seeing: f64) -> Self {
        Self {
            estimator: DecDriftEstimator::default(),
            drift,
            seeing,
            wander: 0.0,
            frame_sec: 2.0,
            backlash: 0.0,
            aggression: 0.7,
            min_move: 0.1,
            offsets: Vec::new(),
            rng: SimRng::new(1),
            now: 0.0,
            position: 0.0,
            lock_position: 0.0,
            play: 0.0,
            last_sign: 0,
            reversals: 0,
        }
    }

    fn run(&mut self, duration: f64) {
        let end = self.now + duration;
        let origin = at(0.0);
        while self.now < end {
            let offset =
                self.position - self.lock_position + self.seeing * self.rng.next_gaussian();
            self.offsets.push(offset);
            self.estimator.add(
                origin
                    .checked_add(SignedDuration::from_secs_f64(self.now))
                    .unwrap(),
                offset,
            );
            let correction = if offset.abs() > self.min_move {
                self.aggression * offset
            } else {
                0.0
            };
            if correction != 0.0 {
                let sign = if correction > 0.0 { 1 } else { -1 };
                if sign != self.last_sign {
                    self.reversals += usize::from(self.last_sign != 0);
                    self.last_sign = sign;
                }
            }
            self.move_by(-correction);
            self.estimator.correction_applied(correction);
            self.now += self.frame_sec;
            self.position += self.drift * self.frame_sec
                + self.wander * self.frame_sec.sqrt() * self.rng.next_gaussian();
        }
    }

    fn dither(&mut self, px: f64) {
        self.lock_position += px;
        self.estimator.break_segment();
    }

    fn jump(&mut self, px: f64, announce: bool) {
        self.position += px;
        if announce {
            self.estimator.break_segment();
        }
    }

    fn move_by(&mut self, px: f64) {
        if self.backlash <= 0.0 {
            self.position += px;
            return;
        }
        let half = self.backlash / 2.0;
        let next = (self.play + px).clamp(-half, half);
        self.position += px - (next - self.play);
        self.play = next;
    }
}
