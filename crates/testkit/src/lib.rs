// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Test kit: daemon spawner and HTTP client.

pub mod client;
pub mod daemon;
pub mod group;

/// Three fields near zenith, west of the meridian to avoid a flip during a short run.
/// Site is (latitude, east longitude) in degrees.
#[must_use]
pub fn scheduler_projects_at_zenith(
    now: jiff::Timestamp,
    site: (f64, f64),
) -> [serde_json::Value; 3] {
    use serde_json::json;
    let lst = ferrosky_astrometry::coords_atlas::local_sidereal_degrees(now, site.1);
    [("A",10.),("B",12.),("C",14.)].map(|(name,west)|json!({
        "name":name,"minimumTimeMinutes":1,"constraints":{"useHorizon":false},
        "targets":[{"name":name,"coordinates":{"raDeg":(lst-west).rem_euclid(360.),"decDeg":site.0},
          "goals":(["L","R"]).map(|filter|json!({"filter":filter,"exposureS":1.0,"wanted":1,"twilight":{"level":"any"}}))}]
    }))
}
