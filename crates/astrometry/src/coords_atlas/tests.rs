// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/coordinates.test.js

//! Exact numerical fixtures below are regression locks from the Atlas (Astronomy Engine 2.1.19
//! EQJ-to-HOR rotation, IAU SOFA `t_hd2ae`/`t_ae2hd` vectors), not independent references.

use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use super::{
    CoordinateError, EquatorialCoordinates, EquatorialFrame, HorizonPoint, HorizontalCoordinates,
    equatorial_to_horizontal, horizon_altitude_at_azimuth, horizontal_to_equatorial,
    horizontal_to_hour_angle, hour_angle_to_horizontal, normalize_degrees, pan_horizontal_view,
    pinch_zoom_fov, validate_equatorial, validate_observer,
};

const RAD: f64 = 180.0 / std::f64::consts::PI;
const SOFA_AZIMUTH_TOLERANCE_DEG: f64 = 1e-13 * RAD;
const SOFA_ANGLE_TOLERANCE_DEG: f64 = 1e-14 * RAD;
const FULL_FRAME_TOLERANCE_DEG: f64 = 1e-10;

fn site(latitude: f64, longitude: f64, elevation_m: f64) -> Site {
    Site {
        latitude: Angle::from_deg(latitude),
        longitude: Angle::from_deg(longitude),
        elevation_m,
    }
}

fn time(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn angular_error(actual: f64, expected: f64) -> f64 {
    ((actual - expected + 540.0).rem_euclid(360.0) - 180.0).abs()
}

fn assert_angle_close(actual: f64, expected: f64, tolerance: f64, label: &str) {
    let error = angular_error(actual, expected);
    assert!(
        error <= tolerance,
        "{label}: expected {expected}, received {actual}, error {error}"
    );
}

fn assert_number_close(actual: f64, expected: f64, tolerance: f64, label: &str) {
    let error = (actual - expected).abs();
    assert!(
        error <= tolerance,
        "{label}: expected {expected}, received {actual}, error {error}"
    );
}

struct Fixture {
    name: &'static str,
    at: &'static str,
    site: Site,
    ra: f64,
    dec: f64,
    frame: EquatorialFrame,
    azimuth: f64,
    altitude: f64,
}

fn full_frame_fixtures() -> Vec<Fixture> {
    let j = EquatorialFrame::J2000;
    vec![
        Fixture {
            name: "Berlin below the horizon",
            at: "2026-07-13T00:00:00.000Z",
            site: site(52.52, 13.405, 35.0),
            ra: 120.0,
            dec: 30.0,
            frame: j,
            azimuth: 3.391_984_810_595_772_6,
            altitude: -7.483_089_613_944_132,
        },
        Fixture {
            name: "Sydney leap day",
            at: "2024-02-29T23:45:00.000Z",
            site: site(-33.87, 151.21, 10.0),
            ra: 359.9,
            dec: -42.5,
            frame: j,
            azimuth: 117.904_362_116_74,
            altitude: 47.792_207_146_202_61,
        },
        Fixture {
            name: "Mauna Kea west longitude",
            at: "2031-01-15T06:00:00.000Z",
            site: site(19.8206, -155.4681, 4205.0),
            ra: 45.0,
            dec: -10.0,
            frame: j,
            azimuth: 187.233_341_427_112_26,
            altitude: 60.084_413_089_896_54,
        },
        Fixture {
            name: "Greenwich equator at the RA wrap",
            at: "2040-03-20T12:00:00.000Z",
            site: site(0.0, 0.0, 0.0),
            ra: 0.0,
            dec: 20.0,
            frame: j,
            azimuth: 5.090_393_572_323_137,
            altitude: 69.694_242_421_784_8,
        },
    ]
}

fn pole_fixtures() -> Vec<Fixture> {
    vec![
        Fixture {
            name: "near the north celestial pole in ICRS",
            at: "2026-07-13T00:00:00.000Z",
            site: site(52.52, 13.405, 35.0),
            ra: 12.345,
            dec: 89.9999,
            frame: EquatorialFrame::Icrs,
            azimuth: 359.796_365_941_973_65,
            altitude: 52.438_187_240_044_85,
        },
        Fixture {
            name: "near the south celestial pole in J2000",
            at: "2031-01-15T06:00:00.000Z",
            site: site(19.8206, -155.4681, 4205.0),
            ra: 271.25,
            dec: -89.9999,
            frame: EquatorialFrame::J2000,
            azimuth: 180.140_511_483_474_85,
            altitude: -19.706_548_474_689_278,
        },
    ]
}

fn check_fixture(f: &Fixture, ra_tolerance: f64) {
    let coordinates = EquatorialCoordinates {
        ra_deg: f.ra,
        dec_deg: f.dec,
        frame: f.frame,
    };
    let horizontal = equatorial_to_horizontal(coordinates, &f.site, time(f.at)).unwrap();
    assert_angle_close(
        horizontal.azimuth_deg,
        f.azimuth,
        FULL_FRAME_TOLERANCE_DEG,
        &format!("{} azimuth", f.name),
    );
    assert_number_close(
        horizontal.altitude_deg,
        f.altitude,
        FULL_FRAME_TOLERANCE_DEG,
        &format!("{} altitude", f.name),
    );
    let back = horizontal_to_equatorial(horizontal, &f.site, time(f.at), f.frame).unwrap();
    assert_eq!(back.frame, f.frame);
    assert_angle_close(
        back.ra_deg,
        f.ra,
        ra_tolerance,
        &format!("{} inverse RA", f.name),
    );
    assert_number_close(
        back.dec_deg,
        f.dec,
        FULL_FRAME_TOLERANCE_DEG,
        &format!("{} inverse declination", f.name),
    );
}

#[test]
fn normalizes_ra_wrap_and_east_positive_longitude() {
    let wrapped = validate_equatorial(EquatorialCoordinates {
        ra_deg: 360.0,
        dec_deg: 0.0,
        frame: EquatorialFrame::Icrs,
    })
    .unwrap();
    assert!(wrapped.ra_deg.abs() < f64::EPSILON);
    let observer = validate_observer(&site(0.0, 181.0, 0.0)).unwrap();
    assert!((observer.longitude.deg() + 179.0).abs() < 1e-12);
    assert!((normalize_degrees(-1.0) - 359.0).abs() < f64::EPSILON);
}

#[test]
fn interpolates_a_custom_horizon_continuously_across_north() {
    let point = |azimuth_deg, altitude_deg| HorizonPoint {
        azimuth_deg,
        altitude_deg,
    };
    let points = [point(10.0, 20.0), point(180.0, 5.0), point(350.0, 10.0)];
    assert!((horizon_altitude_at_azimuth(&points, 350.0, 0.0) - 10.0).abs() < 1e-12);
    assert!((horizon_altitude_at_azimuth(&points, 0.0, 0.0) - 15.0).abs() < 1e-12);
    assert!(horizon_altitude_at_azimuth(&[], 0.0, 0.0).abs() < f64::EPSILON);
}

#[test]
fn pinch_zoom_follows_two_finger_distance_and_clamps() {
    assert!((pinch_zoom_fov(70.0, 100.0, 200.0).unwrap() - 35.0).abs() < 1e-12);
    assert!((pinch_zoom_fov(70.0, 100.0, 50.0).unwrap() - 130.0).abs() < 1e-12);
    assert!((pinch_zoom_fov(0.1, 100.0, 1000.0).unwrap() - 0.05).abs() < 1e-12);
    assert!(matches!(
        pinch_zoom_fov(70.0, 0.0, 100.0),
        Err(CoordinateError::NotPositive(_))
    ));
}

#[test]
fn pans_along_the_local_horizon() {
    let view = |azimuth_deg, altitude_deg| HorizontalCoordinates {
        azimuth_deg,
        altitude_deg,
    };
    let left_right = pan_horizontal_view(view(2.0, 25.0), 20.0, 0.0, 70.0, 700.0).unwrap();
    assert!(left_right.azimuth_deg.abs() < 1e-12);
    assert!((left_right.altitude_deg - 25.0).abs() < 1e-12);
    let up_down = pan_horizontal_view(view(180.0, 89.0), 0.0, 20.0, 70.0, 700.0).unwrap();
    assert!((up_down.azimuth_deg - 180.0).abs() < 1e-12);
    assert!((up_down.altitude_deg - 89.5).abs() < 1e-12);
}

#[test]
fn rejects_invalid_coordinates() {
    let bad_dec = validate_equatorial(EquatorialCoordinates {
        ra_deg: 10.0,
        dec_deg: 91.0,
        frame: EquatorialFrame::Icrs,
    });
    assert_eq!(bad_dec, Err(CoordinateError::OutOfRange("declination")));
    assert!(validate_observer(&site(91.0, 0.0, 0.0)).is_err());
    assert!(validate_observer(&site(f64::NAN, 0.0, 0.0)).is_err());
}

#[test]
fn matches_the_iau_sofa_equatorial_to_horizontal_fixture() {
    let result = hour_angle_to_horizontal(1.1 * RAD, 1.2 * RAD, 0.3 * RAD).unwrap();
    assert_angle_close(
        result.azimuth_deg,
        5.916_889_243_730_066 * RAD,
        SOFA_AZIMUTH_TOLERANCE_DEG,
        "SOFA azimuth",
    );
    assert_number_close(
        result.altitude_deg,
        0.447_218_630_499_048_6 * RAD,
        SOFA_ANGLE_TOLERANCE_DEG,
        "SOFA altitude",
    );
}

#[test]
fn matches_the_iau_sofa_horizontal_to_equatorial_fixture() {
    let result = horizontal_to_hour_angle(
        HorizontalCoordinates {
            azimuth_deg: 5.5 * RAD,
            altitude_deg: 1.1 * RAD,
        },
        0.7 * RAD,
    )
    .unwrap();
    assert_angle_close(
        result.hour_angle_deg,
        0.593_329_111_550_730_9 * RAD,
        SOFA_ANGLE_TOLERANCE_DEG,
        "SOFA hour angle",
    );
    assert_number_close(
        result.declination_deg,
        0.961_393_476_164_781_8 * RAD,
        SOFA_ANGLE_TOLERANCE_DEG,
        "SOFA declination",
    );
}

#[test]
fn matches_the_astronomy_engine_full_frame_fixtures() {
    for fixture in full_frame_fixtures() {
        check_fixture(&fixture, FULL_FRAME_TOLERANCE_DEG);
    }
}

#[test]
fn keeps_a_below_horizon_full_frame_solution_valid_and_invertible() {
    let fixtures = full_frame_fixtures();
    let f = &fixtures[0];
    let horizontal = equatorial_to_horizontal(
        EquatorialCoordinates {
            ra_deg: f.ra,
            dec_deg: f.dec,
            frame: f.frame,
        },
        &f.site,
        time(f.at),
    )
    .unwrap();
    assert!(horizontal.altitude_deg < 0.0);
    check_fixture(f, FULL_FRAME_TOLERANCE_DEG);
}

#[test]
fn stays_stable_near_the_celestial_poles() {
    // Right ascension is ill-conditioned near a pole, so keep a strict but wider tolerance.
    for fixture in pole_fixtures() {
        check_fixture(&fixture, 1e-7);
    }
}

#[test]
fn recomputes_when_time_or_site_changes() {
    let coordinates = EquatorialCoordinates {
        ra_deg: 120.0,
        dec_deg: 30.0,
        frame: EquatorialFrame::J2000,
    };
    let berlin = site(52.52, 13.405, 35.0);
    let sydney = site(-33.87, 151.21, 10.0);
    let midnight = "2026-07-13T00:00:00.000Z";
    let six = "2026-07-13T06:00:00.000Z";
    let cases = [
        (
            &berlin,
            midnight,
            3.391_984_810_595_772_6,
            -7.483_089_613_944_132,
        ),
        (&berlin, six, 73.620_948_043_064_26, 25.713_081_220_570_718),
        (
            &berlin,
            midnight,
            3.391_984_810_595_772_6,
            -7.483_089_613_944_132,
        ),
        (
            &sydney,
            midnight,
            34.112_798_966_193_96,
            16.652_836_637_362_746,
        ),
        (
            &berlin,
            midnight,
            3.391_984_810_595_772_6,
            -7.483_089_613_944_132,
        ),
    ];
    for (index, (observer, at, azimuth, altitude)) in cases.into_iter().enumerate() {
        let h = equatorial_to_horizontal(coordinates, observer, time(at)).unwrap();
        assert_angle_close(
            h.azimuth_deg,
            azimuth,
            FULL_FRAME_TOLERANCE_DEG,
            &format!("case {index} az"),
        );
        assert_number_close(
            h.altitude_deg,
            altitude,
            FULL_FRAME_TOLERANCE_DEG,
            &format!("case {index} alt"),
        );
    }
}

#[test]
fn crosses_the_local_meridian_continuously_from_east_to_west() {
    let observer = site(34.05, -118.25, 89.0);
    let coordinates = EquatorialCoordinates {
        ra_deg: 145.977_448_740_756_36,
        dec_deg: -5.808_449_070_215_144,
        frame: EquatorialFrame::J2000,
    };
    let meridian = time("2030-04-01T05:00:00.000Z");
    let fixtures = [
        (-60_000_i64, 179.612_109_180_781_32, 49.999_296_921_999_544),
        (0, 180.0, 50.000_000_000_000_014),
        (60_000, 180.387_890_818_213_1, 49.999_296_923_123_005),
    ];
    for (offset_ms, azimuth, altitude) in fixtures {
        let at = Timestamp::from_millisecond(meridian.as_millisecond() + offset_ms).unwrap();
        let h = equatorial_to_horizontal(coordinates, &observer, at).unwrap();
        assert_angle_close(
            h.azimuth_deg,
            azimuth,
            FULL_FRAME_TOLERANCE_DEG,
            "meridian az",
        );
        assert_number_close(
            h.altitude_deg,
            altitude,
            FULL_FRAME_TOLERANCE_DEG,
            "meridian alt",
        );
    }
}
