// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Geometric/observed golden vectors from the offline Astropy/ERFA generator.

use ferrosky_astrometry::{
    Atmosphere, to_horizontal, to_horizontal_with_dut1, to_observed_horizontal,
};
use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

const CSV: &str = include_str!("data/astropy_observed.csv");

#[test]
fn observed_horizontal_agrees_with_erfa_using_explicit_ut1() {
    let mut rows = 0;
    for row in CSV.lines().skip(1) {
        let fields = row.split(',').collect::<Vec<_>>();
        assert_eq!(fields.len(), 15, "{row}");
        let value = |i: usize| fields[i].parse::<f64>().unwrap();
        let t = fields[0].parse::<Timestamp>().unwrap();
        let dut1 = value(1);
        let site = Site {
            longitude: Angle::from_deg(value(2)),
            latitude: Angle::from_deg(value(3)),
            elevation_m: value(4),
        };
        let atmosphere = Atmosphere::new(value(5), value(6), value(7), value(8)).unwrap();
        let coordinates = Equatorial {
            epoch: if fields[9] == "JNow" {
                Epoch::JNow
            } else {
                Epoch::J2000
            },
            ra: Angle::from_deg(value(10)),
            dec: Angle::from_deg(value(11)),
        };
        let expected_vacuum = Angle::from_deg(value(12));
        let expected_azimuth = Angle::from_deg(value(13));
        let expected_observed = Angle::from_deg(value(14));
        let vacuum = to_horizontal_with_dut1(coordinates, &site, t, dut1);
        let observed = to_observed_horizontal(coordinates, &site, t, dut1, atmosphere);
        let vacuum_delta = (vacuum.alt - expected_vacuum).arcsec().abs();
        let altitude_delta = (observed.alt - expected_observed).arcsec().abs();
        let azimuth_delta =
            (observed.az - expected_azimuth).wrap_pm180().arcsec().abs() * vacuum.alt.rad().cos();
        let refraction_delta = (atmosphere.observed_altitude(expected_vacuum) - expected_observed)
            .arcsec()
            .abs();
        assert!(
            vacuum_delta < 0.001
                && altitude_delta < 1.0
                && azimuth_delta < 1.0
                && refraction_delta < 0.01,
            "{row}: vacuum {vacuum_delta} arcsec, altitude {altitude_delta} arcsec, azimuth {azimuth_delta} arcsec, refraction {refraction_delta} arcsec"
        );
        assert_eq!(vacuum.az, observed.az);
        rows += 1;
    }
    assert!(rows >= 80);
}

#[test]
fn default_geometry_is_unchanged_and_bad_weather_is_rejected() {
    let t = "2026-04-29T01:05:10.200Z".parse().unwrap();
    let site = Site {
        longitude: Angle::from_deg(101.1),
        latitude: Angle::from_deg(-11.45),
        elevation_m: 550.0,
    };
    let coordinates = Equatorial {
        epoch: Epoch::J2000,
        ra: Angle::from_deg(167.5),
        dec: Angle::from_deg(-21.2),
    };
    let geometric = to_horizontal(coordinates, &site, t);
    let vacuum = Atmosphere::new(0.0, 10.0, 0.4, 0.56).unwrap();
    assert_eq!(vacuum, Atmosphere::VACUUM);
    assert_eq!(
        geometric,
        to_horizontal_with_dut1(coordinates, &site, t, 0.0)
    );
    assert_eq!(
        geometric,
        to_observed_horizontal(coordinates, &site, t, 0.0, vacuum)
    );
    assert!(Atmosphere::new(1010.0, 10.0, f64::NAN, 0.56).is_none());
    assert!(Atmosphere::new(-1.0, 10.0, 0.5, 0.56).is_none());
    assert!(Atmosphere::new(0.5, 25.0, 0.8, 0.56).is_none());
    let atmosphere = Atmosphere::new(1010.0, 10.0, 0.45, 0.56).unwrap();
    for altitude in [-90.0, -15.0, 0.0, 90.0] {
        let geometric = Angle::from_deg(altitude);
        assert_eq!(atmosphere.observed_altitude(geometric), geometric);
    }
}
