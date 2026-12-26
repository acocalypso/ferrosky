// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/DecPlayProbeTests.cs

//! Dec play measurements at changed pulse rates and with seeing noise.

use std::f64::consts::PI;

use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelBacklash;
use ferrosky_guide_engine::calibration::dec_play_probe::{DecPlayProbe, DecPlayProbePhase};
use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::simulation::DotnetRandom;

const CALIBRATED_RATE: f64 = 0.00127;
const PLAY_MS: f64 = 1100.0;

fn run(play_ms: f64, true_rate: f64, gear: f64, noise_px: f64, seed: i32) -> DecPlayProbe {
    let mut random = DotnetRandom::new(seed);
    let max_play = *PlayModelBacklash::sizes_ms().last().unwrap();
    let mut probe = DecPlayProbe::new(CALIBRATED_RATE, 2500, max_play).unwrap();
    let mut gap = gear * play_ms / 2.0;
    let mut star = 0.0;
    for _ in 0..200 {
        let noise = noise_px
            * (-2.0 * (1.0 - random.next_double()).ln()).sqrt()
            * (2.0 * PI * random.next_double()).cos();
        let Some(pulse) = probe.update(star + noise) else {
            break;
        };
        let motor = if pulse.direction == GuideDirection::North {
            f64::from(pulse.duration_ms)
        } else {
            -f64::from(pulse.duration_ms)
        };
        let before = gap;
        gap = (gap + motor).clamp(-play_ms / 2.0, play_ms / 2.0);
        star += (motor - (gap - before)) * true_rate;
    }
    probe
}

fn approximate(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} vs {expected} (tol {tolerance})"
    );
}

fn measures_the_play_when_the_dec_rate_changed_since_the_calibration(rate_factor: f64) {
    let true_rate = CALIBRATED_RATE * rate_factor;
    let probe = run(PLAY_MS, true_rate, -1.0, 0.0, 1);
    assert_eq!(probe.phase(), DecPlayProbePhase::Measured);
    assert!(probe.rate_measured());
    approximate(
        probe.rate_px_per_ms(),
        true_rate,
        0.05 * CALIBRATED_RATE * rate_factor,
    );

    let mut play = PlayModelBacklash::with_prior(500.0);
    assert!(play.seed_from_calibration(probe.take_up(), probe.rate_px_per_ms()));
    approximate(play.prior_full_reversal_ms(), PLAY_MS, 0.25 * PLAY_MS);
}

#[test]
fn measures_the_play_when_the_dec_rate_changed_since_the_calibration_1_0() {
    measures_the_play_when_the_dec_rate_changed_since_the_calibration(1.0);
}

#[test]
fn measures_the_play_when_the_dec_rate_changed_since_the_calibration_2_0() {
    measures_the_play_when_the_dec_rate_changed_since_the_calibration(2.0);
}

#[test]
fn measures_the_play_when_the_dec_rate_changed_since_the_calibration_0_6() {
    measures_the_play_when_the_dec_rate_changed_since_the_calibration(0.6);
}

#[test]
fn measures_the_play_when_the_dec_rate_changed_since_the_calibration_0_5() {
    measures_the_play_when_the_dec_rate_changed_since_the_calibration(0.5);
}

#[test]
fn measures_the_play_when_the_dec_rate_changed_since_the_calibration_0_3() {
    measures_the_play_when_the_dec_rate_changed_since_the_calibration(0.3);
}

fn measures_the_play_through_seeing(rate_factor: f64) {
    let mut sizes = Vec::with_capacity(20);
    for seed in 1..=20 {
        let gear = f64::from(seed % 3 - 1);
        let probe = run(PLAY_MS, CALIBRATED_RATE * rate_factor, gear, 0.15, seed);
        assert_eq!(probe.phase(), DecPlayProbePhase::Measured, "seed {seed}");
        let mut play = PlayModelBacklash::with_prior(500.0);
        assert!(
            play.seed_from_calibration(probe.take_up(), probe.rate_px_per_ms()),
            "seed {seed}"
        );
        sizes.push(play.prior_full_reversal_ms());
    }
    sizes.sort_by(f64::total_cmp);
    approximate(sizes[sizes.len() / 2], PLAY_MS, 0.25 * PLAY_MS);
}

#[test]
fn measures_the_play_through_seeing_1_0() {
    measures_the_play_through_seeing(1.0);
}

#[test]
fn measures_the_play_through_seeing_0_5() {
    measures_the_play_through_seeing(0.5);
}

#[test]
fn measures_the_play_through_seeing_2_0() {
    measures_the_play_through_seeing(2.0);
}
