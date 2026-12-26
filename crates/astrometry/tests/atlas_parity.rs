// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Parity of the shared ephemeris against the Celestia Atlas JavaScript (astronomy-engine
//! 2.1.19) over 1990-2050, several observing sites, all bodies and a spread of real comets.
//! Fixtures come from `tools/ephem-fixtures/gen_ephem.mjs`.

use ferrosky_astrometry::ephem::{Body, CometElements, comet_position, position};
use ferrosky_core::coords::{Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

fn separation_arcsec(a: Equatorial, ra_deg: f64, dec_deg: f64) -> f64 {
    let dd = a.dec.rad() - dec_deg.to_radians();
    let dr = a.ra.rad() - ra_deg.to_radians();
    let h = (dd * 0.5).sin().powi(2)
        + a.dec.rad().cos() * dec_deg.to_radians().cos() * (dr * 0.5).sin().powi(2);
    (2.0 * h.sqrt().asin()).to_degrees() * 3600.0
}

fn site(lat: &str, lon: &str, elev: &str) -> Site {
    Site {
        latitude: Angle::from_deg(lat.parse().unwrap()),
        longitude: Angle::from_deg(lon.parse().unwrap()),
        elevation_m: elev.parse().unwrap(),
    }
}

#[test]
fn bodies_match_atlas_over_1990_2050() {
    let data = include_str!("data/atlas_bodies.csv");
    // (max separation arcsec, max magnitude diff, max phase diff) per class.
    let mut worst = [("sun", 0.0_f64); 5];
    let classes = ["sun", "moon", "planet", "pluto", "jovian-moon"];
    for (slot, name) in worst.iter_mut().zip(classes) {
        slot.0 = name;
    }
    let mut max_mag = 0.0_f64;
    let mut max_phase = 0.0_f64;
    let mut max_dist = 0.0_f64;
    let mut rows = 0;
    for line in data.lines().skip(1) {
        let f: Vec<_> = line.split(',').collect();
        let n = |i: usize| f[i].parse::<f64>().unwrap();
        let body = Body::ALL.into_iter().find(|b| b.name() == f[4]).unwrap();
        let model = position(
            body,
            f[0].parse::<Timestamp>().unwrap(),
            Some(&site(f[1], f[2], f[3])),
        )
        .unwrap();
        let sep = separation_arcsec(model.equatorial, n(5), n(6));
        let class = match body {
            Body::Sun => 0,
            Body::Moon => 1,
            Body::Pluto => 3,
            Body::Io | Body::Europa | Body::Ganymede | Body::Callisto => 4,
            _ => 2,
        };
        worst[class].1 = worst[class].1.max(sep);
        max_dist = max_dist.max(((model.distance_au - n(7)) / n(7)).abs());
        max_mag = max_mag.max((model.magnitude.unwrap() - n(8)).abs());
        if f[9].is_empty() {
            assert!(model.phase_fraction.is_none(), "{line}");
        } else {
            max_phase = max_phase.max((model.phase_fraction.unwrap() - n(9)).abs());
        }
        rows += 1;
    }
    println!(
        "{rows} rows; worst separation arcsec {worst:?}; rel distance {max_dist:e}; mag {max_mag:e}; phase {max_phase:e}"
    );
    for (name, sep) in worst {
        let limit = 1e-3; // port is bit-faithful; spec allows 1" (5" Moon)
        assert!(sep <= limit, "{name}: {sep} arcsec");
    }
    assert!(max_dist < 1e-9, "distance {max_dist}");
    assert!(max_mag < 1e-6, "magnitude {max_mag}");
    assert!(max_phase < 1e-7, "phase {max_phase}");
}

#[test]
fn comets_match_atlas_over_1990_2050() {
    let data = include_str!("data/atlas_comets.csv");
    let mut max_sep = 0.0_f64;
    let mut max_mag = 0.0_f64;
    let mut rows = 0;
    for line in data.lines().skip(1) {
        let f: Vec<_> = line.split(',').collect();
        let n = |i: usize| f[i].parse::<f64>().unwrap();
        let opt = |i: usize| f[i].parse::<f64>().ok();
        let elements = CometElements {
            perihelion_tt: n(1),
            q_au: n(2),
            eccentricity: n(3),
            argument_perihelion: Angle::from_deg(n(4)),
            ascending_node: Angle::from_deg(n(5)),
            inclination: Angle::from_deg(n(6)),
            absolute_magnitude: opt(7),
            slope: opt(8),
        };
        let model = comet_position(
            &elements,
            f[9].parse::<Timestamp>().unwrap(),
            Some(&site(f[10], f[11], f[12])),
        )
        .unwrap();
        max_sep = max_sep.max(separation_arcsec(model.equatorial, n(13), n(14)));
        assert!(
            (model.distance_au - n(15)).abs() < 1e-8 * n(15).max(1.0),
            "{line}"
        );
        assert!(
            (model.heliocentric_distance_au - n(16)).abs() < 1e-8 * n(16).max(1.0),
            "{line}"
        );
        match (model.magnitude, opt(17)) {
            (Some(a), Some(b)) => max_mag = max_mag.max((a - b).abs()),
            (None, None) => {}
            other => panic!("{line}: {other:?}"),
        }
        rows += 1;
    }
    println!("{rows} comet rows; worst separation {max_sep} arcsec; magnitude {max_mag:e}");
    assert!(max_sep <= 1e-3, "{max_sep}"); // spec allows 5"
    assert!(max_mag < 1e-6, "{max_mag}");
}
