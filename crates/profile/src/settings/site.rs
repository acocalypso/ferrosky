// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observing site section.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{MAX_NAME, Violation, check_length, check_range};

/// A point of the local horizon profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HorizonPoint {
    /// Azimuth in degrees, 0 to 360. Horizon files often close the circle with a point at 360.
    pub azimuth_deg: f64,
    /// Horizon altitude in degrees.
    pub altitude_deg: f64,
}

/// Observing site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SiteSettings {
    /// Site name.
    #[schema(max_length = 200)]
    pub name: String,
    /// Observer (person) name written as FITS `OBSERVER`; empty to omit.
    #[schema(max_length = 200)]
    pub observer: String,
    /// Observatory name written as FITS `OBSERVAT`; empty to omit.
    #[schema(max_length = 200)]
    pub observatory: String,
    /// Geodetic latitude in degrees, north positive.
    #[schema(minimum = -90.0, maximum = 90.0)]
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    #[schema(minimum = -180.0, maximum = 180.0)]
    pub longitude_deg: f64,
    /// Elevation above sea level in metres.
    #[schema(minimum = -500.0, maximum = 10000.0)]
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
        check_length(out, p, "name", &self.name, MAX_NAME);
        check_length(out, p, "observer", &self.observer, MAX_NAME);
        check_length(out, p, "observatory", &self.observatory, MAX_NAME);
        check_range(out, p, "latitudeDeg", self.latitude_deg, -90.0, 90.0);
        check_range(out, p, "longitudeDeg", self.longitude_deg, -180.0, 180.0);
        check_range(out, p, "elevationM", self.elevation_m, -500.0, 10_000.0);
        for (i, h) in self.horizon.iter().enumerate() {
            let hp = format!("{p}/horizon/{i}");
            check_range(out, &hp, "azimuthDeg", h.azimuth_deg, 0.0, 360.0);
            check_range(out, &hp, "altitudeDeg", h.altitude_deg, -90.0, 90.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_horizon_may_close_the_circle_at_360() {
        let with = |azimuth_deg| SiteSettings {
            horizon: vec![HorizonPoint {
                azimuth_deg,
                altitude_deg: 13.0,
            }],
            ..SiteSettings::default()
        };
        assert_eq!(with(0.0).violations(), []);
        assert_eq!(with(360.0).violations(), []);
        for wrong in [-0.1, 360.1, f64::NAN] {
            assert_eq!(with(wrong).violations().len(), 1, "{wrong}");
        }
    }
}
