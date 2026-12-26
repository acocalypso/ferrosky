// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/ContinuousPolarErrorEstimatorTest.cs

use ferrosky_core::{
    coords::{Horizontal, Site},
    units::Angle,
};
use ferrosky_polar::math::{
    determination::{PolarError, PolarErrorDetermination},
    estimator::{EstimationResult, ObservationContext, equatorial_for_residual, estimate},
    position::{Position, ReferenceFrame, equatorial_from_horizontal},
    refraction::RefractionParameters,
    vector3::Vector3,
};
use jiff::{SignedDuration, Timestamp};

const REFRACTION: RefractionParameters = RefractionParameters {
    pressure_hpa: 1005.0,
    temperature_c: 7.0,
    relative_humidity: 0.8,
    wavelength_um: 0.574,
};

#[derive(Clone, Copy)]
struct Field {
    site: [f64; 3],
    time: &'static str,
    minutes: i64,
    center: [f64; 2],
}

const NORTH: Field = Field {
    site: [48.0, 7.0, 250.0],
    time: "2024-10-01T21:00:00Z",
    minutes: 9,
    center: [35.0, 55.0],
};
const SOUTH: Field = Field {
    site: [-33.0, 151.0, 40.0],
    time: "2024-11-01T10:30:00Z",
    minutes: 14,
    center: [210.0, 50.0],
};

fn error(az: f64, alt: f64) -> PolarError {
    PolarError {
        azimuth: Angle::from_deg(az),
        altitude: Angle::from_deg(alt),
    }
}

fn horizontal(az: f64, alt: f64) -> Horizontal {
    Horizontal {
        az: Angle::from_deg(az).wrap_0_360(),
        alt: Angle::from_deg(alt),
    }
}

fn capture(
    field: Field,
    initial: PolarError,
    residual: PolarError,
) -> (PolarErrorDetermination, ReferenceFrame, ObservationContext) {
    let site = Site {
        latitude: Angle::from_deg(field.site[0]),
        longitude: Angle::from_deg(field.site[1]),
        elevation_m: field.site[2],
    };
    let atmosphere = REFRACTION.atmosphere();
    let reference_at = field.time.parse::<Timestamp>().unwrap();
    let observed_at = reference_at + SignedDuration::from_secs(field.minutes * 60);
    let north = field.site[0] > 0.0;
    let axis = Vector3::from_horizontal(horizontal(
        initial.azimuth.deg() + if north { 0.0 } else { 180.0 },
        field.site[0].abs()
            + if north {
                initial.altitude.deg()
            } else {
                -initial.altitude.deg()
            },
    ));
    let third = horizontal(field.center[0], field.center[1]);
    let third_vec = Vector3::from_horizontal(third);
    let second = third_vec.rotate(axis, Angle::from_deg(30.0));
    let first = second.rotate(axis, Angle::from_deg(30.0));
    let reference = ReferenceFrame {
        coordinates: equatorial_from_horizontal(third, &site, reference_at, 0.0, atmosphere),
        at: reference_at,
        dut1_s: 0.0,
    };
    let determination = PolarErrorDetermination::new(
        reference,
        [first, second, third_vec].map(Position::from_vector),
        site,
        REFRACTION,
        true,
        0.0,
    )
    .unwrap();
    let context = ObservationContext {
        site,
        at: observed_at,
        dut1_s: 0.0,
        atmosphere,
    };
    let observed = ReferenceFrame {
        coordinates: equatorial_for_residual(
            reference.coordinates,
            determination.initial,
            residual,
            context,
        ),
        at: observed_at,
        dut1_s: 0.0,
    };
    (determination, observed, context)
}

fn fit(field: Field, initial: [f64; 2], expected: [f64; 2], seed: [f64; 2]) -> EstimationResult {
    let (determination, observation, context) = capture(
        field,
        error(initial[0], initial[1]),
        error(expected[0], expected[1]),
    );
    estimate(
        &determination,
        observation,
        context.atmosphere,
        error(seed[0], seed[1]),
    )
}

fn check(result: EstimationResult, expected: [f64; 2], component: f64, residual: f64) {
    assert!(result.success, "{result:?}");
    assert!(
        (result.error.azimuth - Angle::from_deg(expected[0]))
            .arcsec()
            .abs()
            <= component,
        "{result:?}"
    );
    assert!(
        (result.error.altitude - Angle::from_deg(expected[1]))
            .arcsec()
            .abs()
            <= component,
        "{result:?}"
    );
    assert!(result.residual_arcsec < residual, "{result:?}");
}

#[test]
fn exact_recovery_northern_hemisphere() {
    let expected = [0.18, -0.11];
    check(
        fit(NORTH, [1.2, -0.7], expected, [0.7, -0.4]),
        expected,
        0.1,
        0.1,
    );
}

#[test]
fn reports_smaller_northern_azimuth_after_improvement() {
    let expected = [2.0, -0.4];
    let fit = fit(NORTH, [3.0, -0.4], expected, [3.0, -0.4]);
    assert!(fit.error.azimuth.deg() < 3.0);
    check(fit, expected, 0.1, 0.1);
}

#[test]
fn reports_smaller_southern_azimuth_after_improvement() {
    let expected = [-2.0, 0.4];
    let fit = fit(SOUTH, [-3.0, 0.4], expected, [-3.0, 0.4]);
    assert!(fit.error.azimuth.deg().abs() < 3.0);
    check(fit, expected, 0.1, 0.1);
}

#[test]
fn exact_recovery_southern_hemisphere() {
    let expected = [0.25, -0.15];
    check(
        fit(SOUTH, [-0.9, 0.6], expected, [-0.6, 0.4]),
        expected,
        0.1,
        0.1,
    );
}

#[test]
fn unchanged_alignment_survives_time_progression() {
    let field = Field {
        site: [40.0, 0.0, 250.0],
        time: "2024-12-01T23:15:00Z",
        minutes: 25,
        center: [140.0, 68.0],
    };
    check(
        fit(field, [1.0, 1.0], [1.0, 1.0], [0.6, 0.7]),
        [1.0, 1.0],
        0.1,
        0.1,
    );
}

#[test]
fn tolerates_arcsecond_scale_plate_solve_noise() {
    let field = Field {
        site: [49.0, 7.0, 250.0],
        minutes: 6,
        center: [55.0, 42.0],
        ..NORTH
    };
    let expected = [0.22, -0.16];
    let (determination, observation, context) =
        capture(field, error(1.3, -0.8), error(expected[0], expected[1]));
    let noisy = ReferenceFrame {
        coordinates: equatorial_for_residual(
            observation.coordinates,
            error(2.0 / 3600.0, -1.5 / 3600.0),
            error(0.0, 0.0),
            context,
        ),
        ..observation
    };
    check(
        estimate(&determination, noisy, context.atmosphere, error(0.8, -0.4)),
        expected,
        5.0,
        f64::INFINITY,
    );
}

#[test]
fn exact_recovery_after_full_correction() {
    let field = Field {
        site: [47.0, 11.0, 800.0],
        time: "2024-10-18T20:00:00Z",
        minutes: 11,
        center: [75.0, 58.0],
    };
    check(
        fit(field, [1.4, -0.9], [0.0, 0.0], [0.45, -0.35]),
        [0.0, 0.0],
        0.1,
        0.1,
    );
}

#[test]
fn converges_from_a_poor_initial_seed() {
    let field = Field {
        site: [44.0, -93.0, 280.0],
        time: "2024-08-12T04:30:00Z",
        minutes: 13,
        center: [110.0, 52.0],
    };
    let expected = [0.14, -0.18];
    check(
        fit(field, [1.1, 0.7], expected, [-0.9, 1.0]),
        expected,
        0.2,
        0.15,
    );
}

#[test]
fn exact_recovery_at_azimuth_wraparound() {
    let field = Field {
        site: [30.0, -17.0, 2300.0],
        time: "2024-07-04T03:00:00Z",
        minutes: 7,
        center: [359.5, 42.0],
    };
    let expected = [-0.12, 0.09];
    check(
        fit(field, [0.8, -0.4], expected, [0.2, -0.1]),
        expected,
        0.2,
        f64::INFINITY,
    );
}

#[test]
fn exact_recovery_in_low_altitude_refraction_sensitive_field() {
    let field = Field {
        site: [35.0, -105.0, 2200.0],
        time: "2024-09-21T05:00:00Z",
        minutes: 8,
        center: [85.0, 12.0],
    };
    let expected = [0.17, 0.06];
    check(
        fit(field, [0.9, 0.5], expected, [0.45, 0.22]),
        expected,
        0.2,
        0.15,
    );
}
