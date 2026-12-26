// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bright deep-sky objects that stand high in tonight's darkness, for a first idea what to
//! photograph.

use ferrosky_client::Client;
use ferrosky_proto::{
    Timestamp,
    catalog::{CatalogObjectDto, CatalogQuery},
    night::DarkWindow,
};

/// Objects shown.
const COUNT: usize = 4;
/// Lowest useful culmination during darkness, degrees.
const MIN_ALTITUDE_DEG: f64 = 30.0;
/// Step of the altitude samples, seconds.
const STEP_S: i64 = 600;

/// A suggested object.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Suggestion {
    pub(super) name: String,
    /// When it stands highest during tonight's darkness.
    pub(super) highest: Timestamp,
}

/// Greenwich mean sidereal time in degrees (accurate to about a second of time).
fn gmst_deg(unix_s: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let since_j2000_days = (unix_s - 946_728_000) as f64 / 86_400.0;
    (280.460_618_37 + 360.985_647_366_29 * since_j2000_days).rem_euclid(360.0)
}

fn altitude_deg(ra_deg: f64, dec_deg: f64, site: (f64, f64), unix_s: i64) -> f64 {
    let (latitude, longitude) = site;
    let hour_angle = (gmst_deg(unix_s) + longitude - ra_deg).to_radians();
    let (dec, latitude) = (dec_deg.to_radians(), latitude.to_radians());
    (dec.sin() * latitude.sin() + dec.cos() * latitude.cos() * hour_angle.cos())
        .asin()
        .to_degrees()
}

/// The moment of the highest altitude inside the dark windows.
fn highest(ra_deg: f64, dec_deg: f64, site: (f64, f64), dark: &[DarkWindow]) -> Option<(i64, f64)> {
    dark.iter()
        .flat_map(|window| {
            let (start, end) = (window.start.0.as_second(), window.end.0.as_second());
            (start..end)
                .step_by(usize::try_from(STEP_S).unwrap_or(600))
                .chain([end])
        })
        .map(|at| (at, altitude_deg(ra_deg, dec_deg, site, at)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Bright and large objects first; both count about the same.
fn rank(object: &CatalogObjectDto) -> f64 {
    object.magnitude.unwrap_or(99.0) - object.size_arcmin.unwrap_or(1.0).max(1.0).log2()
}

fn choose(
    mut objects: Vec<CatalogObjectDto>,
    site: (f64, f64),
    dark: &[DarkWindow],
) -> Vec<Suggestion> {
    objects.sort_by(|a, b| rank(a).total_cmp(&rank(b)));
    objects
        .into_iter()
        .filter_map(|object| {
            let place = object.coordinates.as_ref()?;
            let (at, altitude) = highest(place.ra_deg, place.dec_deg, site, dark)?;
            (altitude >= MIN_ALTITUDE_DEG).then_some(())?;
            let name = if object.name == object.id {
                object.id
            } else {
                format!("{}, {}", object.id, object.name)
            };
            Some(Suggestion {
                name,
                highest: Timestamp(jiff::Timestamp::from_second(at).ok()?),
            })
        })
        .take(COUNT)
        .collect()
}

/// Suggestions for tonight. Empty when the daemon has no catalogue or it does not get dark.
pub(super) async fn load(
    client: &Client,
    site: (f64, f64),
    dark: &[DarkWindow],
) -> Vec<Suggestion> {
    let query = CatalogQuery {
        max_magnitude: Some(8.5),
        min_size_arcmin: Some(8.0),
        visible_tonight: Some(true),
        limit: Some(400),
        ..CatalogQuery::default()
    };
    match client.catalog_query(&query).await {
        Ok(objects) => choose(objects, site, dark),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUNICH: (f64, f64) = (48.137, 11.575);

    fn window(start: &str, end: &str) -> DarkWindow {
        DarkWindow {
            start: Timestamp(start.parse().unwrap()),
            end: Timestamp(end.parse().unwrap()),
        }
    }

    #[test]
    fn sidereal_time_and_altitude_match_reference_values() {
        // GMST at J2000.0 (2000-01-01 12:00 UT) is 18h 41m 50.5s.
        assert!((gmst_deg(946_728_000) - 280.460_6).abs() < 1e-3);
        // A body at the zenith declination culminates at 90 degrees.
        let at = 1_797_970_000;
        let transit_ra = (gmst_deg(at) + MUNICH.1).rem_euclid(360.0);
        assert!((altitude_deg(transit_ra, MUNICH.0, MUNICH, at) - 90.0).abs() < 1e-6);
        // One sidereal day later it stands there again.
        let again = altitude_deg(transit_ra, MUNICH.0, MUNICH, at + 86_164);
        assert!((again - 90.0).abs() < 0.1);
    }

    #[test]
    fn orion_is_suggested_in_winter_and_objects_that_stay_low_are_not() {
        let object = |id: &str, name: &str, ra: f64, dec: f64, magnitude: f64, size: f64| {
            serde_json::from_value::<CatalogObjectDto>(serde_json::json!({
                "id": id, "name": name, "aliases": [], "objectType": "nebula",
                "coordinates": {"raDeg": ra, "decDeg": dec, "epoch": "j2000"},
                "magnitude": magnitude, "sizeArcmin": size, "constellation": null, "details": {}
            }))
            .unwrap()
        };
        let objects = vec![
            object("M13", "M13", 250.42, 36.46, 5.8, 20.0),
            object("M7", "Ptolemy Cluster", 268.46, -34.79, 3.3, 80.0),
            object("M42", "Orion Nebula", 83.82, -5.39, 4.0, 85.0),
            object("M31", "Andromeda Galaxy", 10.68, 41.27, 3.4, 190.0),
        ];
        let dark = [window("2026-12-22T17:17:00Z", "2026-12-23T05:07:00Z")];
        let found = choose(objects, MUNICH, &dark);
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["M31, Andromeda Galaxy", "M42, Orion Nebula", "M13"]);
        // Orion culminates around local midnight in December.
        let hour = found[1].highest.0.to_string();
        assert!(
            hour.starts_with("2026-12-22T22") || hour.starts_with("2026-12-22T23"),
            "{hour}"
        );
        assert_eq!(choose(Vec::new(), MUNICH, &dark).len(), 0);
        assert!(highest(10.0, 40.0, MUNICH, &[]).is_none());
    }
}
