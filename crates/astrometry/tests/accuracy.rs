// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T41/T47 astrometry accuracy criteria against Astropy/ERFA (`tests/gen_accuracy.py`):
//! precession and nutation within 0.05 arcsec, topocentric position with refraction within
//! 1 arcsec above 15 degrees altitude (with real UT1-UTC and polar motion in the reference), and
//! Sun/Moon twilight, rise and set crossing times.

use std::time::Duration;

use ferrosky_astrometry::ephem::{Body, position};
use ferrosky_astrometry::{
    Astrometry, Atmosphere, CrossingDirection, find_crossings, j2000_to_jnow,
    to_observed_horizontal,
};
use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

const ACCURACY: &str = include_str!("data/astropy_accuracy.csv");
const EVENTS: &str = include_str!("data/astropy_events.csv");

fn num(field: &str) -> f64 {
    field.parse().unwrap()
}

fn equatorial(ra: f64, dec: f64, epoch: Epoch) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra),
        dec: Angle::from_deg(dec),
        epoch,
    }
}

#[test]
fn precession_and_nutation_match_erfa_within_0_05_arcsec() {
    let (mut rows, mut worst) = (0, 0.0_f64);
    for line in ACCURACY.lines().filter(|l| l.starts_with("precnut,")) {
        let f: Vec<_> = line.split(',').collect();
        let t: Timestamp = f[1].parse().unwrap();
        let got = j2000_to_jnow(equatorial(num(f[2]), num(f[3]), Epoch::J2000), t);
        let dra = (got.ra - Angle::from_deg(num(f[4]))).wrap_pm180().arcsec()
            * Angle::from_deg(num(f[5])).rad().cos();
        let ddec = (got.dec - Angle::from_deg(num(f[5]))).arcsec();
        worst = worst.max(dra.hypot(ddec));
        rows += 1;
    }
    println!("precession+nutation: {rows} rows, worst {worst:.5} arcsec");
    assert!(rows >= 500);
    assert!(worst < 0.05, "{worst} arcsec");
}

#[test]
fn topocentric_with_refraction_matches_astropy_within_1_arcsec_above_15_degrees() {
    let (mut rows, mut worst_alt, mut worst_az) = (0, 0.0_f64, 0.0_f64);
    for line in ACCURACY.lines().filter(|l| l.starts_with("observed,")) {
        let f: Vec<_> = line.split(',').collect();
        let t: Timestamp = f[1].parse().unwrap();
        let site = Site {
            longitude: Angle::from_deg(num(f[5])),
            latitude: Angle::from_deg(num(f[6])),
            elevation_m: num(f[7]),
        };
        let atmosphere = Atmosphere::new(num(f[8]), num(f[9]), num(f[10]), num(f[11])).unwrap();
        let observed = to_observed_horizontal(
            equatorial(num(f[12]), num(f[13]), Epoch::J2000),
            &site,
            t,
            num(f[2]),
            atmosphere,
        );
        let d_alt = (observed.alt - Angle::from_deg(num(f[14]))).arcsec().abs();
        let d_az = (observed.az - Angle::from_deg(num(f[15])))
            .wrap_pm180()
            .arcsec()
            .abs()
            * Angle::from_deg(num(f[14])).rad().cos();
        worst_alt = worst_alt.max(d_alt);
        worst_az = worst_az.max(d_az);
        rows += 1;
    }
    println!(
        "observed: {rows} rows, worst alt {worst_alt:.4} arcsec, worst az*cos(alt) {worst_az:.4} arcsec"
    );
    assert!(rows >= 500);
    assert!(worst_alt < 1.0, "altitude {worst_alt}");
    assert!(worst_az < 1.0, "azimuth {worst_az}");
}

#[test]
fn twilight_rise_and_set_match_astropy() {
    let (mut checked, mut worst) = (0, 0.0_f64);
    for line in EVENTS.lines().skip(1) {
        let f: Vec<_> = line.split(',').collect();
        let body = if f[0] == "sun" { Body::Sun } else { Body::Moon };
        let site = Site {
            latitude: Angle::from_deg(num(f[1])),
            longitude: Angle::from_deg(num(f[2])),
            elevation_m: num(f[3]),
        };
        let threshold = Angle::from_deg(num(f[5]));
        let direction = if f[6] == "1" {
            CrossingDirection::Rising
        } else {
            CrossingDirection::Falling
        };
        let expected: i64 = f[7].parse().unwrap();
        // Search a narrow window around the reference time to keep the debug build fast.
        let start = Timestamp::from_second(expected - 600).unwrap();
        let end = Timestamp::from_second(expected + 600).unwrap();
        let found = find_crossings(start, end, Duration::from_secs(60), |time| {
            let body_position = position(body, time, Some(&site))?;
            let (orientation, _) = Astrometry::from_iers(time, None, None);
            Some(
                orientation
                    .to_horizontal(body_position.equatorial, &site)
                    .alt
                    - threshold,
            )
        })
        .unwrap();
        let best = found
            .iter()
            .filter(|c| c.direction == direction)
            .map(|c| (c.at.as_second() - expected).abs())
            .min()
            .unwrap_or_else(|| panic!("no {direction:?} crossing for {line}"));
        // The Moon moves 0.25 degrees per minute at the horizon; allow for ERFA moon98 versus
        // Astronomy Engine differences and the 1 s bisection.
        assert!(best <= 30, "{best} s off for {line}");
        worst = worst.max(best as f64);
        checked += 1;
    }
    println!("events: {checked} checked, worst {worst} s");
    assert!(checked >= 60);
}
