// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/CalibrationProcessTests.cs

//! Port of `Calibration/CalibrationProcessTests.cs`.

#![allow(
    clippy::assert_is_empty,
    reason = "plain assert! on is_empty reads better in ported tests"
)]

mod support;

use std::f64::consts::PI;

use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelBacklash;
use ferrosky_guide_engine::calibration::calibration_process::{
    CalibrationErrorCode, CalibrationProcess, CalibrationProcessError, CalibrationSettings,
    CalibrationState, CalibrationStepInfo, CalibrationUpdate, MAX_NUDGES, NUDGE_TOLERANCE,
};
use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::calibration::{CalibrationData, CalibrationIssueType, GuideParity};
use ferrosky_guide_engine::core::directions::{DecGuideMode, GuideDirection, PierSide};
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::pulse_command::PulseCommand;
use support::kinematic_mount::{
    self as km, FixedClock, KinematicMount, RunOptions, angle_diff_deg,
};

fn approx(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

fn result_of(updates: &[CalibrationUpdate]) -> CalibrationData {
    updates
        .last()
        .and_then(|u| u.result.clone())
        .expect("completed calibration")
}

fn with_settings(settings: CalibrationSettings) -> RunOptions<'static> {
    RunOptions {
        settings,
        ..RunOptions::default()
    }
}

fn msgs(updates: &[CalibrationUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|u| u.status.as_ref().and_then(|s| s.message.clone()))
        .collect()
}

fn recovers_angles_and_rates(east: f64, north: f64) {
    let mut m = KinematicMount {
        east_angle_deg: east,
        north_angle_deg: north,
        ..KinematicMount::default()
    };
    let (p, updates) = km::run(&mut m);

    let last = updates.last().expect("updates");
    assert_eq!(last.state, CalibrationState::Complete);
    let cal = last.result.clone().expect("result");
    assert!(angle_diff_deg(cal.x_angle, m.east_angle()) < 0.01);
    assert!(angle_diff_deg(cal.y_angle, m.north_angle()) < 0.01);
    approx(cal.x_rate, m.ra_rate_px_per_ms(), 1e-9);
    approx(cal.y_rate, m.dec_rate_px_per_ms(), 1e-9);
    assert!(cal.is_valid());
    assert!(cal.has_dec_calibration());
    assert_eq!(cal.ra_guide_parity, GuideParity::Even);
    assert_eq!(cal.dec_guide_parity, GuideParity::Even);
    assert_eq!(cal.ra_step_count, 9); // 2.8125 px per 750 ms step, 25 px distance
    assert_eq!(cal.dec_step_count, 9);
    assert_eq!(p.result(), Some(&cal));
    assert!(last.sanity.as_ref().expect("sanity").passed());
}

#[test]
fn recovers_angles_and_rates_30_120() {
    recovers_angles_and_rates(30.0, 120.0);
}

#[test]
fn recovers_angles_and_rates_0_90() {
    recovers_angles_and_rates(0.0, 90.0);
}

#[test]
fn recovers_angles_and_rates_minus100_minus10() {
    recovers_angles_and_rates(-100.0, -10.0);
}

#[test]
fn recovers_angles_and_rates_170_minus100() {
    recovers_angles_and_rates(170.0, -100.0);
}

#[test]
fn recovers_angles_and_rates_mirrored_image() {
    // mirrored image (north = east - 90)
    recovers_angles_and_rates(45.0, -45.0);
}

#[test]
fn completed_calibration_carries_pointing_and_equipment() {
    let mut m = KinematicMount {
        declination_deg: 20.0,
        pier_side: PierSide::West,
        rotator_angle_deg: Some(12.5),
        guide_rate_ra: 0.5,
        guide_rate_dec: 0.4,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);

    let dec = cal.declination.expect("declination");
    approx(MountTransform::degrees(dec), 20.0, 0.1);
    assert_eq!(cal.pier_side, PierSide::West);
    assert_eq!(cal.rotator_angle_deg, Some(12.5));
    assert_eq!(cal.binning, 1);
    assert_eq!(cal.guide_rate_ra, Some(0.5));
    assert_eq!(cal.guide_rate_dec, Some(0.4));
    approx(cal.pixel_scale, 2.0, 1e-9);
    assert!(cal.focal_length_mm > 0.0);
    assert!((cal.pixel_size_um - 3.8).abs() < f64::EPSILON);
    assert_eq!(cal.calibration_step_ms, 750);
    assert_eq!(cal.calibration_distance_px, 25);
    assert_eq!(cal.timestamp, FixedClock::utc_now());
    assert!(!cal.ra_steps.is_empty());
    assert!(!cal.dec_steps.is_empty());
    assert_eq!(cal.dec_steps[0], GuidePoint::new(0.0, 0.0));
}

#[test]
fn completed_calibration_carries_every_step_position() {
    let mut m = KinematicMount {
        declination_deg: 10.0,
        dec_backlash_ms: 1500.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);

    let dirs: Vec<&str> = cal.points.iter().map(|p| p.direction.as_str()).collect();
    assert_eq!(dirs[0], "Start");
    // dirs contains the sequence in order (ContainInOrder)
    let mut it = dirs.iter();
    for want in ["Start", "West", "East", "Backlash", "North", "South"] {
        assert!(it.any(|d| *d == want), "missing {want} in order: {dirs:?}");
    }
    // PHD2 also logs the West step that reaches the distance limit
    assert!(
        dirs.iter().filter(|d| **d == "West").count()
            >= usize::try_from(cal.ra_step_count).expect("count")
    );
    let start = &cal.points[0];
    let last_west = cal
        .points
        .iter()
        .rev()
        .find(|p| p.direction == "West")
        .expect("west point");
    assert!(
        ((last_west.x - start.x).powi(2) + (last_west.y - start.y).powi(2)).sqrt()
            >= f64::from(cal.calibration_distance_px)
    );
    for (i, a) in cal.points.iter().enumerate() {
        for b in &cal.points[i + 1..] {
            assert_ne!(a, b, "points are unique");
        }
    }
}

#[test]
fn the_dec_return_records_how_the_backlash_is_taken_up() {
    let mut mount = KinematicMount {
        declination_deg: 10.0,
        dec_backlash_ms: 1500.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut mount);
    let calibration = result_of(&updates);
    assert!(calibration.dec_take_up.len() >= 3);
    assert!(
        calibration
            .dec_take_up
            .windows(2)
            .all(|pair| pair[0].pulse_ms <= pair[1].pulse_ms)
    );
    for point in &calibration.dec_take_up {
        approx(
            point.moved_px,
            (point.pulse_ms - 1500.0).max(0.0) * mount.dec_rate_px_per_ms(),
            1e-6,
        );
    }
    let mut play = PlayModelBacklash::with_prior(0.0);
    assert!(play.seed_from_calibration(&calibration.dec_take_up, calibration.y_rate));
    approx(play.prior_full_reversal_ms(), 1500.0, 100.0);
}

#[test]
fn without_backlash_the_dec_return_moves_from_the_first_pulse() {
    let mut m = KinematicMount {
        declination_deg: 10.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);

    assert!(!cal.dec_take_up.is_empty());
    approx(
        cal.dec_take_up[0].moved_px,
        cal.dec_take_up[0].pulse_ms * m.dec_rate_px_per_ms(),
        1e-6,
    );
}

#[test]
fn odd_parities_from_mount_coordinates() {
    let mut m = KinematicMount {
        odd_ra_parity: true,
        odd_dec_parity: true,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);
    assert_eq!(cal.ra_guide_parity, GuideParity::Odd);
    assert_eq!(cal.dec_guide_parity, GuideParity::Odd);
}

#[test]
fn unknown_coordinates_give_unknown_parity() {
    let mut m = KinematicMount {
        report_coordinates: false,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);
    assert_eq!(cal.ra_guide_parity, GuideParity::Unknown);
    assert_eq!(cal.dec_guide_parity, GuideParity::Unknown);
    assert_eq!(cal.declination, None);
}

#[test]
fn ra_rate_scales_with_declination() {
    let mut m = KinematicMount {
        declination_deg: 60.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);
    approx(cal.x_rate, m.ra_rate_px_per_ms(), 1e-9);
    approx(cal.x_rate / cal.y_rate, 0.5, 1e-6);
    assert!(
        updates
            .last()
            .expect("u")
            .sanity
            .as_ref()
            .expect("s")
            .passed()
    );
}

#[test]
fn noisy_star_still_within_tolerance() {
    let mut m = KinematicMount {
        noise_px: 0.15,
        east_angle_deg: 63.0,
        north_angle_deg: 153.0,
        ..KinematicMount::default()
    };
    m.set_seed(42);
    let (_, updates) = km::run(&mut m);
    let cal = result_of(&updates);
    assert!(angle_diff_deg(cal.x_angle, m.east_angle()) < 1.5);
    assert!(angle_diff_deg(cal.y_angle, m.north_angle()) < 1.5);
    approx(
        cal.x_rate,
        m.ra_rate_px_per_ms(),
        m.ra_rate_px_per_ms() * 0.05,
    );
    approx(
        cal.y_rate,
        m.dec_rate_px_per_ms(),
        m.dec_rate_px_per_ms() * 0.05,
    );
}

#[test]
fn non_orthogonal_axes_are_measured() {
    let mut m = KinematicMount {
        east_angle_deg: 10.0,
        north_angle_deg: 105.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    approx(result_of(&updates).orthogonality_error_deg(), 5.0, 0.01);
}

#[test]
fn assume_orthogonal_forces_perpendicular_dec_axis() {
    let mut m = KinematicMount {
        east_angle_deg: 10.0,
        north_angle_deg: 105.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run_with(
        &mut m,
        with_settings(CalibrationSettings {
            assume_orthogonal: true,
            ..CalibrationSettings::default()
        }),
    );
    let cal = result_of(&updates);
    assert!(angle_diff_deg(cal.y_angle, MountTransform::radians(100.0)) < 1e-9);
    assert!(cal.orthogonality_error_deg() < 1e-9);

    // yRate is the projection of the measured north move onto the forced axis: cos(5°) of the
    // true rate
    approx(
        cal.y_rate,
        m.dec_rate_px_per_ms() * MountTransform::radians(5.0).cos(),
        1e-6,
    );
}

#[test]
fn dec_backlash_is_cleared_before_measuring_dec() {
    let mut m = KinematicMount {
        dec_backlash_ms: 3000.0,
        ..KinematicMount::default()
    };
    let (p, updates) = km::run(&mut m);
    let cal = result_of(&updates);

    approx(cal.y_rate, m.dec_rate_px_per_ms(), 1e-9);
    assert!(angle_diff_deg(cal.y_angle, m.north_angle()) < 0.01);

    // 3000 ms backlash = 4 pulses without motion, then three accepted moves (the last one counts
    // as North step 1)
    let backlash = updates
        .iter()
        .flat_map(|u| u.logged_steps.iter())
        .filter(|s| s.direction == "Backlash")
        .count();
    assert_eq!(backlash, 1 + 4 + 3);
    assert!(msgs(&updates).contains(&"Clearing backlash step   7".to_string()));
    assert_eq!(
        usize::try_from(p.steps_issued()).expect("n"),
        m.pulses.len()
    );
}

#[test]
fn backlash_clearing_gives_up_but_proceeds_when_star_moved_at_least_3_px() {
    // 0.1 px per step: 3 consistent moves of >= 1.69 px never happen; after
    // max(8, 60000/750)=80 pulses the star moved 8 px
    let mut m = KinematicMount {
        guide_rate_dec: 0.5 * 0.1 / 2.8125,
        report_guide_rates: false,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let last = updates.last().expect("u");

    assert_eq!(
        msgs(&updates)
            .iter()
            .filter(|s| s.starts_with("Clearing backlash"))
            .count(),
        80
    );
    assert_eq!(
        updates
            .iter()
            .flat_map(|u| u.logged_steps.iter())
            .filter(|s| s.direction == "Backlash")
            .count(),
        81
    );

    // then the North leg fails after MAX_CALIBRATION_STEPS
    assert_eq!(last.state, CalibrationState::Failed);
    assert_eq!(last.error_code, CalibrationErrorCode::DecStarDidNotMove);
    assert_eq!(
        last.failure_reason.as_deref(),
        Some("DEC Calibration Failed: star did not move enough")
    );
}

#[test]
fn backlash_clearing_fails_when_dec_does_not_move() {
    let mut m = KinematicMount {
        dec_efficiency: 0.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let last = updates.last().expect("u");
    assert_eq!(last.state, CalibrationState::Failed);
    assert_eq!(
        last.error_code,
        CalibrationErrorCode::BacklashClearingFailed
    );
    assert_eq!(
        last.failure_reason.as_deref(),
        Some("Backlash Clearing Failed: star did not move enough")
    );
    assert_eq!(
        m.pulses
            .iter()
            .filter(|p| p.direction == GuideDirection::North)
            .count(),
        80
    );
}

#[test]
fn ra_fails_after_max_steps_when_star_does_not_move() {
    let mut m = KinematicMount {
        west_efficiency: 0.0,
        ..KinematicMount::default()
    };
    let (mut p, updates) = km::run(&mut m);
    let last = updates.last().expect("u");
    assert_eq!(last.state, CalibrationState::Failed);
    assert!(last.is_failed());
    assert_eq!(last.error_code, CalibrationErrorCode::RaStarDidNotMove);
    assert_eq!(
        last.failure_reason.as_deref(),
        Some("RA Calibration Failed: star did not move enough")
    );
    assert!(last.pulses.is_empty());

    // PHD2: if (m_calibrationSteps++ > MAX_CALIBRATION_STEPS) -> 61 pulses, failure on the 62nd
    // frame
    assert_eq!(m.pulses.len(), 61);
    assert!(
        m.pulses
            .iter()
            .all(|x| x.direction == GuideDirection::West && x.duration_ms == 750)
    );
    assert_eq!(p.state(), CalibrationState::Failed);
    let pos = m.observe();
    let snap = m.snapshot();
    assert!(matches!(
        p.update(pos, &snap),
        Err(CalibrationProcessError::NotRunning(_))
    ));
}

#[test]
fn lost_star_frames_are_skipped() {
    let mut reference = KinematicMount::default();
    let (_, ref_updates) = km::run(&mut reference);

    let mut m = KinematicMount::default();
    let lost = |f: i32| f % 3 == 1;
    let (_, updates) = km::run_with(
        &mut m,
        RunOptions {
            lost_frame: Some(&lost),
            ..RunOptions::default()
        },
    );

    let lost_updates: Vec<_> = updates.iter().filter(|u| u.star_lost).collect();
    assert!(!lost_updates.is_empty());
    assert!(
        lost_updates
            .iter()
            .all(|u| u.pulses.is_empty() && u.logged_steps.is_empty())
    );
    assert_eq!(
        updates.last().expect("u").result,
        ref_updates.last().expect("u").result
    );
    assert_eq!(m.pulses, reference.pulses);
}

#[test]
fn begin_fails_without_valid_position() {
    let mut m = KinematicMount::default();
    let mut p = CalibrationProcess::new(CalibrationSettings::default(), km::context(&m, None, 1));
    let snap = m.snapshot();
    let u = p.begin(GuidePoint::INVALID, &snap).expect("begin");
    assert!(u.is_failed());
    assert_eq!(u.error_code, CalibrationErrorCode::InvalidLockPosition);
}

#[test]
fn dec_off_calibrates_ra_only() {
    let mut m = KinematicMount::default();
    let (_, updates) = km::run_with(
        &mut m,
        with_settings(CalibrationSettings {
            dec_guide_mode: DecGuideMode::Off,
            ..CalibrationSettings::default()
        }),
    );
    let cal = result_of(&updates);

    assert!(
        m.pulses
            .iter()
            .all(|x| x.direction == GuideDirection::West || x.direction == GuideDirection::East)
    );
    assert!(!cal.has_dec_calibration());
    assert!(cal.y_rate.abs() < f64::EPSILON);
    assert_eq!(cal.dec_step_count, 0);
    assert_eq!(cal.dec_guide_parity, GuideParity::Unknown);
    assert!(angle_diff_deg(cal.y_angle, m.east_angle() + PI / 2.0) < 1e-9);
    assert!(cal.is_valid());

    // PHD2 finishes an RA-only calibration on the frame after the East leg
    let n = updates.len();
    assert_eq!(updates[n - 2].state, CalibrationState::Complete);
    assert!(updates[n - 2].result.is_none());
    assert!(updates[n - 1].sanity.as_ref().expect("s").passed());
}

#[test]
fn fast_recenter_uses_larger_east_and_south_pulses() {
    let mut m = KinematicMount::default();
    km::run(&mut m);

    // recenter = floor(15 / 0.00375) = 4000 ms, clamped to max 2500 ms; 9 x 750 = 6750 ms ->
    // 2500, 2500, 1750
    let east: Vec<i32> = m
        .pulses
        .iter()
        .filter(|x| x.direction == GuideDirection::East)
        .map(|x| x.duration_ms)
        .collect();
    assert_eq!(east, vec![2500, 2500, 1750]);

    // south: floor(0.8 * 15 / 0.00375) = 3200 -> 2500; 9 north steps -> 2500, 2500, 1750
    let south: Vec<i32> = m
        .pulses
        .iter()
        .filter(|x| x.direction == GuideDirection::South)
        .take(3)
        .map(|x| x.duration_ms)
        .collect();
    assert_eq!(south, vec![2500, 2500, 1750]);

    let mut slow = KinematicMount::default();
    km::run_with(
        &mut slow,
        with_settings(CalibrationSettings {
            fast_recenter: false,
            ..CalibrationSettings::default()
        }),
    );
    let slow_east: Vec<&PulseCommand> = slow
        .pulses
        .iter()
        .filter(|x| x.direction == GuideDirection::East)
        .collect();
    assert_eq!(slow_east.len(), 9);
    assert!(slow_east.iter().all(|x| x.duration_ms == 750));
}

#[test]
fn fast_recenter_never_shorter_than_calibration_step() {
    // fast: 0.03 px/ms
    let mut m = KinematicMount {
        guide_rate_ra: 2.0,
        guide_rate_dec: 2.0,
        pixel_scale: 1.0,
        ..KinematicMount::default()
    };
    km::run_with(
        &mut m,
        with_settings(CalibrationSettings {
            step_ms: 750,
            max_move_pixels: 15,
            ..CalibrationSettings::default()
        }),
    );

    // floor(15 / 0.03) = 500 < 750 -> 750
    assert!(
        m.pulses
            .iter()
            .filter(|x| x.direction == GuideDirection::East)
            .all(|x| x.duration_ms == 750)
    );
}

#[test]
fn nudge_south_returns_star_near_starting_point() {
    let mut m = KinematicMount {
        east_angle_deg: 20.0,
        north_angle_deg: 110.0,
        ..KinematicMount::default()
    };
    let start = m.position;
    let (_, updates) = km::run(&mut m);

    assert!(updates.iter().any(|u| {
        u.status
            .as_ref()
            .is_some_and(|s| s.direction == "NudgeSouth")
    }));
    assert!(m.position.distance_to(start) <= NUDGE_TOLERANCE + 0.01);
    assert!(msgs(&updates).contains(&"Nudge South   1".to_string()));
}

#[test]
fn nudges_are_limited_like_phd2() {
    // Large Dec backlash: south return pulses are partly absorbed so the star ends far north of
    // the start
    let mut m = KinematicMount {
        dec_backlash_ms: 2400.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);
    let nudges = updates
        .iter()
        .filter(|u| {
            u.status
                .as_ref()
                .is_some_and(|s| s.direction == "NudgeSouth")
        })
        .count();
    // PHD2 tests steps <= MAX_NUDGES before incrementing
    assert!(nudges <= usize::try_from(MAX_NUDGES + 1).expect("n"));
    assert!(
        m.pulses
            .iter()
            .filter(|x| x.direction == GuideDirection::South)
            .skip(3)
            .all(|x| x.duration_ms <= 750)
    );
    assert!(updates.last().expect("u").is_complete());
}

fn has_advisory(updates: &[CalibrationUpdate], code: &str) -> Option<bool> {
    updates
        .iter()
        .flat_map(|u| u.advisories.iter())
        .find(|a| a.code == code)
        .map(|a| a.show_to_user)
}

#[test]
fn st4_east_advisory_when_east_does_not_move() {
    let mut m = KinematicMount {
        east_efficiency: 0.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run_with(
        &mut m,
        with_settings(CalibrationSettings {
            is_st4: true,
            ..CalibrationSettings::default()
        }),
    );
    assert_eq!(has_advisory(&updates, "CAL_NO_EAST_MOVEMENT"), Some(true));

    let mut pulse_guided = KinematicMount {
        east_efficiency: 0.0,
        ..KinematicMount::default()
    };
    let (_, updates2) = km::run_with(
        &mut pulse_guided,
        with_settings(CalibrationSettings {
            is_st4: false,
            ..CalibrationSettings::default()
        }),
    );
    assert_eq!(has_advisory(&updates2, "CAL_NO_EAST_MOVEMENT"), None);

    let mut fine = KinematicMount::default();
    let (_, updates3) = km::run_with(
        &mut fine,
        with_settings(CalibrationSettings {
            is_st4: true,
            ..CalibrationSettings::default()
        }),
    );
    assert!(updates3.iter().all(|u| u.advisories.is_empty()));
}

#[test]
fn south_advisory_is_debug_only() {
    let mut m = KinematicMount {
        dec_backlash_ms: 6500.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run_with(
        &mut m,
        with_settings(CalibrationSettings {
            is_st4: true,
            ..CalibrationSettings::default()
        }),
    );
    let south: Vec<_> = updates
        .iter()
        .flat_map(|u| u.advisories.iter())
        .filter(|a| a.code == "CAL_LITTLE_SOUTH_MOVEMENT")
        .collect();
    assert_eq!(south.len(), 1);
    assert!(!south[0].show_to_user);
    assert!(south[0].message.contains("faulty guide cable"));
}

#[test]
fn step_info_matches_phd2_events() {
    let mut m = KinematicMount {
        east_angle_deg: 0.0,
        north_angle_deg: 90.0,
        ..KinematicMount::default()
    };
    let (_, updates) = km::run(&mut m);

    let first = &updates[1];
    assert_eq!(first.state, CalibrationState::GoWest);
    assert_eq!(
        first.pulses,
        vec![PulseCommand::new(GuideDirection::West, 750)]
    );
    assert_eq!(first.logged_steps.len(), 1);
    assert_eq!(
        first.logged_steps[0],
        CalibrationStepInfo::new("West", 0, 0.0, 0.0, GuidePoint::new(500.0, 400.0), 0.0)
    );
    let status = first.status.as_ref().expect("status");
    assert_eq!(status.direction, "West");
    assert_eq!(status.step_number, 0); // PHD2 builds the step info before incrementing the step counter
    assert_eq!(status.message.as_deref(), Some("West step   1, dist= 0.0"));

    // second frame: star moved 2.8125 px west (-x), dx = start - current = +2.8125
    let second = updates[2].status.as_ref().expect("status");
    approx(second.dx, 2.8125, 1e-9);
    approx(second.dy, 0.0, 1e-9);
    approx(second.distance, 2.8125, 1e-9);
    assert_eq!(second.message.as_deref(), Some("West step   2, dist= 2.8"));

    // West completes and falls through to East in the same frame
    let west_done = updates
        .iter()
        .find(|u| !u.directions_completed.is_empty())
        .expect("west done");
    assert_eq!(west_done.directions_completed.len(), 1);
    assert_eq!(west_done.directions_completed[0].direction, "West");
    let dirs: Vec<&str> = west_done.logged_steps.iter().map(|s| s.direction).collect();
    assert_eq!(dirs, vec!["West", "East"]);
    assert_eq!(
        west_done
            .status
            .as_ref()
            .expect("status")
            .message
            .as_deref(),
        Some("East step   3, dist=25.3")
    );
    assert_eq!(
        west_done.pulses,
        vec![PulseCommand::new(GuideDirection::East, 2500)]
    );

    let completed: Vec<&str> = updates
        .iter()
        .flat_map(|u| u.directions_completed.iter())
        .map(|d| d.direction)
        .collect();
    assert_eq!(completed, vec!["West", "North"]);
}

#[test]
fn progress_estimate_is_monotonic_and_exact_at_end() {
    let mut m = KinematicMount {
        dec_backlash_ms: 1500.0,
        ..KinematicMount::default()
    };
    let (p, updates) = km::run(&mut m);

    assert!(
        updates
            .iter()
            .all(|u| u.estimated_total_steps >= u.steps_issued)
    );
    assert!(updates[0].estimated_total_steps > 20);
    let last = updates.last().expect("u");
    let pulses = i32::try_from(m.pulses.len()).expect("n");
    assert_eq!(last.steps_issued, pulses);
    assert_eq!(last.estimated_total_steps, last.steps_issued);
    assert_eq!(p.steps_issued(), pulses);

    // estimate from guide rate / scale is accurate for an ideal mount
    assert!((updates[0].estimated_total_steps - pulses).abs() <= 4);
}

#[test]
fn step_size_recomputed_when_guide_rate_changed() {
    let previous = CalibrationData {
        x_angle: 0.0,
        y_angle: PI / 2.0,
        x_rate: 0.005,
        y_rate: 0.005,
        guide_rate_ra: Some(1.0),
        guide_rate_dec: Some(1.0),
        binning: 1,
        ..CalibrationData::default()
    };
    let mut m = KinematicMount {
        guide_rate_ra: 0.5,
        guide_rate_dec: 0.5,
        ..KinematicMount::default()
    };
    let ctx = km::context(&m, Some(previous), 1);
    let (p, updates) = km::run_with(
        &mut m,
        RunOptions {
            settings: CalibrationSettings {
                step_ms: 400,
                ..CalibrationSettings::default()
            },
            context: Some(ctx),
            ..RunOptions::default()
        },
    );

    // distance 25 px * 2"/px / (15 * 0.5) = 6.667 s / 12 = 555.6 ms -> 600 ms
    let check = p.step_check().expect("step check");
    assert!(check.step_changed);
    assert_eq!(check.reason, Some("mount guide speed"));
    assert_eq!(p.step_ms(), 600);
    assert_eq!(m.pulses[0].duration_ms, 600);
    assert_eq!(result_of(&updates).calibration_step_ms, 600);
}

#[test]
fn different_from_previous_calibration_is_flagged() {
    let mut m = KinematicMount::default();
    let previous = CalibrationData {
        x_angle: m.east_angle(),
        y_angle: m.north_angle(),
        x_rate: m.ra_rate_px_per_ms(),
        y_rate: m.dec_rate_px_per_ms() * 2.0,
        pixel_scale: 2.0,
        binning: 1,
        guide_rate_ra: Some(0.5),
        guide_rate_dec: Some(0.5),
        ..CalibrationData::default()
    };
    let ctx = km::context(&m, Some(previous), 1);
    let (_, updates) = km::run_with(
        &mut m,
        RunOptions {
            context: Some(ctx),
            ..RunOptions::default()
        },
    );
    let last = updates.last().expect("u");
    assert_eq!(
        last.sanity.as_ref().expect("s").reported_type(),
        CalibrationIssueType::Different
    );
    assert_eq!(
        last.result.as_ref().expect("r").last_issue,
        CalibrationIssueType::Different
    );
}
