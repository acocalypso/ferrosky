// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observing site section.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range, push};

/// A point of the local horizon profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HorizonPoint {
    /// Azimuth in degrees, [0, 360).
    pub azimuth_deg: f64,
    /// Horizon altitude in degrees.
    pub altitude_deg: f64,
}

/// Observing site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SiteSettings {
    /// Site name.
    pub name: String,
    /// Observer (person) name written as FITS `OBSERVER`; empty to omit.
    pub observer: String,
    /// Observatory name written as FITS `OBSERVAT`; empty to omit.
    pub observatory: String,
    /// Geodetic latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Elevation above sea level in metres.
    pub elevation_m: f64,
    /// Horizon profile.
    pub horizon: Vec<HorizonPoint>,
}

impl Default for SiteSettings {
    fn default() -> Self {
        Self {
            name: "Backyard".into(),
            observer: String::new(),
            observatory: String::new(),
            latitude_deg: 48.137,
            longitude_deg: 11.575,
            elevation_m: 520.0,
            horizon: Vec::new(),
        }
    }
}

impl SiteSettings {
    /// Whether someone entered a site: name or position differ from the example of a new profile.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        let example = Self::default();
        let place = |site: &Self| {
            [site.latitude_deg, site.longitude_deg, site.elevation_m].map(f64::to_bits)
        };
        self.name != example.name || place(self) != place(&example)
    }

    /// Range violations of this site, with pointers relative to the site object (empty = valid).
    #[must_use]
    pub fn violations(&self) -> Vec<Violation> {
        let mut out = Vec::new();
        self.validate("", &mut out);
        out
    }

    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(out, p, "latitudeDeg", self.latitude_deg, -90.0, 90.0);
        check_range(out, p, "longitudeDeg", self.longitude_deg, -180.0, 180.0);
        check_range(out, p, "elevationM", self.elevation_m, -500.0, 10_000.0);
        for (i, h) in self.horizon.iter().enumerate() {
            let hp = format!("{p}/horizon/{i}");
            if !(h.azimuth_deg.is_finite() && (0.0..360.0).contains(&h.azimuth_deg)) {
                push(
                    out,
                    &format!("{hp}/azimuthDeg"),
                    "must be in [0, 360)".into(),
                );
            }
            check_range(out, &hp, "altitudeDeg", h.altitude_deg, -90.0, 90.0);
        }
    }
}
