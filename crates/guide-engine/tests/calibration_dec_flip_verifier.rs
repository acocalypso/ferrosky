// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/DecFlipVerifierTests.cs

//! Port of `Calibration/DecFlipVerifierTests.cs`.

mod support;

use std::f64::consts::PI;

use ferrosky_guide_engine::calibration::adjuster::{
    ScopePointing, adjust_for_scope_pointing, invert_dec,
};
use ferrosky_guide_engine::calibration::dec_flip_verifier::{
    DecFlipCheckResult, DecFlipVerdict, DecFlipVerifier,
};
use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::core::directions::{GuideDirection, PierSide};
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::pulse_command::PulseCommand;
use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;
use support::kinematic_mount::{self as km, KinematicMount};

const Y_RATE: f64 = 0.00375; // px/ms

/// Arguments of `RunLoop` (C# optional parameters).
struct Loop {
    inverted: bool,
    aggression: f64,
    min_move: f64,
    noise: f64,
    drift_per_frame: f64,
    backlash_ms: f64,
    seed: i32,
    frames: i32,
    mount_responds: bool,
}

impl Loop {
    fn new(inverted: bool) -> Self {
        Self {
            inverted,
            aggression: 1.0,
            min_move: 0.15,
            noise: 0.0,
            drift_per_frame: 0.0,
            backlash_ms: 0.0,
            seed: 1,
            frames: 12,
            mount_responds: true,
        }
    }
}

/// 1-D Dec loop: the guider corrects the measured error with the given aggression (PHD2
/// convention: error > 0 -> South). If `inverted`, the mount moves the star the opposite way.
fn run_loop(initial_error: f64, l: &Loop) -> DecFlipCheckResult {
    let mut rng = DotnetRandom::new(l.seed);
    let mut gauss = || {
        // evaluation order of the C# operands: the first NextDouble is in the sqrt
        let a = rng.next_double();
        let b = rng.next_double();
        (-2.0 * (1.0 - a).ln()).sqrt() * (2.0 * PI * b).cos()
    };

    let mut verifier = DecFlipVerifier::default();
    verifier.start();
    let transform = MountTransform::new(0.0, PI / 2.0, Y_RATE, Y_RATE);
    let mut truth = initial_error;
    let mut last_dir: Option<GuideDirection> = None;
    let mut backlash_left = 0.0;
    let mut result = None;

    let mut i = 0;
    while i < l.frames && verifier.is_active() {
        let measured = truth + l.noise * gauss();
        let mut pulse = None;
        if measured.abs() >= l.min_move {
            let p = transform.dec_pulse(measured * l.aggression);
            pulse = if p.duration_ms > 0 { Some(p) } else { None };
        }

        result = Some(verifier.observe(measured, pulse, Y_RATE));

        if let Some(pc) = pulse {
            if Some(pc.direction) != last_dir {
                backlash_left = l.backlash_ms;
                last_dir = Some(pc.direction);
            }

            let eff = f64::max(0.0, f64::from(pc.duration_ms) - backlash_left);
            backlash_left = f64::max(0.0, backlash_left - f64::from(pc.duration_ms));
            #[allow(clippy::cast_possible_truncation, reason = "C# `(int)eff`")]
            let eff_ms = eff as i32;
            let mv = DecFlipVerifier::expected_move(
                Some(PulseCommand::new(pc.direction, eff_ms)),
                Y_RATE,
            );
            if l.mount_responds {
                truth += if l.inverted { -mv } else { mv };
            }
        }

        truth += l.drift_per_frame;
        i += 1;
    }

    result.expect("at least one frame")
}

#[test]
fn inverted_dec_is_detected() {
    for initial_error in [3.0, -4.0, 1.5] {
        let r = run_loop(initial_error, &Loop::new(true));
        assert_eq!(r.verdict, DecFlipVerdict::InvertDec, "{initial_error}");
        assert!(r.wrong_sign >= 3);
        assert_eq!(r.right_sign, 0);
        assert!(r.frames_observed <= 5);
    }
}

#[test]
fn inverted_dec_with_noise_and_gentle_aggression_is_detected() {
    let mut detected = 0;
    for seed in 0..200 {
        let l = Loop {
            aggression: 0.7,
            noise: 0.2,
            seed,
            ..Loop::new(true)
        };
        if run_loop(2.5, &l).verdict == DecFlipVerdict::InvertDec {
            detected += 1;
        }
    }

    assert!(detected > 190, "{detected}");
}

#[test]
fn correct_sign_is_ok() {
    for initial_error in [3.0, -4.0, 10.0] {
        let r = run_loop(initial_error, &Loop::new(false));
        assert_eq!(r.verdict, DecFlipVerdict::DecOk, "{initial_error}");
        assert_eq!(r.wrong_sign, 0);
    }
}

#[test]
fn noise_only_never_triggers() {
    // star jitters around the lock position (seeing) while the corrections have no net effect
    for seed in 0..1000 {
        let a = Loop {
            noise: 0.3,
            seed,
            mount_responds: false,
            ..Loop::new(true)
        };
        assert_ne!(
            run_loop(0.0, &a).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
        let b = Loop {
            noise: 0.5,
            aggression: 0.5,
            seed,
            mount_responds: false,
            ..Loop::new(true)
        };
        assert_ne!(
            run_loop(0.0, &b).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
    }
}

#[test]
fn correct_sign_with_seeing_noise_never_triggers() {
    for seed in 0..1000 {
        let a = Loop {
            noise: 0.5,
            seed,
            ..Loop::new(false)
        };
        assert_ne!(
            run_loop(0.0, &a).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
        let b = Loop {
            noise: 0.3,
            aggression: 0.7,
            seed,
            ..Loop::new(false)
        };
        assert_ne!(
            run_loop(1.0, &b).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
    }
}

#[test]
fn correct_sign_with_noise_and_drift_never_triggers() {
    for seed in 0..1000 {
        let a = Loop {
            aggression: 0.7,
            noise: 0.4,
            drift_per_frame: 0.3,
            seed,
            ..Loop::new(false)
        };
        assert_ne!(
            run_loop(2.0, &a).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
        let b = Loop {
            aggression: 1.0,
            noise: 0.25,
            drift_per_frame: -0.2,
            seed,
            ..Loop::new(false)
        };
        assert_ne!(
            run_loop(-3.0, &b).verdict,
            DecFlipVerdict::InvertDec,
            "seed {seed}"
        );
    }
}

#[test]
fn backlash_only_never_triggers() {
    // Large Dec backlash: corrections have no visible effect -> no evidence either way
    let l = Loop {
        backlash_ms: 20000.0,
        drift_per_frame: 0.05,
        ..Loop::new(false)
    };
    let r = run_loop(3.0, &l);
    assert_eq!(r.verdict, DecFlipVerdict::DecOk);
    assert_eq!(r.wrong_sign, 0);
}

#[test]
fn small_errors_give_no_evidence() {
    // corrections expecting less than 0.5 px of movement are ignored even with the wrong sign
    let l = Loop {
        aggression: 0.2,
        frames: 8,
        mount_responds: false,
        ..Loop::new(true)
    };
    let r = run_loop(2.0, &l);
    assert_eq!(r.verdict, DecFlipVerdict::DecOk);
    assert_eq!(r.corrections_evaluated, 0);
}

#[test]
fn lost_star_frames_break_the_pairing() {
    let mut v = DecFlipVerifier::default();
    v.start();
    v.observe(
        3.0,
        Some(PulseCommand::new(GuideDirection::South, 800)),
        Y_RATE,
    );
    assert_eq!(v.observe(f64::NAN, None, Y_RATE).corrections_evaluated, 0);
    assert_eq!(
        v.observe(
            6.0,
            Some(PulseCommand::new(GuideDirection::South, 1600)),
            Y_RATE
        )
        .corrections_evaluated,
        0
    );
    assert_eq!(
        v.observe(
            12.0,
            Some(PulseCommand::new(GuideDirection::South, 3200)),
            Y_RATE
        )
        .wrong_sign,
        1
    );
}

#[test]
fn inactive_until_started_and_stops_after_window() {
    let mut v = DecFlipVerifier::default();
    assert_eq!(v.verdict(), DecFlipVerdict::Inactive);
    assert_eq!(
        v.observe(
            3.0,
            Some(PulseCommand::new(GuideDirection::South, 800)),
            Y_RATE
        )
        .frames_observed,
        0
    );

    v.start();
    for _ in 0..8 {
        v.observe(0.05, None, Y_RATE);
    }

    assert_eq!(v.verdict(), DecFlipVerdict::DecOk);
    assert!(!v.is_active());

    v.reset();
    assert_eq!(v.verdict(), DecFlipVerdict::Inactive);
}

#[test]
fn expected_move_signs() {
    let m = |d, ms, rate| DecFlipVerifier::expected_move(Some(PulseCommand::new(d, ms)), rate);
    assert!((m(GuideDirection::South, 100, 0.01) + 1.0).abs() < 1e-12);
    assert!((m(GuideDirection::North, 100, 0.01) - 1.0).abs() < 1e-12);
    assert!(m(GuideDirection::West, 100, 0.01).abs() < f64::EPSILON);
    assert!(DecFlipVerifier::expected_move(None, 0.01).abs() < f64::EPSILON);
}

#[test]
fn end_to_end_after_wrong_flip_setting() {
    // Calibrate on the east side, flip to the west on a mount whose Dec does NOT reverse (needs
    // decFlipRequired), but the setting is off: the verifier must request inversion, and the
    // inverted calibration must guide correctly.
    let mut m = KinematicMount {
        east_angle_deg: 30.0,
        north_angle_deg: 120.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = updates
        .last()
        .and_then(|u| u.result.clone())
        .expect("calibration");

    let mut west = KinematicMount {
        east_angle_deg: 210.0,
        north_angle_deg: 300.0,
        pier_side: PierSide::West,
        ..KinematicMount::default()
    };
    let mut pointing = ScopePointing::new({
        let mut s = west.snapshot();
        s.declination_deg = Some(0.0);
        s
    });
    pointing.pixel_size_um = cal.pixel_size_um;
    pointing.dec_flip_required = false;
    let adj = adjust_for_scope_pointing(&cal, &pointing);
    assert!(adj.flipped);

    let mut active = adj.effective();
    let mut verifier = DecFlipVerifier::default();
    verifier.start();
    let lock_pos = west.position;
    west.position = GuidePoint::new(lock_pos.x + 1.0, lock_pos.y + 3.0);

    let mut i = 0;
    while i < 8 && verifier.is_active() {
        let t = MountTransform::from_calibration(&active, None);
        let mnt = t.camera_to_mount(west.position - lock_pos);
        let dec = t.dec_pulse(mnt.y);
        verifier.observe(mnt.y, Some(dec), active.y_rate);
        west.apply(t.ra_pulse(mnt.x));
        west.apply(dec);
        i += 1;
    }

    assert_eq!(verifier.verdict(), DecFlipVerdict::InvertDec);

    active = invert_dec(&active);
    west.position = GuidePoint::new(lock_pos.x - 2.0, lock_pos.y + 2.0);
    let fixed_t = MountTransform::from_calibration(&active, None);
    let m2 = fixed_t.camera_to_mount(west.position - lock_pos);
    west.apply(fixed_t.ra_pulse(m2.x));
    west.apply(fixed_t.dec_pulse(m2.y));
    assert!(west.position.distance_to(lock_pos) < 0.05);
}
