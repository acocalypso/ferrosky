// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sky windows against astropy reference values (`tools/scheduler-reference/reference.py`).

use std::time::Duration;

use ferrosky_astrometry::ephem::{Body, position};
use ferrosky_astrometry::night::{SolarLevel, solar_crossings};
use ferrosky_astrometry::{Crossing, CrossingDirection};
use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use ferrosky_scheduler::interval::IntervalSet;
use ferrosky_scheduler::sky::moon::{moon_age_days, moon_interval, moon_sample, separation_deg};
use ferrosky_scheduler::sky::{NightContext, SiteModel, target_windows};
use ferrosky_scheduler::{MoonAvoidance, Project};
use ferrosky_sequencer::build::J2000;
use jiff::Timestamp;
use serde_json::{Value, json};

const REFERENCE: &str = include_str!("fixtures/reference_night.json");

fn reference() -> Value {
    serde_json::from_str(REFERENCE).unwrap()
}

fn site() -> SiteModel {
    SiteModel {
        site: Site {
            latitude: Angle::from_deg(48.137),
            longitude: Angle::from_deg(11.575),
            elevation_m: 520.0,
        },
        horizon: Vec::new(),
        iers: None,
        flip_pause: None,
    }
}

fn unix(value: &Value) -> Timestamp {
    let seconds = value.as_f64().unwrap();
    Timestamp::from_nanosecond((seconds * 1e9) as i128).unwrap()
}

fn numbers(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

fn context(night: &Value) -> NightContext {
    let start = unix(&night["startUnix"]);
    let ctx = NightContext::compute(
        &site(),
        start
            .checked_add(jiff::SignedDuration::from_hours(2))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        ctx.night.start, start,
        "same observing night as the reference"
    );
    assert_eq!(ctx.night.end, unix(&night["endUnix"]));
    ctx
}

fn crossings(value: &Value) -> Vec<Crossing> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|c| Crossing {
            at: unix(&c["unix"]),
            direction: if c["dir"] == "rising" {
                CrossingDirection::Rising
            } else {
                CrossingDirection::Falling
            },
        })
        .collect()
}

/// Assert two interval sets have the same edges within `seconds`.
fn assert_same_edges(label: &str, ours: &IntervalSet, theirs: &IntervalSet, seconds: i64) {
    assert_eq!(
        ours.intervals().len(),
        theirs.intervals().len(),
        "{label}: {ours:?} vs {theirs:?}"
    );
    for (a, b) in ours.intervals().iter().zip(theirs.intervals()) {
        for (x, y) in a.iter().zip(b) {
            let difference = (x.as_second() - y.as_second()).abs();
            assert!(difference <= seconds, "{label}: edge off by {difference} s");
        }
    }
}

fn project(ra: f64, dec: f64, moon: MoonAvoidance) -> Project {
    let mut project: Project = serde_json::from_value(json!({
        "name": "reference",
        "constraints": {"minAltitudeDeg": 30.0, "useHorizon": false},
        "targets": [{
            "name": "t",
            "coordinates": {"raDeg": ra, "decDeg": dec},
            "goals": [{"exposureS": 60.0, "wanted": 1, "twilight": {"level": "any"}}]
        }]
    }))
    .unwrap();
    project.targets[0].goals[0].moon = moon;
    project
}

#[test]
fn twilight_spans_match_astropy() {
    let reference = reference();
    for night in reference["nights"].as_array().unwrap() {
        let ctx = context(night);
        let (start, end) = (ctx.night.start, ctx.night.end);
        for (name, level, index) in [
            ("astronomical", SolarLevel::Astronomical, Some(0)),
            ("nautical", SolarLevel::Nautical, Some(1)),
            ("civil", SolarLevel::Civil, Some(2)),
            ("horizon", SolarLevel::Horizon, None),
        ] {
            let sun = &night["sun"][name];
            let above = sun["aboveAtStart"].as_bool().unwrap();
            let bright =
                IntervalSet::from_crossings(start, end, above, &crossings(&sun["crossings"]));
            let dark = IntervalSet::span(start, end).subtract(&bright);
            let label = format!("{} {name}", night["date"]);
            if let Some(index) = index {
                assert_same_edges(&label, &ctx.twilight[index], &dark, 60);
            } else {
                let ours = solar_crossings(&ctx.night, &site().site, None, level).unwrap();
                let theirs = crossings(&sun["crossings"]);
                assert_eq!(ours.len(), theirs.len(), "{label}");
                for (a, b) in ours.iter().zip(&theirs) {
                    assert_eq!(a.direction, b.direction);
                    assert!((a.at.as_second() - b.at.as_second()).abs() <= 60, "{label}");
                }
            }
        }
    }
}

#[test]
fn altitude_window_matches_astropy() {
    let reference = reference();
    let site = site();
    for night in reference["nights"].as_array().unwrap() {
        let ctx = context(night);
        for (name, target) in night["targets"].as_object().unwrap() {
            let (ra, dec) = (
                target["raDeg"].as_f64().unwrap(),
                target["decDeg"].as_f64().unwrap(),
            );
            let found = target_windows(
                &ctx,
                &site,
                &project(ra, dec, MoonAvoidance::default()),
                &project(ra, dec, MoonAvoidance::default()).targets[0],
            )
            .unwrap();
            let theirs = IntervalSet::from_crossings(
                ctx.night.start,
                ctx.night.end,
                target["aboveAtStart30"].as_bool().unwrap(),
                &crossings(&target["crossings30"]),
            );
            assert_same_edges(
                &format!("{} {name}", night["date"]),
                &found.altitude_ok,
                &theirs,
                60,
            );
            // The altitude curve itself agrees to a few arcseconds' worth of aberration.
            let curve = ferrosky_scheduler::sky::altitude_curve(
                &site,
                J2000 {
                    ra_deg: ra,
                    dec_deg: dec,
                },
                &ctx.night,
                Duration::from_secs(300),
            );
            let expected = numbers(&target["altDeg"]);
            assert_eq!(curve.len(), expected.len());
            for ((_, alt, _), reference) in curve.iter().zip(&expected) {
                assert!(
                    (alt - reference).abs() < 0.05,
                    "{name}: {alt} vs {reference}"
                );
            }
        }
    }
}

#[test]
fn transit_matches_astropy() {
    let reference = reference();
    let site = site();
    for night in reference["nights"].as_array().unwrap() {
        let ctx = context(night);
        for (name, target) in night["targets"].as_object().unwrap() {
            let (ra, dec) = (
                target["raDeg"].as_f64().unwrap(),
                target["decDeg"].as_f64().unwrap(),
            );
            if dec.abs() > 85.0 {
                // Aberration (about 20 arcsec) moves the right ascension of a point 0.7 degrees
                // from the pole by minutes of time; the astropy frame includes it, ours does not.
                continue;
            }
            let project = project(ra, dec, MoonAvoidance::default());
            let found = target_windows(&ctx, &site, &project, &project.targets[0]).unwrap();
            let first = unix(&target["transitsUnix"][0]);
            let ours = found.transit.unwrap();
            assert!(
                (ours.as_second() - first.as_second()).abs() <= 60,
                "{} {name}: {ours} vs {first}",
                night["date"]
            );
        }
    }
}

#[test]
fn moon_age_and_separation_match_astropy() {
    let reference = reference();
    let site = site();
    for night in reference["nights"].as_array().unwrap() {
        let ctx = context(night);
        let moon = &night["moon"];
        let times: Vec<_> = moon["unix"].as_array().unwrap().iter().map(unix).collect();
        let ages = numbers(&moon["ageDays"]);
        let alts = numbers(&moon["altDeg"]);
        let illumination = numbers(&moon["illumination"]);
        for (i, &at) in times.iter().enumerate() {
            let age = moon_age_days(at, &site).unwrap();
            assert!((age - ages[i]).abs() < 0.2, "age {age} vs {}", ages[i]);
            let state = moon_sample(&ctx, &site, at).unwrap();
            assert!(
                (state.alt_deg - alts[i]).abs() < 0.2,
                "alt {} vs {}",
                state.alt_deg,
                alts[i]
            );
            let phase = position(Body::Moon, at, None)
                .unwrap()
                .phase_fraction
                .unwrap();
            assert!(
                (phase - illumination[i]).abs() < 0.02,
                "illumination {phase} vs {}",
                illumination[i]
            );
            for target in night["targets"].as_object().unwrap().values() {
                let separation = separation_deg(
                    state.ra_deg,
                    state.dec_deg,
                    target["raDeg"].as_f64().unwrap(),
                    target["decDeg"].as_f64().unwrap(),
                );
                let expected = numbers(&target["moonSeparationDeg"])[i];
                assert!(
                    (separation - expected).abs() < 0.2,
                    "separation {separation} vs {expected}"
                );
            }
        }
    }
}

#[test]
fn moon_interval_matches_reference_samples() {
    let reference = reference();
    let site = site();
    let moon = MoonAvoidance {
        enabled: true,
        separation_deg: 60.0,
        width_days: 7.0,
        relax: None,
        must_be_down: false,
    };
    let mut checked = 0;
    for night in reference["nights"].as_array().unwrap() {
        let ctx = context(night);
        let times: Vec<_> = night["moon"]["unix"]
            .as_array()
            .unwrap()
            .iter()
            .map(unix)
            .collect();
        let required = numbers(&night["moon"]["requiredSeparationDeg"]);
        for target in night["targets"].as_object().unwrap().values() {
            let coordinates = J2000 {
                ra_deg: target["raDeg"].as_f64().unwrap(),
                dec_deg: target["decDeg"].as_f64().unwrap(),
            };
            let allowed = moon_interval(&ctx, &site, coordinates, &moon).unwrap();
            let separations = numbers(&target["moonSeparationDeg"]);
            for (i, &at) in times.iter().enumerate().take(times.len() - 1) {
                let margin = separations[i] - required[i];
                if margin.abs() < 0.5 {
                    continue;
                }
                assert_eq!(
                    allowed.contains(at),
                    margin > 0.0,
                    "{} at {at}: margin {margin}",
                    night["date"]
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 500, "{checked} samples compared");
}
