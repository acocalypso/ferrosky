// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/MountTransformTests.cs

//! Port of `Calibration/MountTransformTests.cs`.

mod support;

use ferrosky_guide_engine::calibration::CalibrationData;
use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::pulse_command::PulseCommand;
use support::kinematic_mount::{self as km, KinematicMount};

fn approx(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

fn round_trip_and_axes(x_deg: f64, y_deg: f64) {
    let t = MountTransform::new(
        MountTransform::radians(x_deg),
        MountTransform::radians(y_deg),
        0.004,
        0.003,
    );

    // camera vector along the RA axis -> pure mount X, along the Dec axis -> pure mount Y
    let ra = t.camera_to_mount(GuidePoint::new(
        10.0 * t.x_angle.cos(),
        10.0 * t.x_angle.sin(),
    ));
    approx(ra.x, 10.0, 1e-9);
    approx(ra.y, 0.0, 1e-9);
    let dec = t.camera_to_mount(GuidePoint::new(
        5.0 * t.y_angle.cos(),
        5.0 * t.y_angle.sin(),
    ));
    approx(dec.x, 0.0, 1e-9);
    approx(dec.y, 5.0, 1e-9);

    let mut a: f64 = -3.0;
    while a < 3.0 {
        let cam = GuidePoint::new(3.0 * a.cos(), 3.0 * a.sin() - 1.2);
        let back = t.mount_to_camera(t.camera_to_mount(cam));
        approx(back.x, cam.x, 1e-9);
        approx(back.y, cam.y, 1e-9);
        a += 0.7;
    }
}

#[test]
fn round_trip_and_axes_all_geometries() {
    // C# test cases Normal_x{x} and Mirrored_x{x} for x = -180, -135, ..., 135
    let mut i = -12;
    while i < 12 {
        let x = f64::from(i) * 15.0;
        round_trip_and_axes(x, x + 90.0);
        round_trip_and_axes(x, x - 90.0);
        i += 3;
    }
}

#[test]
fn non_orthogonal_axes_project_like_phd2() {
    // yAngleError = -5 deg; PHD2 computes y = hyp * sin(theta - (xAngle + yAngleError)),
    // faithfully reproduced
    let t = MountTransform::new(0.0, MountTransform::radians(95.0), 0.004, 0.004);
    approx(t.y_angle_error, MountTransform::radians(-5.0), 1e-12);
    let m = t.camera_to_mount(GuidePoint::new(
        MountTransform::radians(95.0).cos(),
        MountTransform::radians(95.0).sin(),
    ));
    approx(m.y, MountTransform::radians(100.0).sin(), 1e-9);
    approx(m.x, MountTransform::radians(95.0).cos(), 1e-9);
}

#[test]
fn invalid_input_gives_invalid_output() {
    let t = MountTransform::new(0.0, std::f64::consts::PI / 2.0, 1.0, 1.0);
    assert!(!t.camera_to_mount(GuidePoint::INVALID).is_valid);
    assert!(!t.mount_to_camera(GuidePoint::INVALID).is_valid);
}

#[test]
fn pulses_use_phd2_directions_and_rounding() {
    let cal = CalibrationData {
        x_angle: 0.0,
        y_angle: std::f64::consts::PI / 2.0,
        x_rate: 0.004,
        y_rate: 0.002,
        ..CalibrationData::default()
    };
    let t = MountTransform::from_calibration(&cal, None);
    assert_eq!(
        t.ra_pulse(1.0),
        PulseCommand::new(GuideDirection::West, 250)
    );
    assert_eq!(
        t.ra_pulse(-1.0),
        PulseCommand::new(GuideDirection::East, 250)
    );
    assert_eq!(
        t.dec_pulse(0.5),
        PulseCommand::new(GuideDirection::South, 250)
    );
    assert_eq!(
        t.dec_pulse(-0.5),
        PulseCommand::new(GuideDirection::North, 250)
    );
    assert_eq!(MountTransform::pulse_ms(0.001, 0.004), 0);
    assert_eq!(MountTransform::pulse_ms(0.0019, 0.001), 2); // ROUND = floor(x + 0.5)
    assert_eq!(MountTransform::pulse_ms(1.0, 0.0), 0);
    approx(MountTransform::pulse_distance_px(250, 0.004), 1.0, 1e-12);

    assert_eq!(
        MountTransform::from_calibration(&cal, Some(0.002))
            .ra_pulse(1.0)
            .duration_ms,
        500
    );
}

#[test]
fn corrections_move_star_back_in_kinematic_model() {
    // pulses derived from the transform must reduce the offset in the kinematic model for any
    // geometry
    for (e, n) in [
        (30.0, 120.0),
        (30.0, -60.0),
        (-150.0, -60.0),
        (200.0, 110.0),
    ] {
        let mut m = KinematicMount {
            east_angle_deg: e,
            north_angle_deg: n,
            ..KinematicMount::default()
        };
        let (_, updates) = km::run(&mut m);
        let result = updates
            .last()
            .and_then(|u| u.result.as_ref())
            .expect("result");
        let t = MountTransform::from_calibration(result, None);
        let lock_pos = m.position;
        m.position = GuidePoint::new(lock_pos.x + 4.0, lock_pos.y - 3.0);

        let mount = t.camera_to_mount(m.position - lock_pos);
        m.apply(t.ra_pulse(mount.x));
        m.apply(t.dec_pulse(mount.y));
        assert!(m.position.distance_to(lock_pos) < 0.01, "geometry {e}/{n}");
    }
}

#[test]
fn norm_angle_range() {
    use std::f64::consts::PI;
    approx(MountTransform::norm_angle(PI), -PI, 1e-12);
    approx(MountTransform::norm_angle(3.0 * PI / 2.0), -PI / 2.0, 1e-12);
    approx(MountTransform::norm_angle(-PI), -PI, 1e-12);
    approx(
        MountTransform::orthogonality_error_degrees(0.0, MountTransform::radians(-80.0)),
        10.0,
        1e-9,
    );
}
