// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/CalibrationStepCalculatorTests.cs

//! Port of `Calibration/CalibrationStepCalculatorTests.cs`.

use ferrosky_guide_engine::calibration::CalibrationData;
use ferrosky_guide_engine::calibration::step_calculator::{
    DEFAULT_STEPS, check_calibration_duration, get_calibration_distance,
    get_calibration_distance_for, get_calibration_step_size, guide_speed_from_mount, pixel_scale,
    recommend,
};
use ferrosky_guide_engine::core::hardware::MountSnapshot;
use ferrosky_guide_engine::core::optics::GuideOptics;

fn approx(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

fn optics(fl: f64, px: f64, bin: i32) -> GuideOptics {
    GuideOptics {
        focal_length_mm: fl,
        pixel_size_um: px,
        binning: bin,
    }
}

#[test]
fn distance_is_at_least_25_px() {
    // 400 mm, 3.75 um: 1.93"/px -> 20"/1.93 = 10.3 px -> 25
    assert_eq!(get_calibration_distance(400.0, 3.75, 1), 25);
}

#[test]
fn distance_covers_twenty_arcsec_at_fine_scale() {
    // 2000 mm, 2.9 um: 0.2991"/px -> 20 / 0.2991 = 66.87 -> 67
    let scale = pixel_scale(2.9, 2000.0, 1);
    let d = get_calibration_distance(2000.0, 2.9, 1);
    assert_eq!(d, (20.0 / scale).ceil() as i32);
    assert_eq!(d, 67);
    assert_eq!(get_calibration_distance_for(&optics(2000.0, 2.9, 2)), 34);
}

#[test]
fn step_size_formula() {
    // scale = 206.265 * 3.75 / 400 = 1.9337; total = 25 * 1.9337 / 7.5 = 6.4458 s; /12 = 537.1 ms -> 550
    let (step, scale) = get_calibration_step_size(400.0, 3.75, 1, 0.5, 12, 0.0, 25);
    approx(scale, 1.93373, 1e-4);
    assert_eq!(step, 550);
}

#[test]
fn step_size_grows_with_declination_but_is_capped_by_min_steps() {
    // at dec 40: 537.1 / cos(40) = 701.2 -> 750
    assert_eq!(
        get_calibration_step_size(400.0, 3.75, 1, 0.5, 12, 40.0, 25).0,
        750
    );

    // at dec 60: 1074 > max pulse (total / MIN_STEPS = 1074.3) -> capped to 1074.3 -> 1100
    assert_eq!(
        get_calibration_step_size(400.0, 3.75, 1, 0.5, 12, 60.0, 25).0,
        1100
    );

    // at dec 80 the cap applies: 6445.8 / 6 = 1074.3 -> 1100
    assert_eq!(
        get_calibration_step_size(400.0, 3.75, 1, 0.5, 12, 80.0, 25).0,
        1100
    );
}

#[test]
fn step_size_rounds_up_to_50_ms() {
    let mut speed = 0.1;
    while speed <= 2.0 {
        let (step, _) = get_calibration_step_size(500.0, 4.5, 1, speed, 12, 10.0, 25);
        assert_eq!(step % 50, 0);
        assert!(step > 0);
        speed += 0.05;
    }
}

#[test]
fn recommend_defaults_to_750_when_rate_unknown() {
    let o = GuideOptics::new(400.0, 3.75);
    let r = recommend(
        &o,
        Some(&MountSnapshot {
            is_connected: true,
            ..MountSnapshot::default()
        }),
        DEFAULT_STEPS,
        None,
    );
    assert_eq!(r.step_ms, 750);
    assert_eq!(r.distance_px, 25);
    assert!(!r.guide_speed_known);

    let r2 = recommend(
        &o,
        Some(&MountSnapshot {
            guide_rate_ra: Some(0.5),
            guide_rate_dec: Some(0.25),
            declination_deg: Some(-40.0),
            ..MountSnapshot::default()
        }),
        DEFAULT_STEPS,
        None,
    );
    assert!((r2.guide_speed - 0.5).abs() < f64::EPSILON); // larger of the two rates
    assert_eq!(r2.step_ms, 750); // |dec| used
    assert!(r2.guide_speed_known);
}

#[test]
fn guide_speed_from_mount_is_clamped_to_minimum() {
    let speed = |ra: Option<f64>, dec: Option<f64>| {
        guide_speed_from_mount(Some(&MountSnapshot {
            guide_rate_ra: ra,
            guide_rate_dec: dec,
            ..MountSnapshot::default()
        }))
    };
    assert_eq!(speed(Some(0.05), Some(0.02)), Some(0.10));
    assert_eq!(speed(None, Some(0.8)), Some(0.8));
    assert_eq!(guide_speed_from_mount(None), None);
}

fn previous() -> CalibrationData {
    CalibrationData {
        x_rate: 0.01,
        guide_rate_ra: Some(0.5),
        binning: 1,
        ..CalibrationData::default()
    }
}

#[test]
fn check_duration_does_nothing_on_first_calibration() {
    let check =
        check_calibration_duration(750, 25, &GuideOptics::new(400.0, 3.75), Some(0.5), None);
    assert!(!check.step_changed);
    assert!(!check.distance_changed);
    assert_eq!(check.step_ms, 750);
}

#[test]
fn check_duration_ignores_small_rate_change() {
    let prev = previous();
    let check = check_calibration_duration(
        750,
        25,
        &GuideOptics::new(400.0, 3.75),
        Some(0.52),
        Some(&prev),
    );
    assert!(!check.step_changed);
    assert_eq!(check.step_ms, 750);
}

#[test]
fn check_duration_recomputes_on_rate_change() {
    let prev = previous();
    let check = check_calibration_duration(
        750,
        25,
        &GuideOptics::new(400.0, 3.75),
        Some(1.0),
        Some(&prev),
    );
    assert!(check.step_changed);
    assert_eq!(check.reason, Some("mount guide speed"));

    // 25 * 1.9337 / 15 = 3.2229 s / 12 = 268.6 -> 300 (declination 0 as in PHD2)
    assert_eq!(check.step_ms, 300);
}

#[test]
fn check_duration_recomputes_distance_and_step_on_binning_change() {
    let prev = previous();
    let o = optics(2000.0, 2.9, 2);
    let check = check_calibration_duration(750, 67, &o, Some(0.5), Some(&prev));
    assert!(check.distance_changed);
    assert_eq!(check.distance_px, 34);
    assert_eq!(check.reason, Some("binning"));
    assert_eq!(
        check.step_ms,
        get_calibration_step_size(2000.0, 2.9, 2, 0.5, 12, 0.0, 34).0
    );

    // no mount rates: distance still updated, step unchanged
    let no_rates = check_calibration_duration(750, 67, &o, None, Some(&prev));
    assert_eq!(no_rates.distance_px, 34);
    assert!(!no_rates.step_changed);
}
