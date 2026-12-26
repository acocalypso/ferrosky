// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/SimulatorFaultTests.cs

//! Port of `Simulation/SimulatorFaultTests.cs`.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::suboptimal_flops,
    reason = "faithful port of the C# tests: literal numeric conversions, exact comparisons, short names"
)]

mod support;

use std::time::Duration;

use ferrosky_guide_engine::core::{GuideCameraError, GuideDirection, MountState, PulseOutput};
use ferrosky_guide_engine::simulation::simulator::{Simulator, SimulatorFault};
use support::sim_test_helpers::{assert_approx, clean};
use tokio_util::sync::CancellationToken;

fn create() -> Simulator {
    Simulator::new(clean(7.0))
}

fn advance(sim: &Simulator, secs: u64) {
    sim.virtual_clock
        .as_ref()
        .unwrap()
        .advance(Duration::from_secs(secs));
}

#[test]
fn clouds_ramp_to_zero_stay_and_ramp_back() {
    let sim = create();
    advance(&sim, 50);
    sim.inject_fault(SimulatorFault::Clouds);

    assert_eq!(sim.sky.transparency_at(49.0), 1.0);
    assert_approx(sim.sky.transparency_at(55.0), 0.5, 1e-9);
    assert_approx(sim.sky.transparency_at(60.0), 0.0, 1e-9);
    assert_approx(sim.sky.transparency_at(150.0), 0.0, 1e-9);
    assert_approx(sim.sky.transparency_at(155.0), 0.5, 1e-9);
    assert_eq!(sim.sky.transparency_at(161.0), 1.0);
}

#[test]
fn bump_moves_the_pointing_by_15_pixels_once_without_moving_the_encoders() {
    let sim = create();
    advance(&sim, 10);
    let before = sim.mount.snapshot();
    sim.inject_fault(SimulatorFault::Bump);

    assert_approx(sim.mount.get_pointing_error(9.99).magnitude(), 0.0, 1e-9);
    assert_approx(
        sim.mount.get_pointing_error(10.01).magnitude(),
        15.0 * sim.camera.pixel_scale(),
        1e-6,
    );
    assert_approx(
        sim.mount
            .get_pointing_error_breakdown(20.0)
            .bumps
            .magnitude(),
        15.0 * sim.camera.pixel_scale(),
        1e-6,
    );
    let after = sim.mount.snapshot();
    assert_eq!(after.declination_deg, before.declination_deg);
    assert!(!after.is_slewing);
}

#[tokio::test]
async fn mount_stops_responding_for_60_seconds_after_a_stall() {
    let sim = create();
    let ct = CancellationToken::new();
    sim.inject_fault(SimulatorFault::MountStopsResponding);
    assert_approx(
        sim.mount.get_pointing_error(0.01).ra,
        7.0 * sim.camera.pixel_scale(),
        1e-6,
    );

    sim.mount
        .pulse(GuideDirection::West, 1000, &ct)
        .await
        .unwrap();
    // pulses have no effect
    assert_eq!(
        sim.mount.get_pointing_error_breakdown(sim.now()).guiding.ra,
        0.0
    );

    advance(&sim, 60);
    sim.mount
        .pulse(GuideDirection::West, 1000, &ct)
        .await
        .unwrap();
    // responding again
    assert!(sim.mount.get_pointing_error_breakdown(sim.now()).guiding.ra < -5.0);
}

#[tokio::test]
async fn runaway_inverts_dec_pulses_for_120_seconds() {
    let sim = create();
    let ct = CancellationToken::new();
    sim.inject_fault(SimulatorFault::Runaway);
    assert_approx(
        sim.mount.get_pointing_error(0.01).dec,
        3.0 * sim.camera.pixel_scale(),
        1e-6,
    );

    sim.mount
        .pulse(GuideDirection::North, 1000, &ct)
        .await
        .unwrap();
    // North moves South
    assert!(
        sim.mount
            .get_pointing_error_breakdown(sim.now())
            .guiding
            .dec
            < -5.0
    );

    advance(&sim, 120);
    let dec = sim
        .mount
        .get_pointing_error_breakdown(sim.now())
        .guiding
        .dec;
    sim.mount
        .pulse(GuideDirection::North, 1000, &ct)
        .await
        .unwrap();
    // normal again
    assert!(
        sim.mount
            .get_pointing_error_breakdown(sim.now())
            .guiding
            .dec
            > dec + 5.0
    );
}

#[tokio::test]
async fn camera_failure_fails_the_next_three_exposures() {
    let sim = create();
    sim.inject_fault(SimulatorFault::CameraFailure);
    for _ in 0..3 {
        assert!(matches!(
            sim.capture(100.0).await,
            Err(GuideCameraError::Failed(_))
        ));
    }

    assert_eq!(
        sim.capture(100.0).await.unwrap().width,
        sim.camera.sensor_width()
    );
}
