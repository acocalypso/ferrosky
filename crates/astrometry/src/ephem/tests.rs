// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/comets.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/solar-system.test.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e tests/standalone-solar-system.test.js

//! Numeric comparisons against the vendored Celestia Atlas JavaScript implementation.

use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use super::catalog::{OBJECT_COUNT, bundled_comets, comet_positions, search_comets};
use super::{Body, CometElements, comet_position, comets::propagate_comet, position};

fn angular_separation(actual: Equatorial, ra_deg: f64, dec_deg: f64) -> f64 {
    let dec_delta = actual.dec.rad() - dec_deg.to_radians();
    let ra_delta = actual.ra.rad() - ra_deg.to_radians();
    let half = (dec_delta * 0.5).sin().powi(2)
        + actual.dec.rad().cos() * dec_deg.to_radians().cos() * (ra_delta * 0.5).sin().powi(2);
    (2.0 * half.sqrt().asin()).to_degrees() * 3600.0
}

fn observation(cells: &[&str]) -> (Timestamp, Site) {
    let cell = |i: usize| cells[i].parse().unwrap();
    (
        cells[0].parse().unwrap(),
        Site {
            latitude: Angle::from_deg(cell(1)),
            longitude: Angle::from_deg(cell(2)),
            elevation_m: cell(3),
        },
    )
}

#[test]
fn all_bodies_match_atlas_reference_vectors() {
    // getSolarSystemObjects and getJupiterMoonObjects evaluated offline on five epochs/sites.
    let data = include_str!("bodies.csv");
    for line in data.lines().skip(1) {
        let fields: Vec<_> = line.split(',').collect();
        let number = |i: usize| fields[i].parse::<f64>().unwrap();
        let (time, site) = observation(&fields);
        let body = Body::ALL
            .into_iter()
            .find(|body| body.name() == fields[4])
            .unwrap();
        let model = position(body, time, Some(&site)).unwrap();
        assert_eq!(model.equatorial.epoch, Epoch::J2000);
        let separation = angular_separation(model.equatorial, number(5), number(6));
        assert!(separation < 0.01, "{line}: {separation} arcsec, {model:?}");
        assert!(
            (model.distance_au - number(7)).abs() < 1e-7,
            "{line}: {model:?}"
        );
        assert!(
            (model.magnitude.unwrap() - number(8)).abs() < 1e-6,
            "{line}: {model:?}"
        );
        if fields[9].is_empty() {
            assert_eq!(model.phase_fraction, None);
        } else {
            assert!(
                (model.phase_fraction.unwrap() - number(9)).abs() < 1e-7,
                "{line}: {model:?}"
            );
        }
    }
}

#[test]
fn comet_elements_match_atlas_reference_vectors() {
    // getCometObjects with synthetic orbital elements and the same observation sites.
    let data = include_str!("comet_orbits.csv");
    for line in data.lines().skip(1) {
        let fields: Vec<_> = line.split(',').collect();
        let num = |i: usize| fields[i].parse::<f64>().unwrap();
        let (time, site) = observation(&fields);
        let elements = CometElements {
            perihelion_tt: num(4),
            q_au: num(5),
            eccentricity: num(6),
            argument_perihelion: Angle::from_deg(num(7)),
            ascending_node: Angle::from_deg(num(8)),
            inclination: Angle::from_deg(num(9)),
            absolute_magnitude: Some(num(10)),
            slope: Some(num(11)),
        };
        let model = comet_position(&elements, time, Some(&site)).unwrap();
        let separation = angular_separation(model.equatorial, num(12), num(13));
        assert!(separation < 0.01, "{line}: {separation} arcsec, {model:?}");
        assert!(
            (model.distance_au - num(14)).abs() < 1e-9,
            "{line}: {model:?}"
        );
        assert!(
            (model.heliocentric_distance_au - num(15)).abs() < 1e-9,
            "{line}: {model:?}"
        );
        assert!(
            (model.magnitude.unwrap() - num(16)).abs() < 1e-8,
            "{line}: {model:?}"
        );
    }
}

#[test]
fn propagation_is_symmetric_around_perihelion_for_all_conic_classes() {
    for eccentricity in [0.5, 1.0, 1.5] {
        let elements = CometElements {
            perihelion_tt: 100.0,
            q_au: 0.75,
            eccentricity,
            argument_perihelion: Angle::ZERO,
            ascending_node: Angle::ZERO,
            inclination: Angle::ZERO,
            absolute_magnitude: None,
            slope: None,
        };
        let at = propagate_comet(&elements, 100.0).unwrap();
        assert_eq!(at.x_au.to_bits(), 0.75_f64.to_bits());
        assert_eq!(at.y_au.to_bits(), 0.0_f64.to_bits());
        let before = propagate_comet(&elements, 50.0).unwrap();
        let after = propagate_comet(&elements, 150.0).unwrap();
        assert!((before.x_au - after.x_au).abs() < 1e-11);
        assert!((before.y_au + after.y_au).abs() < 1e-11);
        assert!((before.distance_au - after.distance_au).abs() < 1e-11);
        assert!(
            propagate_comet(
                &CometElements {
                    q_au: 0.0,
                    ..elements
                },
                100.0
            )
            .is_none()
        );
    }
}

fn berlin() -> Site {
    Site {
        latitude: Angle::from_deg(52.52),
        longitude: Angle::from_deg(13.405),
        elevation_m: 40.0,
    }
}

fn separation_deg(a: Equatorial, ra_deg: f64, dec_deg: f64) -> f64 {
    angular_separation(a, ra_deg, dec_deg) / 3600.0
}

fn equatorial_deg(a: Equatorial) -> (f64, f64) {
    (a.ra.deg(), a.dec.deg())
}

#[test]
fn returns_the_searchable_sun_moon_planets_and_pluto_in_j2000() {
    let at: Timestamp = "2024-02-29T00:00:00Z".parse().unwrap();
    let names: Vec<_> = Body::ALL.iter().take(10).map(|b| b.name()).collect();
    assert_eq!(
        names,
        [
            "Sun", "Moon", "Mercury", "Venus", "Mars", "Jupiter", "Saturn", "Uranus", "Neptune",
            "Pluto"
        ]
    );
    for body in Body::ALL {
        let p = position(body, at, Some(&berlin())).unwrap();
        assert_eq!(p.equatorial.epoch, Epoch::J2000);
        let (ra, dec) = equatorial_deg(p.equatorial);
        assert!((0.0..360.0).contains(&ra), "{body:?} {ra}");
        assert!((-90.0..=90.0).contains(&dec));
        assert!(p.magnitude.is_some_and(f64::is_finite));
    }
}

#[test]
fn matches_a_topocentric_jpl_horizons_mars_fixture_within_one_arcminute() {
    let at: Timestamp = "2024-02-29T00:00:00Z".parse().unwrap();
    let mars = position(Body::Mars, at, Some(&berlin())).unwrap();
    // JPL Horizons observer ephemeris, Berlin, ICRF/J2000: RA 20 58 19.48, Dec -18 15 34.4.
    let ra = 15.0 * (20.0 + 58.0 / 60.0 + 19.48 / 3600.0);
    let dec = -(18.0 + 15.0 / 60.0 + 34.4 / 3600.0);
    assert!(separation_deg(mars.equatorial, ra, dec) < 1.0 / 60.0);
}

#[test]
fn updates_moving_objects_with_time_and_observer_parallax() {
    let at: Timestamp = "2024-02-29T00:00:00Z".parse().unwrap();
    let tomorrow = Timestamp::from_second(at.as_second() + 86_400).unwrap();
    let antipode = Site {
        latitude: Angle::from_deg(-52.52),
        longitude: Angle::from_deg(-166.595),
        elevation_m: 40.0,
    };
    let now = position(Body::Moon, at, Some(&berlin()))
        .unwrap()
        .equatorial;
    let later = position(Body::Moon, tomorrow, Some(&berlin()))
        .unwrap()
        .equatorial;
    let far = position(Body::Moon, at, Some(&antipode))
        .unwrap()
        .equatorial;
    let (ra, dec) = equatorial_deg(later);
    assert!(separation_deg(now, ra, dec) > 5.0);
    let (ra, dec) = equatorial_deg(far);
    assert!(separation_deg(now, ra, dec) > 1.0);
}

#[test]
fn rejects_invalid_observer_inputs() {
    let at: Timestamp = "2024-02-29T00:00:00Z".parse().unwrap();
    let site = Site {
        latitude: Angle::from_deg(91.0),
        longitude: Angle::ZERO,
        elevation_m: 0.0,
    };
    assert!(position(Body::Sun, at, Some(&site)).is_none());
}

#[test]
fn jupiter_moons_match_jpl_horizons_for_io() {
    let at: Timestamp = "2024-02-29T00:00:00Z".parse().unwrap();
    let io = position(Body::Io, at, Some(&berlin())).unwrap().equatorial;
    // JPL Horizons target 501, Berlin, ICRF/J2000: RA 02 34 41.61, Dec +14 11 28.9.
    let ra = 15.0 * (2.0 + 34.0 / 60.0 + 41.61 / 3600.0);
    let dec = 14.0 + 11.0 / 60.0 + 28.9 / 3600.0;
    assert!(separation_deg(io, ra, dec) < 1.0 / 60.0);
    // Satellite offset from Jupiter against Horizons (599 and 501), tested separately so Io at
    // Jupiter's centre cannot pass.
    let jupiter = position(Body::Jupiter, at, Some(&berlin()))
        .unwrap()
        .equatorial;
    let (io_ra, io_dec) = equatorial_deg(io);
    let (jup_ra, jup_dec) = equatorial_deg(jupiter);
    assert!(((io_ra - jup_ra) - (38.673_362_697 - 38.683_921_472)).abs() < 5.0 / 3600.0);
    assert!(((io_dec - jup_dec) - (14.191_361_008 - 14.193_419_863)).abs() < 5.0 / 3600.0);
    let later = Timestamp::from_second(at.as_second() + 6 * 3600).unwrap();
    let io_later = position(Body::Io, later, Some(&berlin()))
        .unwrap()
        .equatorial;
    let (ra, dec) = equatorial_deg(io_later);
    assert!(separation_deg(io, ra, dec) > 0.01);
    for body in [Body::Io, Body::Europa, Body::Ganymede, Body::Callisto] {
        assert!(
            position(body, at, Some(&berlin()))
                .unwrap()
                .phase_fraction
                .is_none()
        );
    }
}

#[test]
fn packages_the_complete_pinned_mpc_comet_catalogue() {
    assert_eq!(bundled_comets().len(), OBJECT_COUNT);
    assert_eq!(OBJECT_COUNT, 1214);
    assert!(bundled_comets().iter().any(|c| c.name == "1P/Halley"));
    assert!(bundled_comets().iter().any(|c| c.name == "12P/Pons-Brooks"));
    assert_eq!(search_comets("pons-brooks").count(), 1);
    assert_eq!(search_comets("").count(), OBJECT_COUNT);
}

#[test]
fn validates_replacement_comet_elements() {
    let source = bundled_comets()[0].elements;
    assert!(source.is_valid());
    assert!(
        !CometElements {
            q_au: 0.0,
            ..source
        }
        .is_valid()
    );
    assert!(
        !CometElements {
            eccentricity: -0.1,
            ..source
        }
        .is_valid()
    );
    assert!(
        !CometElements {
            perihelion_tt: f64::NAN,
            ..source
        }
        .is_valid()
    );
}

#[test]
fn matches_a_topocentric_jpl_horizons_12p_fixture_within_one_arcminute() {
    let at: Timestamp = "2024-04-01T00:00:00Z".parse().unwrap();
    let record = bundled_comets()
        .iter()
        .find(|c| c.name == "12P/Pons-Brooks")
        .unwrap();
    let position = comet_position(&record.elements, at, Some(&berlin())).unwrap();
    // JPL Horizons record 90000224, Berlin, ICRF/J2000: RA 02 09 13.75, Dec +23 03 34.9.
    let ra = 15.0 * (2.0 + 9.0 / 60.0 + 13.75 / 3600.0);
    let dec = 23.0 + 3.0 / 60.0 + 34.9 / 3600.0;
    assert!(separation_deg(position.equatorial, ra, dec) < 1.0 / 60.0);
}

#[test]
fn returns_searchable_topocentric_j2000_comet_targets() {
    let at: Timestamp = "2024-04-01T00:00:00Z".parse().unwrap();
    let all = comet_positions(at, Some(&berlin()), "", None, usize::MAX);
    assert_eq!(all.len(), OBJECT_COUNT);
    for (_, p) in all.iter().take(25) {
        assert_eq!(p.equatorial.epoch, Epoch::J2000);
        let (ra, dec) = equatorial_deg(p.equatorial);
        assert!((0.0..360.0).contains(&ra) && (-90.0..=90.0).contains(&dec));
        assert!(p.distance_au > 0.0);
    }
    let bright = comet_positions(at, Some(&berlin()), "", Some(10.0), usize::MAX);
    assert!(!bright.is_empty() && bright.len() < all.len());
    assert!(bright.iter().all(|(_, p)| p.magnitude.unwrap() <= 10.0));
    assert_eq!(comet_positions(at, None, "", None, 5).len(), 5);
}
