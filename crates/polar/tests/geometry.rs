// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/ContinuousPolarErrorEstimatorTest.cs (legacy overlay and vector tests)

//! Legacy guide arrows, signs and axis conversions.

use ferrosky_astrometry::Atmosphere;
use ferrosky_core::{
    coords::{Horizontal, Site},
    units::Angle,
};
use ferrosky_polar::math::{
    determination::{PolarError, PolarErrorDetermination},
    error_detail::legacy_error_details,
    estimator::{ImageProjection, ObservationContext, equatorial_for_residual},
    position::{Position, ReferenceFrame, equatorial_from_horizontal},
    refraction::RefractionParameters,
    vector3::Vector3,
};
use jiff::Timestamp;

fn horizontal(azimuth: f64, altitude: f64) -> Horizontal {
    Horizontal {
        az: Angle::from_deg(azimuth),
        alt: Angle::from_deg(altitude),
    }
}

fn error(azimuth: f64, altitude: f64) -> PolarError {
    PolarError {
        azimuth: Angle::from_deg(azimuth),
        altitude: Angle::from_deg(altitude),
    }
}

fn site(latitude: f64, longitude: f64, elevation_m: f64) -> Site {
    Site {
        latitude: Angle::from_deg(latitude),
        longitude: Angle::from_deg(longitude),
        elevation_m,
    }
}

fn refraction() -> RefractionParameters {
    RefractionParameters {
        pressure_hpa: 1005.0,
        temperature_c: 7.0,
        relative_humidity: 0.8,
        wavelength_um: 0.574,
    }
}

fn determination(
    site: Site,
    at: Timestamp,
    reference: Horizontal,
    initial: PolarError,
) -> PolarErrorDetermination {
    let axis = Vector3::from_horizontal(horizontal(
        initial.azimuth.deg(),
        site.latitude.deg() + initial.altitude.deg(),
    ));
    let direction = Vector3::from_horizontal(reference);
    let positions = [60.0, 30.0, 0.0]
        .map(|angle| Position::from_vector(direction.rotate(axis, Angle::from_deg(angle))));
    let frame = ReferenceFrame {
        coordinates: equatorial_from_horizontal(
            reference,
            &site,
            at,
            0.0,
            refraction().atmosphere(),
        ),
        at,
        dut1_s: 0.0,
    };
    PolarErrorDetermination::new(frame, positions, site, refraction(), true, 0.0).unwrap()
}

fn assert_approximate(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual:.10} != {expected:.10} within {tolerance}"
    );
}

#[test]
fn cartesian_axes_recover_exact_horizontal_directions() {
    let south = Vector3::new(-1.0, 0.0, 0.0).to_horizontal();
    let nadir = Vector3::new(0.0, 0.0, -1.0).to_horizontal();
    assert_approximate(south.az.deg(), 180.0, 1e-9);
    assert_approximate(south.alt.deg(), 0.0, 1e-9);
    assert_approximate(nadir.alt.deg(), -90.0, 1e-9);
}

#[test]
fn legacy_destination_uses_current_time_and_adjustment_signs() {
    let start = "2024-09-01T22:00:00Z".parse::<Timestamp>().unwrap();
    let current = "2024-09-01T22:20:00Z".parse::<Timestamp>().unwrap();
    let initial = error(1.0, 0.5);
    let determination = determination(
        site(52.0, 13.0, 60.0),
        start,
        horizontal(120.0, 60.0),
        initial,
    );
    let current = ReferenceFrame {
        at: current,
        ..determination.reference_frame
    };
    let reference = current.to_horizontal(&determination.site, Atmosphere::VACUUM);
    let destination =
        determination.destination(current, Angle::from_deg(-1.0), Angle::from_deg(-0.5));

    // The rotations can be composed in the reverse representation: rotate first about the
    // unturned altitude axis, then about the vertical. This checks the applied signs using
    // the explicit entries of the rotation matrix.
    let direction = Vector3::from_horizontal(reference);
    let (sin_alt, cos_alt) = (-0.5_f64).to_radians().sin_cos();
    let (sin_az, cos_az) = (-1.0_f64).to_radians().sin_cos();
    let north = direction.x * cos_alt + direction.z * sin_alt;
    let expected = Vector3::new(
        north * cos_az - direction.y * sin_az,
        north * sin_az + direction.y * cos_az,
        -direction.x * sin_alt + direction.z * cos_alt,
    )
    .to_horizontal();
    assert_approximate(
        (destination.az - expected.az).wrap_pm180().deg(),
        0.0,
        0.1 / 3600.0,
    );
    assert_approximate(destination.alt.deg(), expected.alt.deg(), 0.1 / 3600.0);
}

fn overlay() -> ferrosky_polar::math::error_detail::ErrorDetails {
    let initial = error(3.0, -0.4);
    let site = site(48.0, 7.0, 250.0);
    let start = "2024-10-01T21:00:00Z".parse().unwrap();
    let current_at = "2024-10-01T21:09:00Z".parse().unwrap();
    let determination = determination(site, start, horizontal(35.0, 55.0), initial);
    let coordinates = equatorial_for_residual(
        determination.reference_frame.coordinates,
        initial,
        error(2.0, -0.2),
        ObservationContext {
            site,
            at: current_at,
            dut1_s: 0.0,
            atmosphere: refraction().atmosphere(),
        },
    );
    let current = ReferenceFrame {
        coordinates,
        at: current_at,
        dut1_s: 0.0,
    };
    let image = ImageProjection {
        center: coordinates,
        center_px: [2048.0, 1536.0],
        arcsec_per_px: 1.4,
        rotation: Angle::from_deg(27.0),
    };
    legacy_error_details(
        &determination,
        current,
        [3180.0, 740.0],
        image.center_px,
        |sky| image.project(sky),
    )
    .unwrap()
}

fn assert_parallel(a: [f64; 2], a0: [f64; 2], b: [f64; 2], b0: [f64; 2]) {
    let (ax, ay) = (a[0] - a0[0], a[1] - a0[1]);
    let (bx, by) = (b[0] - b0[0], b[1] - b0[1]);
    let norm = ax.hypot(ay) * bx.hypot(by);
    assert!(norm > 0.0);
    assert!((ax * by - ay * bx).abs() / norm < 1e-9);
}

#[test]
fn legacy_arrows_follow_the_selected_star_and_original_axes() {
    let overlay = overlay();
    let (current, initial) = (overlay.current, overlay.initial);
    for (actual, expected) in current.origin.into_iter().zip([3180.0, 740.0]) {
        assert_approximate(actual, expected, 0.001);
    }
    assert_parallel(
        current.azimuth,
        current.origin,
        initial.azimuth,
        initial.origin,
    );
    assert_parallel(
        current.altitude,
        current.origin,
        initial.altitude,
        initial.origin,
    );
    assert_eq!(current.total, initial.total);
    assert_eq!(
        current.rectangle(),
        [
            current.origin,
            current.altitude,
            current.total,
            current.azimuth
        ]
    );
}

#[test]
fn legacy_pixel_ratios_recover_the_upstream_regression_values() {
    let estimate = overlay().estimate;
    assert_approximate(estimate.azimuth.deg(), 2.0075, 0.001);
    assert_approximate(estimate.altitude.deg(), -0.1853, 0.001);
}
