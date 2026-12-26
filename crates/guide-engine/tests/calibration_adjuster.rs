// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/CalibrationAdjusterTests.cs

//! Port of `Calibration/CalibrationAdjusterTests.cs`.

#![allow(
    clippy::assert_is_empty,
    reason = "plain assert! on is_empty reads better in ported tests"
)]

mod support;

use std::f64::consts::PI;

use ferrosky_guide_engine::calibration::adjuster::{
    CalibrationAdjustment, CalibrationAlertType, RotatorGuideCamera, RotatorTurn, ScopePointing,
    adjust_for_scope_pointing, invert_dec,
};
use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::calibration::{CalibrationData, GuideParity};
use ferrosky_guide_engine::core::directions::PierSide;
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::hardware::MountSnapshot;
use support::kinematic_mount::{self as km, KinematicMount, angle_diff_deg};

fn approx(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

fn rad(d: f64) -> f64 {
    MountTransform::radians(d)
}

fn cal() -> CalibrationData {
    CalibrationData {
        x_angle: rad(30.0),
        y_angle: rad(120.0),
        x_rate: 0.004,
        y_rate: 0.005,
        declination: Some(rad(10.0)),
        pier_side: PierSide::East,
        binning: 1,
        ra_guide_parity: GuideParity::Even,
        dec_guide_parity: GuideParity::Even,
        guide_rate_ra: Some(0.5),
        guide_rate_dec: Some(0.5),
        pixel_scale: 2.0,
        pixel_size_um: 3.8,
        focal_length_mm: 391.9,
        ..CalibrationData::default()
    }
}

/// `Pointing(dec, side, rot, bin, decFlip, rate, turns)` of the C# fixture.
struct P {
    dec: f64,
    side: PierSide,
    rot: Option<f64>,
    bin: i32,
    dec_flip: bool,
    rate: f64,
    turns: RotatorGuideCamera,
}

impl P {
    fn new() -> Self {
        Self {
            dec: 10.0,
            side: PierSide::East,
            rot: None,
            bin: 1,
            dec_flip: false,
            rate: 0.5,
            turns: RotatorGuideCamera::Yes,
        }
    }

    fn build(&self) -> ScopePointing {
        let mut p = ScopePointing::new(MountSnapshot {
            is_connected: true,
            declination_deg: Some(self.dec),
            pier_side: self.side,
            guide_rate_ra: Some(self.rate),
            guide_rate_dec: Some(self.rate),
            ..MountSnapshot::default()
        });
        p.binning = self.bin;
        p.pixel_size_um = 3.8;
        p.rotator_angle_deg = self.rot;
        p.rotator_turns_guide_camera = self.turns;
        p.dec_flip_required = self.dec_flip;
        p
    }
}

fn adjust(c: &CalibrationData, p: &P) -> CalibrationAdjustment {
    adjust_for_scope_pointing(c, &p.build())
}

fn count(a: &CalibrationAdjustment, t: CalibrationAlertType) -> usize {
    a.alerts.iter().filter(|x| x.alert_type == t).count()
}

#[test]
fn unchanged_pointing_keeps_calibration() {
    let a = adjust(&cal(), &P::new());
    assert!(a.is_valid);
    assert!(!a.flipped);
    assert!(!a.dec_compensated);
    assert!(a.alerts.is_empty());
    assert_eq!(a.calibration, cal());
    assert!((a.effective_x_rate - 0.004).abs() < f64::EPSILON);
    assert!(!a.calibration_changed);
}

#[test]
fn flip_without_dec_flip() {
    let a = adjust(
        &cal(),
        &P {
            side: PierSide::West,
            ..P::new()
        },
    );
    assert!(a.flipped);
    assert!(angle_diff_deg(a.calibration.x_angle, rad(210.0)) < 1e-9);
    assert!(angle_diff_deg(a.calibration.y_angle, rad(120.0)) < 1e-9);
    assert_eq!(a.calibration.pier_side, PierSide::West);
    assert_eq!(a.calibration.dec_guide_parity, GuideParity::Odd);
    assert_eq!(a.calibration.ra_guide_parity, GuideParity::Even);
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(count(&a, CalibrationAlertType::Flipped), 1);
    assert!(a.calibration_changed);
}

#[test]
fn flip_with_dec_flip() {
    let a = adjust(
        &cal(),
        &P {
            side: PierSide::West,
            dec_flip: true,
            ..P::new()
        },
    );
    assert!(angle_diff_deg(a.calibration.x_angle, rad(210.0)) < 1e-9);
    assert!(angle_diff_deg(a.calibration.y_angle, rad(300.0)) < 1e-9);
    assert_eq!(a.calibration.dec_guide_parity, GuideParity::Even);
    assert!((-PI..=PI).contains(&a.calibration.x_angle));
    assert!((-PI..=PI).contains(&a.calibration.y_angle));
}

#[test]
fn flipped_calibration_guides_correctly_on_german_mount() {
    // A GEM after a meridian flip: the camera turns 180°, so the East vector rotates by 180°;
    // with Dec reversed by the flip (typical ASCOM/INDI behaviour) the North vector stays where
    // it was.
    let mut m = KinematicMount {
        east_angle_deg: 30.0,
        north_angle_deg: 120.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let c = updates.last().and_then(|u| u.result.clone()).expect("cal");

    let mut flipped = KinematicMount {
        east_angle_deg: 210.0,
        north_angle_deg: 120.0,
        pier_side: PierSide::West,
        ..KinematicMount::default()
    };
    let mut pointing = P {
        side: PierSide::West,
        ..P::new()
    }
    .build();
    pointing.mount = MountSnapshot {
        declination_deg: Some(0.0),
        ..flipped.snapshot()
    };
    let a = adjust_for_scope_pointing(&c, &pointing);
    let t = MountTransform::from_calibration(&a.effective(), None);
    let lock_pos = flipped.position;
    flipped.position = GuidePoint::new(lock_pos.x - 2.0, lock_pos.y + 3.0);
    let mnt = t.camera_to_mount(flipped.position - lock_pos);
    flipped.apply(t.ra_pulse(mnt.x));
    flipped.apply(t.dec_pulse(mnt.y));
    assert!(flipped.position.distance_to(lock_pos) < 0.01);
}

#[test]
fn declination_compensation() {
    let a = adjust(
        &cal(),
        &P {
            dec: 50.0,
            ..P::new()
        },
    );
    assert!(a.dec_compensated);
    approx(
        a.effective_x_rate,
        0.004 / rad(10.0).cos() * rad(50.0).cos(),
        1e-12,
    );
    assert!(
        (a.calibration.x_rate - 0.004).abs() < f64::EPSILON,
        "the dec-compensated rate is never persisted"
    );
    assert!((a.effective().x_rate - a.effective_x_rate).abs() < f64::EPSILON);
}

#[test]
fn declination_compensation_clamps_at_89() {
    let a = adjust(
        &cal(),
        &P {
            dec: 89.9,
            ..P::new()
        },
    );
    approx(
        a.effective_x_rate,
        0.004 / rad(10.0).cos() * rad(89.0).cos(),
        1e-12,
    );
}

#[test]
fn declination_compensation_skipped_above_limit() {
    let c = CalibrationData {
        declination: Some(rad(65.0)),
        ..cal()
    };
    let a = adjust(
        &c,
        &P {
            dec: 20.0,
            ..P::new()
        },
    );
    assert!(!a.dec_compensated);
    assert!((a.effective_x_rate - 0.004).abs() < f64::EPSILON);
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(
        count(&a, CalibrationAlertType::CalibrationTooFarFromEquator),
        1
    );

    // disabled: no alert, no compensation
    let mut p = P {
        dec: 50.0,
        ..P::new()
    }
    .build();
    p.dec_compensation_enabled = false;
    let b = adjust_for_scope_pointing(&cal(), &p);
    assert!(!b.dec_compensated);
    assert!(b.alerts.is_empty());

    // unknown declination
    let c2 = CalibrationData {
        declination: None,
        ..cal()
    };
    let c = adjust(
        &c2,
        &P {
            dec: 50.0,
            ..P::new()
        },
    );
    assert!(!c.dec_compensated);
}

#[test]
fn binning_change_rescales_rates() {
    let a = adjust(&cal(), &P { bin: 2, ..P::new() });
    assert!(a.is_valid);
    assert_eq!(a.calibration.binning, 2);
    approx(a.calibration.x_rate, 0.002, 1e-12);
    approx(a.calibration.y_rate, 0.0025, 1e-12);
    approx(a.calibration.pixel_scale, 4.0, 1e-12);
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(count(&a, CalibrationAlertType::BinningChanged), 1);

    let c = CalibrationData {
        binning: 2,
        ..cal()
    };
    let b = adjust(&c, &P::new());
    approx(b.calibration.x_rate, 0.008, 1e-12);
}

#[test]
fn pixel_size_change_invalidates() {
    let mut p = P::new().build();
    p.pixel_size_um = 5.2;
    let a = adjust_for_scope_pointing(&cal(), &p);
    assert!(!a.is_valid);
    assert!(count(&a, CalibrationAlertType::PixelSizeChanged) >= 1);

    p.pixel_size_um = 4.5;
    assert!(adjust_for_scope_pointing(&cal(), &p).is_valid);
}

#[test]
fn guide_speed_change_alerts() {
    let a = adjust(
        &cal(),
        &P {
            rate: 0.75,
            ..P::new()
        },
    );
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(count(&a, CalibrationAlertType::GuideSpeedChanged), 1);
    assert!(
        adjust(
            &cal(),
            &P {
                rate: 0.52,
                ..P::new()
            }
        )
        .alerts
        .is_empty()
    );
    let mut p = P {
        rate: 0.75,
        ..P::new()
    }
    .build();
    p.can_report_position = false;
    assert!(adjust_for_scope_pointing(&cal(), &p).alerts.is_empty());
}

#[test]
fn missing_pier_side_alerts() {
    let c = CalibrationData {
        pier_side: PierSide::Unknown,
        ..cal()
    };
    let a = adjust(
        &c,
        &P {
            side: PierSide::West,
            ..P::new()
        },
    );
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(count(&a, CalibrationAlertType::NoPierSideInformation), 1);
    assert!(!a.flipped);
}

fn cal_rot(deg: f64) -> CalibrationData {
    CalibrationData {
        rotator_angle_deg: Some(deg),
        ..cal()
    }
}

#[test]
fn rotator_delta_rotates_angles() {
    let a = adjust(
        &cal_rot(10.0),
        &P {
            rot: Some(40.0),
            ..P::new()
        },
    );
    assert!(angle_diff_deg(a.calibration.x_angle, rad(0.0)) < 1e-9);
    assert!(angle_diff_deg(a.calibration.y_angle, rad(90.0)) < 1e-9);
    assert_eq!(a.calibration.rotator_angle_deg, Some(40.0));
    assert!(a.calibration_changed);
    assert_eq!(
        a.rotator_turn,
        Some(RotatorTurn {
            from_deg: 10.0,
            to_deg: 40.0,
            calibration_turn_deg: -30.0
        })
    );
    assert!(
        a.alerts.iter().all(|x| !x.show_to_user),
        "the guider tells the user, together with the new guide star"
    );

    // tiny delta ignored
    let tiny = adjust(
        &cal_rot(10.0),
        &P {
            rot: Some(10.04),
            ..P::new()
        },
    );
    assert!((tiny.calibration.x_angle - cal().x_angle).abs() < f64::EPSILON);
    assert!(tiny.rotator_turn.is_none());
}

#[test]
fn reversed_rotator_turns_the_calibration_the_other_way() {
    let a = adjust(
        &cal_rot(10.0),
        &P {
            rot: Some(40.0),
            turns: RotatorGuideCamera::Reversed,
            ..P::new()
        },
    );

    assert!(angle_diff_deg(a.calibration.x_angle, rad(60.0)) < 1e-9);
    assert!(angle_diff_deg(a.calibration.y_angle, rad(150.0)) < 1e-9);
    assert_eq!(a.calibration.rotator_angle_deg, Some(40.0));
}

#[test]
fn rotator_delta_takes_the_shorter_way_around_zero() {
    // the mechanical angle wraps: 350° to 10° is a move of +20°, not -340°
    let a = adjust(
        &cal_rot(350.0),
        &P {
            rot: Some(10.0),
            ..P::new()
        },
    );

    assert!(angle_diff_deg(a.calibration.x_angle, rad(10.0)) < 1e-9);
    approx(
        a.rotator_turn.expect("turn").calibration_turn_deg,
        -20.0,
        1e-9,
    );
}

#[test]
fn rotator_that_does_not_turn_the_guide_camera_keeps_the_angles_and_follows_the_rotator() {
    let a = adjust(
        &cal_rot(10.0),
        &P {
            rot: Some(40.0),
            turns: RotatorGuideCamera::No,
            ..P::new()
        },
    );

    assert!((a.calibration.x_angle - cal().x_angle).abs() < f64::EPSILON);
    assert!((a.calibration.y_angle - cal().y_angle).abs() < f64::EPSILON);
    assert_eq!(
        a.calibration.rotator_angle_deg,
        Some(40.0),
        "saying later that the guide camera turns starts from where the rotator is"
    );
    assert!(a.calibration_changed);
    assert!(a.rotator_turn.is_none());
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(
        a.alerts[0].alert_type,
        CalibrationAlertType::RotatorFollowed
    );
    assert!(!a.alerts[0].show_to_user);
}

#[test]
fn rotator_jitter_leaves_a_calibration_that_does_not_turn_alone() {
    // within the tolerance the calibration is not changed, so it is not stored again at every
    // start
    let a = adjust(
        &cal_rot(10.0),
        &P {
            rot: Some(10.04),
            turns: RotatorGuideCamera::No,
            ..P::new()
        },
    );

    assert_eq!(a.calibration, cal_rot(10.0));
    assert!(!a.calibration_changed);
    assert!(a.alerts.is_empty());

    // also across 0°
    let wrap = adjust(
        &cal_rot(359.98),
        &P {
            rot: Some(0.02),
            turns: RotatorGuideCamera::No,
            ..P::new()
        },
    );
    assert!(!wrap.calibration_changed);
}

#[test]
fn calibration_without_rotator_angle_takes_the_current_one() {
    // Deviation from PHD2, which asks for a new calibration. When the rotator turns the guide
    // camera, a turn since the calibration is not known, so the user is told
    for (turns, shown) in [
        (RotatorGuideCamera::No, false),
        (RotatorGuideCamera::Yes, true),
        (RotatorGuideCamera::Reversed, true),
    ] {
        let a = adjust(
            &cal(),
            &P {
                rot: Some(40.0),
                turns,
                ..P::new()
            },
        );

        assert!(a.is_valid);
        assert!((a.calibration.x_angle - cal().x_angle).abs() < f64::EPSILON);
        assert_eq!(a.calibration.rotator_angle_deg, Some(40.0));
        assert!(a.calibration_changed);
        assert!(a.rotator_turn.is_none());
        assert_eq!(a.alerts.len(), 1);
        let alert = &a.alerts[0];
        assert_eq!(
            alert.alert_type,
            CalibrationAlertType::RotatorPositionUnknown
        );
        assert_eq!(alert.show_to_user, shown);
        assert_eq!(alert.message.contains("Calibrate again"), shown);
    }
}

#[test]
fn calibration_without_rotator_angle_and_no_rotator_stays_without() {
    let a = adjust(&cal(), &P::new());

    assert_eq!(a.calibration.rotator_angle_deg, None);
    assert!(!a.calibration_changed);
    assert!(a.alerts.is_empty());
}

#[test]
fn flip_and_half_a_turn_of_the_rotator_add_up() {
    // after a meridian flip the rotator turned by 180° (e.g. NINA's "rotate image after flip"):
    // the flip turns RA by 180°, the rotator both angles by 180°
    let a = adjust(
        &cal_rot(0.0),
        &P {
            side: PierSide::West,
            rot: Some(180.0),
            ..P::new()
        },
    );

    assert!(a.flipped);
    approx(
        a.rotator_turn.expect("turn").calibration_turn_deg.abs(),
        180.0,
        1e-9,
    );
    assert!(angle_diff_deg(a.calibration.x_angle, rad(30.0)) < 1e-9);
    assert!(angle_diff_deg(a.calibration.y_angle, rad(300.0)) < 1e-9);
    assert_eq!(a.calibration.rotator_angle_deg, Some(180.0));
}

#[test]
fn no_rotator_leaves_the_calibration_alone() {
    let a = adjust(&cal_rot(10.0), &P::new());

    assert_eq!(a.calibration, cal_rot(10.0));
    assert!(!a.calibration_changed);
    assert!(a.alerts.is_empty());
}

#[test]
fn invert_dec_flips_y_angle_and_parity() {
    let inv = invert_dec(&cal());
    assert!(angle_diff_deg(inv.y_angle, rad(300.0)) < 1e-9);
    assert!((inv.x_angle - cal().x_angle).abs() < f64::EPSILON);
    assert_eq!(inv.dec_guide_parity, GuideParity::Odd);
}
