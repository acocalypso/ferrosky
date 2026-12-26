// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Golden vectors generated with astropy/pyerfa (see `tools/gen_astrometry_golden.py`).

use ferrosky_astrometry::{j2000_to_jnow, jnow_to_j2000, local_sidereal_time, to_horizontal};
use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

const CSV: &str = include_str!("data/astropy_m1.csv");

struct Row {
    kind: String,
    t: Timestamp,
    v: [f64; 6],
}

fn rows() -> Vec<Row> {
    CSV.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            assert_eq!(f.len(), 8, "{l}");
            let mut v = [0.0; 6];
            for (i, s) in f[2..].iter().enumerate() {
                v[i] = s.parse().unwrap();
            }
            Row {
                kind: f[0].to_string(),
                t: Timestamp::from_second(f[1].parse().unwrap()).unwrap(),
                v,
            }
        })
        .collect()
}

fn eq(ra: f64, dec: f64, epoch: Epoch) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra),
        dec: Angle::from_deg(dec),
        epoch,
    }
}

#[test]
fn golden_has_enough_rows() {
    assert!(rows().len() >= 200);
}

#[test]
fn local_sidereal_time_matches_astropy() {
    let mut n = 0;
    for r in rows().iter().filter(|r| r.kind == "lst") {
        let got = local_sidereal_time(r.t, Angle::from_deg(r.v[0]));
        let d = (got - Angle::from_deg(r.v[4])).wrap_pm180().hours() * 3600.0;
        assert!(d.abs() < 1e-5, "lst off by {d} s at {}", r.t);
        n += 1;
    }
    assert!(n >= 50);
}

#[test]
fn j2000_jnow_matches_erfa() {
    let mut n = 0;
    for r in rows().iter().filter(|r| r.kind == "pre") {
        let got = j2000_to_jnow(eq(r.v[2], r.v[3], Epoch::J2000), r.t);
        let dra = (got.ra - Angle::from_deg(r.v[4])).wrap_pm180().arcsec()
            * Angle::from_deg(r.v[5]).rad().cos();
        let ddec = (got.dec - Angle::from_deg(r.v[5])).arcsec();
        assert!(
            dra.abs() < 0.001 && ddec.abs() < 0.001,
            "{dra} {ddec} at {}",
            r.t
        );
        let back = jnow_to_j2000(got, r.t);
        assert!((back.dec.deg() - r.v[3]).abs() * 3600.0 < 1e-3);
        n += 1;
    }
    assert!(n >= 50);
}

#[test]
fn horizontal_matches_erfa() {
    let mut n = 0;
    for r in rows().iter().filter(|r| r.kind == "hor") {
        let site = Site {
            latitude: Angle::from_deg(r.v[1]),
            longitude: Angle::from_deg(r.v[0]),
            elevation_m: 0.0,
        };
        let h = to_horizontal(eq(r.v[2], r.v[3], Epoch::J2000), &site, r.t);
        let dalt = (h.alt - Angle::from_deg(r.v[4])).arcsec();
        let daz = (h.az - Angle::from_deg(r.v[5])).wrap_pm180().arcsec() * h.alt.rad().cos();
        assert!(
            dalt.abs() < 0.001 && daz.abs() < 0.001,
            "{dalt} {daz} at {}",
            r.t
        );
        n += 1;
    }
    assert!(n >= 50);
}
