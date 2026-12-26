// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/AutomatedAdjustmentControllerTest.cs

//! Closed-loop tests against a synthetic mount with a linear response.
#![allow(clippy::float_cmp, reason = "probe sizes and zeros are exact")]

use super::*;

/// `[[az per az unit, az per alt unit], [alt per az unit, alt per alt unit]]`.
type Plant = [[f64; 2]; 2];

struct Run {
    error: f64,
    iterations: usize,
    max_altitude: f64,
}

fn hypot(a: f64, b: f64) -> f64 {
    a.hypot(b)
}

fn closed_loop(
    controller: &mut AutomatedAdjustmentController,
    plant: Plant,
    (mut azimuth, mut altitude): (f64, f64),
    max_iterations: usize,
    target: f64,
) -> Run {
    let mut max_altitude = altitude.abs();
    controller.update_observation(azimuth, altitude);
    for iteration in 0..max_iterations {
        let plan = controller.create_plan();
        if !plan.has_movement() {
            break;
        }
        let limits = if plan.probe { (10.0, 1.0) } else { (5.0, 5.0) };
        assert!(plan.azimuth.abs() <= limits.0 && plan.altitude.abs() <= limits.1);
        azimuth += plant[0][0] * plan.azimuth + plant[0][1] * plan.altitude;
        altitude += plant[1][0] * plan.azimuth + plant[1][1] * plan.altitude;
        max_altitude = max_altitude.max(altitude.abs());
        controller.note_success(plan);
        controller.update_observation(azimuth, altitude);
        let error = hypot(azimuth, altitude);
        if error < target {
            return Run {
                error,
                iterations: iteration + 1,
                max_altitude,
            };
        }
    }
    Run {
        error: hypot(azimuth, altitude),
        iterations: max_iterations,
        max_altitude,
    }
}

#[test]
fn learns_the_polarity_of_each_axis_and_converges() {
    for (azimuth, altitude) in [(-0.08, -0.07), (-0.08, 0.07), (0.08, -0.07), (0.08, 0.07)] {
        let mut controller = AutomatedAdjustmentController::default();
        let plant = [[azimuth, 0.0], [0.0, altitude]];
        let run = closed_loop(&mut controller, plant, (0.4, -0.25), 12, 0.02);
        assert!(run.error < 0.03 && run.iterations < 12, "{plant:?}");
        assert!(controller.has_response_model());
    }
}

#[test]
fn learns_poor_calibration_and_cross_coupling() {
    let mut controller = AutomatedAdjustmentController::default();
    let plant = [[-0.18, -0.03], [0.04, -0.11]];
    let run = closed_loop(&mut controller, plant, (0.9, 0.6), 16, 0.02);
    assert!(run.error < 0.04 && run.iterations < 16);
    assert!(controller.sample_count() >= 3);
}

#[test]
fn does_not_learn_from_a_failed_move() {
    let mut controller = AutomatedAdjustmentController::default();
    controller.update_observation(0.5, -0.3);
    let first = controller.create_plan();
    assert!(first.probe && first.azimuth != 0.0);
    controller.note_failure();
    controller.update_observation(0.5, -0.3);
    assert_eq!(controller.sample_count(), 0);
    assert_eq!(controller.create_plan(), first);
}

#[test]
fn probes_azimuth_coarsely_and_altitude_carefully() {
    let mut controller = AutomatedAdjustmentController::default();
    controller.update_observation(0.5, -0.3);
    let plan = controller.create_plan();
    assert!(plan.probe);
    assert_eq!(plan.command(), [10.0, 0.0]);
    controller.note_success(plan);
    controller.update_observation(0.4, -0.3);
    let plan = controller.create_plan();
    assert!(plan.probe);
    assert_eq!(plan.command(), [0.0, 1.0]);
}

#[test]
fn a_large_azimuth_error_converges_without_driving_altitude_away() {
    for (error, azimuth_gain, altitude_gain, altitude_error) in [
        (-3.0, -0.005, 0.023, 0.0),
        (3.0, 0.005, -0.023, 0.0),
        (-4.0, -0.005, -0.023, -0.005),
        (-4.0, -0.005, 0.023, 0.005),
        (-4.0, 0.005, -0.023, 0.005),
        (-4.0, 0.005, 0.023, -0.005),
        (4.0, -0.005, -0.023, 0.005),
        (4.0, -0.005, 0.023, -0.005),
        (4.0, 0.005, -0.023, -0.005),
        (4.0, 0.005, 0.023, 0.005),
    ] {
        let mut controller = AutomatedAdjustmentController::default();
        let plant = [[azimuth_gain, 0.0], [0.0, altitude_gain]];
        let start = (error, altitude_error);
        let run = closed_loop(&mut controller, plant, start, 250, 1.0 / 60.0);
        assert!(run.error < 1.0 / 60.0, "{plant:?} {start:?}: {}", run.error);
        assert!(run.max_altitude < 0.05, "{plant:?} {start:?}");
    }
}

/// Responses before the altitude probe at 20:55:41 in the UPAS log of 2026-10-18.
#[test]
fn keeps_correcting_azimuth_for_recorded_responses() {
    let mut controller = AutomatedAdjustmentController::default();
    controller.update_observation(-10495.0 / 3600.0, -400.0 / 3600.0);
    for (x, y, probe, azimuth, altitude) in [
        (10.0, 0.0, true, -10874.0, -417.0),
        (0.0, 1.0, true, -10870.0, -398.0),
        (-5.0, 0.0, false, -10844.0, -381.0),
        (-5.0, 0.0, false, -10774.0, -371.0),
        (-5.0, 0.0, false, -10747.0, -380.0),
        (-5.0, 0.0, false, -10737.0, -376.0),
        (-5.0, 0.0, false, -10725.0, -374.0),
    ] {
        controller.note_success(AutomatedAdjustmentPlan {
            probe,
            ..AutomatedAdjustmentPlan::correction([x, y], "Recorded UPAS move")
        });
        controller.update_observation(azimuth / 3600.0, altitude / 3600.0);
    }
    let plan = controller.create_plan();
    assert!(!plan.probe && plan.azimuth < 0.0, "{plan:?}");
}

fn at_upas_scale() -> AutomatedAdjustmentController {
    let mut controller = AutomatedAdjustmentController::default();
    controller.update_observation(0.15, 0.1);
    controller.note_success(controller.create_plan());
    controller.update_observation(0.1, 0.1);
    controller.note_success(controller.create_plan());
    controller.update_observation(0.1, 0.123);
    controller
}

#[test]
fn uses_both_axes_at_the_response_scale_of_a_upa() {
    let plan = at_upas_scale().create_plan();
    assert!(!plan.probe && plan.azimuth > 0.0 && plan.altitude < 0.0);
    let next = hypot(0.1 - 0.005 * plan.azimuth, 0.123 + 0.023 * plan.altitude);
    assert!(next < 0.1);
}

#[test]
fn reprobes_the_less_observed_axis_in_probe_units() {
    for (x, y, expected) in [
        (5.0, 1.0, [10.0, 0.0]),
        (-5.0, -1.0, [10.0, 0.0]),
        (5.0, 0.1, [0.0, 1.0]),
        (-5.0, -0.1, [0.0, 1.0]),
    ] {
        let mut controller = AutomatedAdjustmentController::default();
        let (mut azimuth, mut altitude) = (4.0, 4.0);
        controller.update_observation(azimuth, altitude);
        for _ in 0..12 {
            controller.note_success(AutomatedAdjustmentPlan::correction([x, y], "two-axis"));
            azimuth -= x.abs() * 0.005;
            altitude -= y.abs() * 0.023;
            controller.update_observation(azimuth, altitude);
        }
        assert!(!controller.has_response_model());
        let plan = controller.create_plan();
        assert!(plan.probe);
        assert_eq!(plan.command(), expected);
    }
}

#[test]
fn holds_still_when_corrections_are_below_the_deadband() {
    for (azimuth, altitude) in [(0.0, 0.0), (0.00001, -0.00001)] {
        let mut controller = at_upas_scale();
        controller.update_observation(azimuth, altitude);
        assert!(!controller.create_plan().has_movement());
    }
}

#[test]
fn uses_an_improving_full_step_when_damping_falls_below_the_deadband() {
    for direction in [-1.0, 1.0] {
        let mut controller = AutomatedAdjustmentController::default();
        controller.update_observation(0.9, 0.6);
        controller.note_success(controller.create_plan());
        controller.update_observation(-0.9, 1.0);
        controller.note_success(controller.create_plan());
        controller.update_observation(-0.93, 0.89);
        let (azimuth, altitude) = (direction * 0.014_533, direction * -0.013_912);
        controller.update_observation(azimuth, altitude);
        let plan = controller.create_plan();
        assert!(plan.has_movement() && !plan.probe);
        let next = hypot(
            azimuth - 0.18 * plan.azimuth - 0.03 * plan.altitude,
            altitude + 0.04 * plan.azimuth - 0.11 * plan.altitude,
        );
        assert!(next < 0.02);
    }
}

#[test]
fn reprobes_an_unresponsive_axis_without_driving_the_other_away() {
    for dead_azimuth in [true, false] {
        let mut controller = AutomatedAdjustmentController::default();
        let (mut azimuth, mut altitude) = if dead_azimuth { (4.0, 0.0) } else { (0.0, 4.0) };
        controller.update_observation(azimuth, altitude);
        controller.note_success(controller.create_plan());
        azimuth += if dead_azimuth { 0.0 } else { 0.05 };
        controller.update_observation(azimuth, altitude);
        controller.note_success(controller.create_plan());
        altitude += if dead_azimuth { 0.023 } else { 0.0 };
        controller.update_observation(azimuth, altitude);

        let probed = (0..12).any(|_| {
            let plan = controller.create_plan();
            assert!(plan.has_movement());
            if plan.probe {
                let expected = if dead_azimuth {
                    [10.0, 0.0]
                } else {
                    [0.0, 1.0]
                };
                assert_eq!(plan.command(), expected);
                return true;
            }
            if dead_azimuth {
                assert!(plan.azimuth == 0.0 && plan.altitude < 0.0);
                altitude += 0.023 * plan.altitude;
            } else {
                assert!(plan.altitude == 0.0 && plan.azimuth < 0.0);
                azimuth += 0.005 * plan.azimuth;
            }
            controller.note_success(plan);
            controller.update_observation(azimuth, altitude);
            false
        });
        assert!(probed, "the unresponsive axis was not retried");
    }
}

#[test]
fn a_measurement_that_is_not_a_number_moves_nothing() {
    let mut controller = at_upas_scale();
    controller.update_observation(f64::NAN, 0.1);
    assert!(!controller.create_plan().has_movement());
}
