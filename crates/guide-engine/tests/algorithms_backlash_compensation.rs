// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/BacklashCompensationTests.cs

//! Port of `Algorithms/BacklashCompensationTests.cs`.

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::algorithms::backlash_compensation::BacklashCompensation;
use ferrosky_guide_engine::algorithms::pulse_limiter::SharedPulseLimiter;
use ferrosky_guide_engine::algorithms::{BacklashCompensation as _, MoveOptions};
use ferrosky_guide_engine::core::GuideDirection;

const Y_RATE: f64 = 0.01; // 1 px = 100 ms
const MIN_MOVE: f64 = 0.2;

fn now() -> Time {
    Time::UNIX_EPOCH
}

fn reversed_north(pulse: i32, floor: i32, ceiling: i32) -> BacklashCompensation {
    let mut blc = BacklashCompensation::new(pulse, floor, ceiling, true, None);
    let mut req = 100;
    // first move: South, no reversal
    assert_eq!(blc.apply(MoveOptions::GUIDE_STEP, 1.0, &mut req, now()), 0);
    req = 100;
    // reversal to North
    assert_eq!(
        blc.apply(MoveOptions::GUIDE_STEP, -1.0, &mut req, now()),
        pulse
    );
    assert_eq!(req, 100 + pulse);
    assert!(blc.tracking_window_open());
    blc
}

#[test]
fn default_ceiling_and_floor() {
    let blc = BacklashCompensation::new(400, 0, 0, true, None);
    assert_eq!(blc.floor_ms(), 20);
    assert_eq!(blc.ceiling_ms(), 600);
    assert!(!blc.is_fixed_size());
    assert!(BacklashCompensation::new(500, 495, 505, true, None).is_fixed_size());
    assert!(
        !BacklashCompensation::new(0, 0, 0, true, None).is_enabled(),
        "pulse 0 disables BLC on load"
    );
}

#[test]
fn undershoot_increases_pulse_by_at_most_ten_percent() {
    let mut blc = reversed_north(500, 20, 1000);

    // Still displaced north (same direction as last move) -> under-shoot of 0.8 px
    blc.track_results(MoveOptions::GUIDE_STEP, -0.8, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.pulse_width_ms(), 500, "needs two follow-on deflections");
    let mut req = 80;
    assert_eq!(blc.apply(MoveOptions::GUIDE_STEP, -0.8, &mut req, now()), 0);

    blc.track_results(MoveOptions::GUIDE_STEP, -0.6, MIN_MOVE, Y_RATE, now());

    // avg initial miss 0.8 px -> +80 ms nominal, limited to +10 % -> 550
    assert_eq!(blc.pulse_width_ms(), 550);
    assert_eq!(blc.adjustment_count(), 1);
    assert!(!blc.tracking_window_open());
}

#[test]
fn increase_is_bounded_by_ceiling() {
    let mut blc = reversed_north(500, 20, 520);
    blc.track_results(MoveOptions::GUIDE_STEP, -0.8, MIN_MOVE, Y_RATE, now());
    blc.track_results(MoveOptions::GUIDE_STEP, -0.6, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.pulse_width_ms(), 520);
}

#[test]
fn overshoot_decreases_pulse() {
    let mut blc = reversed_north(500, 20, 1000);

    // Star now displaced south: we overshot by 0.5 px -> -50 ms nominal, bounded at -20 % (400)
    blc.track_results(MoveOptions::GUIDE_STEP, 0.5, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.pulse_width_ms(), 450);
    let h = blc.history();
    assert_eq!(h.len(), 1);
    assert!(h[0].initial_overshoot);
}

#[test]
fn decrease_is_bounded_by_twenty_percent_and_floor() {
    let mut blc = reversed_north(500, 20, 1000);
    // -300 nominal -> 400 (-20 %)
    blc.track_results(MoveOptions::GUIDE_STEP, 3.0, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.pulse_width_ms(), 400);

    let mut floored = reversed_north(500, 480, 1000);
    floored.track_results(MoveOptions::GUIDE_STEP, 3.0, MIN_MOVE, Y_RATE, now());
    assert_eq!(floored.pulse_width_ms(), 480);
}

#[test]
fn fixed_size_never_adapts() {
    let mut blc = reversed_north(500, 495, 505);
    blc.track_results(MoveOptions::GUIDE_STEP, 3.0, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.pulse_width_ms(), 500);
}

#[test]
fn calibration_move_resets_direction() {
    let mut blc = BacklashCompensation::new(500, 20, 1000, true, None);
    let mut req = 100;
    blc.apply(MoveOptions::GUIDE_STEP, 1.0, &mut req, now());
    blc.track_results(MoveOptions::CALIBRATION_MOVE, 0.3, MIN_MOVE, Y_RATE, now());
    assert_eq!(blc.last_direction(), None);
    req = 100;
    assert_eq!(
        blc.apply(MoveOptions::GUIDE_STEP, -1.0, &mut req, now()),
        0,
        "no previous direction"
    );
}

#[test]
fn recovery_move_compensates_but_does_not_track() {
    let mut blc = BacklashCompensation::new(500, 20, 1000, true, None);
    let mut req = 100;
    blc.apply(MoveOptions::GUIDE_STEP, 1.0, &mut req, now());
    req = 100;
    assert_eq!(
        blc.apply(MoveOptions::RECOVERY_MOVE, -1.0, &mut req, now()),
        500
    );
    assert!(!blc.tracking_window_open());
    assert!(blc.history().is_empty(), "no history");
}

#[test]
fn zero_distance_or_disabled_does_nothing() {
    let mut blc = BacklashCompensation::new(500, 20, 1000, true, None);
    let mut req = 0;
    assert_eq!(blc.apply(MoveOptions::GUIDE_STEP, 0.0, &mut req, now()), 0);
    assert_eq!(blc.last_direction(), None);
    blc.enable(false);
    req = 100;
    assert_eq!(blc.apply(MoveOptions::GUIDE_STEP, 1.0, &mut req, now()), 0);
    assert_eq!(blc.last_direction(), None);
}

#[test]
fn raises_limiter_max_dec_duration_when_pulse_exceeds_it() {
    let limiter = SharedPulseLimiter::new();
    limiter.lock().set_max_dec_duration(1000);
    let blc = BacklashCompensation::new(1500, 20, 2000, true, Some(limiter.clone()));
    assert_eq!(blc.pulse_width_ms(), 1500);
    assert_eq!(limiter.lock().max_dec_duration_ms(), 1500);
}

#[test]
fn last_direction_uses_phd2_convention() {
    let mut blc = BacklashCompensation::new(500, 20, 1000, true, None);
    let mut req = 10;
    blc.apply(MoveOptions::GUIDE_STEP, 0.5, &mut req, now());
    assert_eq!(blc.last_direction(), Some(GuideDirection::South));
}
