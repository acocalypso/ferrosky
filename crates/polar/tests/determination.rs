// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/PolarErrorDeterminationTest.cs

//! Independent three-point and refraction acceptance cases from TPPA.

use ferrosky_astrometry::{Atmosphere, sidereal::Astrometry};
use ferrosky_core::{
    coords::{Epoch, Equatorial, Horizontal, Site},
    units::Angle,
};
use ferrosky_polar::math::{
    determination::{DeterminationError, PolarErrorDetermination},
    position::{Position, ReferenceFrame, equatorial_from_horizontal},
    refraction::RefractionParameters,
    vector3::Vector3,
};
use jiff::Timestamp;

fn site(latitude: f64, longitude: f64) -> Site {
    Site {
        latitude: Angle::from_deg(latitude),
        longitude: Angle::from_deg(longitude),
        elevation_m: 250.0,
    }
}

fn time() -> Timestamp {
    "2000-01-01T00:00:00Z".parse().unwrap()
}

fn atmosphere_parameters() -> RefractionParameters {
    RefractionParameters {
        pressure_hpa: 1005.0,
        temperature_c: 7.0,
        relative_humidity: 0.8,
        wavelength_um: 0.574,
    }
}

fn frame(ra: f64, dec: f64, epoch: Epoch) -> ReferenceFrame {
    ReferenceFrame {
        coordinates: Equatorial {
            ra: Angle::from_deg(ra),
            dec: Angle::from_deg(dec),
            epoch,
        },
        at: time(),
        dut1_s: 0.0,
    }
}

fn horizontal(azimuth: f64, altitude: f64) -> Horizontal {
    Horizontal {
        alt: Angle::from_deg(altitude),
        az: Angle::from_deg(azimuth),
    }
}

fn from_horizontal(horizontal: Horizontal, site: &Site, atmosphere: Atmosphere) -> ReferenceFrame {
    ReferenceFrame {
        coordinates: equatorial_from_horizontal(horizontal, site, time(), 0.0, atmosphere),
        at: time(),
        dut1_s: 0.0,
    }
}

fn solve(
    frames: [ReferenceFrame; 3],
    site: Site,
    refraction: RefractionParameters,
    correct_for_refraction: bool,
) -> PolarErrorDetermination {
    let positions = frames.map(|frame| {
        Position::from_horizontal(frame.to_horizontal(&site, refraction.atmosphere()))
    });
    PolarErrorDetermination::new(
        frames[0],
        positions,
        site,
        refraction,
        correct_for_refraction,
        0.0,
    )
    .unwrap()
}

fn assert_close(found_degrees: f64, expected_degrees: f64, tolerance_arcsec: f64) {
    assert!(
        ((found_degrees - expected_degrees) * 3600.0).abs() <= tolerance_arcsec,
        "{found_degrees:.9}° != {expected_degrees:.9}° within {tolerance_arcsec}″"
    );
}

fn aligned() -> PolarErrorDetermination {
    let site = site(49.0, 7.0);
    let at = time();
    let astrometry = Astrometry::new(at, 0.0);
    solve(
        [20.0, 60.0, 90.0].map(|ra| {
            let apparent = frame(ra, 40.0, Epoch::JNow).coordinates;
            let direction = astrometry.to_horizontal(apparent, &site);
            from_horizontal(direction, &site, Atmosphere::VACUUM)
        }),
        site,
        RefractionParameters::VACUUM,
        true,
    )
}

#[test]
fn reverse_acquisition_order_recovers_the_same_axis() {
    let frames = [
        frame(20.0, 40.0, Epoch::JNow),
        frame(60.0, 41.0, Epoch::JNow),
        frame(90.0, 42.0, Epoch::JNow),
    ];
    let site = site(49.0, 7.0);
    let atmosphere = RefractionParameters::from_weather(Some(0.0), Some(0.0001), Some(20.0), 0.55);
    let forward = solve(frames, site, atmosphere, true).initial;
    let reverse = solve([frames[2], frames[1], frames[0]], site, atmosphere, true).initial;
    assert!(forward.total().arcsec() > 1.0);
    assert_close(forward.azimuth.deg(), reverse.azimuth.deg(), 1.0);
    assert_close(forward.altitude.deg(), reverse.altitude.deg(), 1.0);
    assert_close(forward.total().deg(), reverse.total().deg(), 1.0);
}

#[test]
fn aligned_mount_has_no_initial_error() {
    let error = aligned().initial;
    assert_close(error.azimuth.deg(), 0.0, 1.0);
    assert_close(error.altitude.deg(), 0.0, 1.0);
    assert_close(error.total().deg(), 0.0, 1.0);
}

fn synthetic_points(site: Site, axis: Horizontal) -> [ReferenceFrame; 3] {
    let axis = Vector3::from_horizontal(axis);
    let first = Vector3::from_horizontal(horizontal(70.0, 20.0));
    [0.0, -30.0, -60.0].map(|angle| {
        let direction = first.rotate(axis, Angle::from_deg(angle));
        from_horizontal(
            direction.to_horizontal(),
            &site,
            atmosphere_parameters().atmosphere(),
        )
    })
}

#[test]
fn true_pole_from_a_wide_range_of_observed_altitudes() {
    let site = site(40.0, 0.0);
    let frames = synthetic_points(site, horizontal(1.0, 41.0));
    let parameters = atmosphere_parameters();
    for frame in frames {
        let bent = frame.to_horizontal(&site, parameters.atmosphere());
        let geometric = frame.to_horizontal(&site, Atmosphere::VACUUM);
        assert!(geometric.alt.rad() < bent.alt.rad());
    }
    let error = solve(frames, site, parameters, true).initial;
    assert_close(error.altitude.deg(), 1.0, 1.0);
    assert_close(error.azimuth.deg(), 1.0, 1.0);
}

#[test]
fn refracted_pole_from_a_wide_range_of_observed_altitudes() {
    let site = site(40.0, 0.0);
    let frames = synthetic_points(site, horizontal(1.0, 41.0));
    let error = solve(frames, site, atmosphere_parameters(), false).initial;
    assert_close(error.altitude.deg(), 1.0 - 69.3 / 3600.0, 1.0);
    assert_close(error.azimuth.deg(), 1.0, 1.0);
}

const ASTROPY_WIDE: [(f64, f64); 3] = [
    (186.419_340_1, 27.753_693_12),
    (156.679_896_8, 27.401_244_63),
    (127.009_724_23, 27.349_893_35),
];

const ASTROPY_NEAR_POLE: [(f64, f64); 3] = [
    (120.404_371_97, 87.881_835_12),
    (133.736_613_93, 87.766_790_23),
    (147.131_783_99, 87.802_228_7),
];

fn assert_astropy(points: [(f64, f64); 3], true_pole: bool, refracted_shift_arcsec: f64) {
    let frames = points.map(|(ra, dec)| frame(ra, dec, Epoch::J2000));
    let error = solve(frames, site(40.0, 0.0), atmosphere_parameters(), true_pole).initial;
    assert_close(
        error.altitude.deg(),
        1.0 - refracted_shift_arcsec / 3600.0,
        1.0,
    );
    assert_close(error.azimuth.deg(), 1.0, 1.0);
}

#[test]
fn astropy_wide_and_near_pole_fixtures_recover_the_true_pole() {
    assert_astropy(ASTROPY_WIDE, true, 0.0);
    assert_astropy(ASTROPY_NEAR_POLE, true, 0.0);
}

#[test]
fn astropy_wide_and_near_pole_fixtures_recover_the_refracted_pole() {
    assert_astropy(ASTROPY_WIDE, false, 69.3);
    assert_astropy(ASTROPY_NEAR_POLE, false, 69.0);
}

#[test]
fn correction_field_uses_the_five_degree_east_west_warning() {
    let determination = aligned();
    for (azimuth, expected, near) in [(94.5, 4.5, true), (96.0, 6.0, false)] {
        let field = from_horizontal(
            horizontal(azimuth, 45.0),
            &determination.site,
            Atmosphere::VACUUM,
        );
        let warning = determination.correction_field(field, RefractionParameters::VACUUM);
        assert_eq!(warning.near_east_west(), near);
        assert_close(warning.distance_to_east_west_deg, expected, 0.05 * 3600.0);
    }
}

#[test]
fn southern_mount_uses_the_south_pole_and_signed_altitude() {
    let site = site(-40.0, 0.0);
    let frames = synthetic_points(site, horizontal(181.0, 39.0));
    let expected = solve(frames, site, atmosphere_parameters(), true);
    assert!(!expected.northern());
    assert_close(expected.initial.altitude.deg(), 1.0, 1.0);
    assert_close(expected.initial.azimuth.deg(), 1.0, 1.0);
}

#[test]
fn identical_positions_do_not_return_an_axis() {
    let determination = aligned();
    assert_eq!(
        PolarErrorDetermination::new(
            determination.reference_frame,
            [determination.positions[0]; 3],
            determination.site,
            RefractionParameters::VACUUM,
            true,
            0.0,
        ),
        Err(DeterminationError::Degenerate)
    );
}
