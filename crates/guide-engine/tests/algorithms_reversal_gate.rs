// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/ReversalGateTests.cs

//! Declination reversal gate under seeing, wander, and large guide corrections.

use std::f64::consts::TAU;

use ferrosky_guide_engine::{algorithms::reversal_gate::ReversalGate, simulation::DotnetRandom};

fn gauss(rng: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
}

#[test]
fn everything_is_allowed_until_the_noise_is_known() {
    let mut gate = ReversalGate::new();
    assert!(gate.allows(1));
    gate.observe(0.01, 0.0);
    gate.observe(-0.01, 0.0);
    assert!(!gate.is_warm());
    assert!(gate.allows(-1));
}

#[test]
fn learns_the_noise_from_the_frame_to_frame_changes() {
    let mut rng = DotnetRandom::new(3);
    let mut gate = ReversalGate::new();
    let mut sum = 0.0;
    for frame in 0..4000 {
        gate.observe(0.2 * gauss(&mut rng), 0.0);
        if frame >= 1000 {
            sum += gate.noise_sigma_px();
        }
    }
    let mean = sum / 3000.0;
    assert!((mean - 0.2).abs() <= 0.02, "mean noise: {mean}");
}

#[test]
fn pure_noise_rarely_justifies_a_reversal() {
    let mut rng = DotnetRandom::new(7);
    let mut gate = ReversalGate::new();
    let mut allowed = 0;
    let frames = 20_000;
    for frame in 0..frames {
        gate.observe(0.17 * gauss(&mut rng), 0.0);
        if frame > ReversalGate::WARMUP_FRAMES && (gate.allows(1) || gate.allows(-1)) {
            allowed += 1;
        }
    }
    assert!(allowed < frames / 100, "allowed {allowed} reversals");
}

fn check_real_offset(sigmas: f64, max_frames: u32) {
    let mut rng = DotnetRandom::new(11);
    let mut gate = ReversalGate::new();
    for _ in 0..200 {
        gate.observe(0.17 * gauss(&mut rng), 0.0);
    }
    let mut frames = 0;
    while !gate.allows(1) && frames < 200 {
        gate.observe(0.17 * (sigmas + gauss(&mut rng)), 0.0);
        frames += 1;
    }
    assert!(
        frames <= max_frames,
        "took {frames} frames at {sigmas} sigma"
    );
}

#[test]
fn a_one_sigma_offset_gets_through_within_25_frames() {
    check_real_offset(1.0, 25);
}

#[test]
fn a_two_sigma_offset_gets_through_within_8_frames() {
    check_real_offset(2.0, 8);
}

#[test]
fn a_large_offset_gets_through_at_once() {
    let mut rng = DotnetRandom::new(5);
    let mut gate = ReversalGate::new();
    for _ in 0..200 {
        gate.observe(0.1 * gauss(&mut rng), 0.0);
    }
    gate.observe(-0.1 * (ReversalGate::IMMEDIATE_SIGMAS + 1.0), 0.0);
    assert!(gate.allows(-1));
    assert!(!gate.allows(1));
}

#[test]
fn a_star_that_wanders_is_followed() {
    let mut rng = DotnetRandom::new(17);
    let mut gate = ReversalGate::new();
    let (mut star, mut corrected, mut last_correction) = (0.0, 0.0, 0.0);
    for _ in 0..2000 {
        star += 0.12 * gauss(&mut rng);
        let offset = star - corrected + 0.06 * gauss(&mut rng);
        gate.observe(offset, last_correction);
        corrected += offset;
        last_correction = offset;
    }
    assert!(gate.noise_sigma_px() > 0.09);
    gate.reset_evidence();

    // This offset exceeds the seeing by more than five times.
    gate.observe(0.32, 0.0);
    assert!(gate.allows(1));
}

#[test]
fn corrections_the_mount_did_not_make_do_not_inflate_the_noise() {
    let mut rng = DotnetRandom::new(13);
    let mut gate = ReversalGate::new();
    let mut sum = 0.0;
    for frame in 0..4000 {
        let missing = if frame % 8 == 0 {
            1.0 + 8.0 * rng.next_double()
        } else {
            0.0
        };
        gate.observe(0.1 * gauss(&mut rng), missing);
        if frame >= 1000 {
            sum += gate.noise_sigma_px();
        }
    }
    let mean = sum / 3000.0;
    assert!((mean - 0.1).abs() <= 0.02, "mean noise: {mean}");
    assert!(gate.noise_components().0 < 4.0 * 0.1 * 0.1);
}

#[test]
fn the_expected_correction_is_not_taken_for_noise() {
    let mut gate = ReversalGate::new();
    gate.observe(0.5, 0.0);
    gate.observe(0.0, 0.5);
    for _ in 0..10 {
        gate.observe(0.0, 0.0);
    }
    assert_eq!(
        gate.noise_sigma_px().to_bits(),
        ReversalGate::MIN_NOISE_PX.to_bits()
    );
}

#[test]
fn a_past_large_offset_does_not_let_small_ones_through() {
    let mut rng = DotnetRandom::new(11);
    let mut gate = ReversalGate::new();
    for _ in 0..200 {
        gate.observe(0.1 * gauss(&mut rng), 0.0);
    }
    for offset in [3.6, 3.2, 1.25, 0.45] {
        gate.observe(offset, 0.0);
    }
    assert!(gate.allows(1), "the dither itself is a real offset");
    assert!(gate.south_evidence() <= ReversalGate::DEFAULT_THRESHOLD);
    gate.observe(0.0, 0.0);
    gate.observe(0.04, 0.0);
    assert!(!gate.allows(1), "0.04 px is noise once the star is back");
}
