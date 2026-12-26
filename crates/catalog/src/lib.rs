// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Searchable packs built from normalized astronomical catalogues.

mod atlas;
mod constellation;
mod filters;
mod format;
mod identifiers;
mod jsval;
mod layers;
mod stars;
mod variable;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use constellation::constellation_at;
pub use filters::{
    FilterError, classify_deep_sky_object, deep_sky_catalogue_group_keys, deep_sky_object_type_key,
    deep_sky_unknown_magnitude_fov_limit, has_approximate_catalog_shape, is_galaxy_object,
    passes_deep_sky_catalog_filter, passes_deep_sky_magnitude_filter,
};
pub use format::build_pack;
use format::{Pack, Rank, Summary};
pub use identifiers::{
    SearchEntry, create_catalog_search_index, deep_sky_object_label, messier_designation,
    normalize_catalog_identifier, normalize_catalog_value, normalize_identifier,
    search_catalog_index,
};
pub use layers::{CombinedLayers, LayerError, combine_catalog_layers};
pub use stars::{
    StarCatalogInput, StarLayerError, bits as star_catalogue_bits, compose_star_catalog,
    star_catalogue_mask,
};
pub use variable::{VariableStarError, decode_variable_stars};

/// How a pack may be distributed (ARCHITECTURE 1.3: catalogue licences never change).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Distribution {
    /// May ship in the default bundle (MIT, CC0, CC-BY, CC-BY-SA and cleared packs).
    #[default]
    Bundled,
    /// Separately installable, never in the default install (`ODbL`, `GPL`); Ferrosky works
    /// without it.
    Optional,
    /// Rights unclear: built locally, never distributed until cleared.
    LocalBuildOnly,
}

impl Distribution {
    /// The least restrictive tier the licence permits. A missing licence means
    /// [`Distribution::LocalBuildOnly`]; `ODbL` and (A/L)`GPL` data are
    /// [`Distribution::Optional`]; a `LicenseRef-...-cleared` identifier records a licence the
    /// project owner cleared for distribution.
    #[must_use]
    pub fn for_license(license: Option<&str>) -> Self {
        let Some(license) = license.map(str::trim).filter(|license| !license.is_empty()) else {
            return Self::LocalBuildOnly;
        };
        let upper = license.to_ascii_uppercase();
        if upper.contains("GPL") || upper.contains("ODBL") {
            Self::Optional
        } else {
            Self::Bundled
        }
    }
}

/// Provenance and redistribution policy for a single pack.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PackManifest {
    /// Stable layer identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// SPDX licence of the catalogue data when known.
    pub license: Option<String>,
    /// Link to the licence text.
    pub license_url: Option<String>,
    /// Upstream catalogue or normalized source.
    pub source: String,
    /// Upstream version or retrieval date.
    pub version: Option<String>,
    /// Upstream attribution.
    pub attribution: String,
    /// Statement of the modifications applied to the upstream data.
    pub modifications: Option<String>,
    /// SHA-256 of the input normalized JSON.
    pub source_sha256: String,
    /// Distribution tier. Never less restrictive than the licence allows.
    pub distribution: Distribution,
    /// Whether redistribution is restricted to local builds
    /// (`distribution == local-build-only`).
    pub local_only: bool,
    /// Number of catalogue objects in the pack.
    pub object_count: u32,
}

impl PackManifest {
    /// Raise [`Self::distribution`] to what the licence requires and keep
    /// [`Self::local_only`] consistent with it.
    pub fn apply_distribution_policy(&mut self) {
        let mut tier = self
            .distribution
            .max(Distribution::for_license(self.license.as_deref()));
        if self.local_only {
            tier = Distribution::LocalBuildOnly;
        }
        self.distribution = tier;
        self.local_only = tier == Distribution::LocalBuildOnly;
    }
}

/// A catalogue entry. Positions, when available, are J2000/ICRS in degrees.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogObject {
    /// Stable primary identifier.
    pub id: String,
    /// Display label.
    pub name: String,
    /// Searchable alternate designations.
    pub aliases: Vec<String>,
    /// Source classification.
    pub object_type: String,
    /// Right ascension in degrees.
    pub ra_deg: Option<f64>,
    /// Declination in degrees.
    pub dec_deg: Option<f64>,
    /// Catalogue visual magnitude.
    pub magnitude: Option<f64>,
    /// Major axis in arcminutes.
    pub size_arcmin: Option<f64>,
    /// IAU constellation abbreviation.
    pub constellation: Option<String>,
    /// Original normalized object, including source-specific properties.
    pub details: Value,
}

impl CatalogObject {
    /// Mean surface brightness in magnitudes per square arcsecond, when the source has it. In the
    /// bundled packs that is the case for galaxies only.
    #[must_use]
    pub fn surface_brightness(&self) -> Option<f64> {
        self.details["properties"]["surfaceBrightness"].as_f64()
    }
}

/// Bounding circle for spatial queries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cone {
    /// Circle center right ascension in degrees.
    pub ra_deg: f64,
    /// Circle center declination in degrees.
    pub dec_deg: f64,
    /// Angular radius in degrees.
    pub radius_deg: f64,
}

/// Equatorial rectangle. A right-ascension range with the minimum greater than the
/// maximum crosses the zero meridian.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyBox {
    /// First right ascension boundary, in degrees.
    pub min_ra_deg: f64,
    /// Second right ascension boundary, in degrees.
    pub max_ra_deg: f64,
    /// Lower declination boundary, in degrees.
    pub min_dec_deg: f64,
    /// Upper declination boundary, in degrees.
    pub max_dec_deg: f64,
}

/// Optional catalogue query constraints. Entries with unknown values fail the
/// corresponding constraints.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filters {
    /// Select this pack only.
    pub pack: Option<String>,
    /// Exact object classification, ignoring ASCII case.
    pub object_type: Option<String>,
    /// Maximum numerical magnitude.
    pub max_magnitude: Option<f64>,
    /// Minimum major axis in arcminutes.
    pub min_size_arcmin: Option<f64>,
    /// Maximum major axis in arcminutes.
    pub max_size_arcmin: Option<f64>,
    /// Brightest mean surface brightness, in magnitudes per square arcsecond.
    pub min_surface_brightness: Option<f64>,
    /// Faintest mean surface brightness, in magnitudes per square arcsecond.
    pub max_surface_brightness: Option<f64>,
    /// IAU constellation abbreviation.
    pub constellation: Option<String>,
    /// Include entries inside this circle.
    pub cone: Option<Cone>,
    /// Include entries inside this rectangle.
    pub sky_box: Option<SkyBox>,
    /// Include entries that stand high enough at some time in this span.
    pub tonight: Option<Tonight>,
}

/// A span of the night at one place, for objects that stand high enough in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tonight {
    /// Latitude of the place in degrees, north positive.
    pub latitude_deg: f64,
    /// Local sidereal time at the start of the span, in degrees.
    pub sidereal_start_deg: f64,
    /// Length of the span in degrees of sidereal time.
    pub sidereal_length_deg: f64,
    /// Altitude an object must reach within the span, in degrees.
    pub min_altitude_deg: f64,
    /// Altitude of the horizon of the site in degrees, at evenly spaced azimuths from north
    /// through east. Empty for a free horizon.
    pub horizon_deg: Vec<f64>,
}

/// Step of the hour angle in degrees when a path is compared with the horizon: ten minutes.
const HORIZON_STEP_DEG: f64 = 2.5;

impl Tonight {
    /// Highest altitude of a fixed position within the span, in degrees, without refraction.
    #[must_use]
    pub fn highest_altitude_deg(&self, ra_deg: f64, dec_deg: f64) -> f64 {
        let start = (self.sidereal_start_deg - ra_deg).rem_euclid(360.0);
        let end = start + self.sidereal_length_deg;
        if end >= 360.0 {
            return 90.0 - (self.latitude_deg - dec_deg).abs();
        }
        let (lat, dec) = (self.latitude_deg.to_radians(), dec_deg.to_radians());
        // Without a transit in the span the altitude is highest at one of its ends.
        let altitude = |hour_angle: f64| {
            let sine =
                lat.sin() * dec.sin() + lat.cos() * dec.cos() * hour_angle.to_radians().cos();
            sine.clamp(-1.0, 1.0).asin().to_degrees()
        };
        altitude(start).max(altitude(end))
    }

    /// Whether a fixed position stands at the asked altitude and above the horizon of the site at
    /// some time of the span.
    #[must_use]
    pub fn sees(&self, ra_deg: f64, dec_deg: f64) -> bool {
        // Most objects fail here, without a walk along their path.
        if self.highest_altitude_deg(ra_deg, dec_deg) < self.min_altitude_deg {
            return false;
        }
        if self.horizon_deg.is_empty() {
            return true;
        }
        let start = (self.sidereal_start_deg - ra_deg).rem_euclid(360.0);
        let end = start + self.sidereal_length_deg;
        // The transit is looked at as well: a steep path peaks between two steps.
        let mut angles = std::iter::successors(Some(start), |angle| {
            Some(angle + HORIZON_STEP_DEG).filter(|next| *next < end)
        })
        .chain([end])
        .chain((end >= 360.0).then_some(360.0));
        angles.any(|hour_angle| {
            let (altitude, azimuth) = self.direction(hour_angle, dec_deg);
            altitude >= self.min_altitude_deg.max(self.horizon_at(azimuth))
        })
    }

    /// Altitude and azimuth (north through east) in degrees.
    fn direction(&self, hour_angle_deg: f64, dec_deg: f64) -> (f64, f64) {
        let (sin_lat, cos_lat) = self.latitude_deg.to_radians().sin_cos();
        let (sin_dec, cos_dec) = dec_deg.to_radians().sin_cos();
        let (sin_ha, cos_ha) = hour_angle_deg.to_radians().sin_cos();
        let up = sin_lat * sin_dec + cos_lat * cos_dec * cos_ha;
        let north = cos_lat * sin_dec - sin_lat * cos_dec * cos_ha;
        let east = -cos_dec * sin_ha;
        (
            up.clamp(-1.0, 1.0).asin().to_degrees(),
            east.atan2(north).to_degrees().rem_euclid(360.0),
        )
    }

    /// Altitude of the horizon at an azimuth, between the two nearest points.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn horizon_at(&self, azimuth_deg: f64) -> f64 {
        let count = self.horizon_deg.len();
        let position = azimuth_deg / 360.0 * count as f64;
        let before = position as usize % count;
        let from = self.horizon_deg[before];
        from + position.fract() * (self.horizon_deg[(before + 1) % count] - from)
    }
}

impl Filters {
    /// Numeric constraints (magnitude, size, cone, box) on possibly unknown values.
    fn numeric_matches(
        &self,
        ra_deg: Option<f64>,
        dec_deg: Option<f64>,
        magnitude: Option<f64>,
        size_arcmin: Option<f64>,
    ) -> bool {
        self.max_magnitude
            .is_none_or(|max| magnitude.is_some_and(|mag| mag <= max))
            && self
                .min_size_arcmin
                .is_none_or(|min| size_arcmin.is_some_and(|size| size >= min))
            && self
                .max_size_arcmin
                .is_none_or(|max| size_arcmin.is_some_and(|size| size <= max))
            && self.cone.is_none_or(|cone| {
                ra_deg.zip(dec_deg).is_some_and(|(ra, dec)| {
                    let dec = dec.to_radians();
                    let center = cone.dec_deg.to_radians();
                    let distance = ((dec - center) * 0.5).sin().powi(2)
                        + dec.cos()
                            * center.cos()
                            * ((ra - cone.ra_deg).to_radians() * 0.5).sin().powi(2);
                    let separation = 2.0 * distance.clamp(0.0, 1.0).sqrt().asin();
                    separation <= cone.radius_deg.to_radians()
                })
            })
            && self.sky_box.is_none_or(|bounds| {
                ra_deg.zip(dec_deg).is_some_and(|(ra, dec)| {
                    let inside_ra = if bounds.min_ra_deg > bounds.max_ra_deg {
                        ra >= bounds.min_ra_deg || ra <= bounds.max_ra_deg
                    } else {
                        (bounds.min_ra_deg..=bounds.max_ra_deg).contains(&ra)
                    };
                    inside_ra && (bounds.min_dec_deg..=bounds.max_dec_deg).contains(&dec)
                })
            })
            && self.tonight.as_ref().is_none_or(|night| {
                ra_deg
                    .zip(dec_deg)
                    .is_some_and(|(ra, dec)| night.sees(ra, dec))
            })
    }

    /// Cheap pre-check on the stored summary, so rejected objects are never decoded.
    fn matches_summary(&self, summary: &Summary) -> bool {
        let known = |value: f64| (!value.is_nan()).then_some(value);
        self.numeric_matches(
            known(summary.ra_deg),
            known(summary.dec_deg),
            known(summary.magnitude),
            known(summary.size_arcmin),
        )
    }

    fn surface_matches(&self, item: &CatalogObject) -> bool {
        let (min, max) = (self.min_surface_brightness, self.max_surface_brightness);
        (min.is_none() && max.is_none())
            || item.surface_brightness().is_some_and(|value| {
                min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
            })
    }

    fn matches(&self, item: &CatalogObject) -> bool {
        self.object_type
            .as_ref()
            .is_none_or(|kind| item.object_type.eq_ignore_ascii_case(kind))
            && self.constellation.as_ref().is_none_or(|abbr| {
                item.constellation
                    .as_ref()
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(abbr))
            })
            && self.surface_matches(item)
            && self.numeric_matches(item.ra_deg, item.dec_deg, item.magnitude, item.size_arcmin)
    }
}

/// One observing instance's loaded catalogue packs and lookup indexes.
#[derive(Debug, Default)]
pub struct Catalog {
    packs: Vec<Pack>,
}

impl Catalog {
    /// Open every fskpack file in the directory. A missing directory represents an empty
    /// catalogue. Pack payloads stay on disk until needed.
    pub fn open_dir(path: &Path) -> io::Result<Self> {
        let dir = match fs::read_dir(path) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut paths = dir
            .map(|entry| entry.map(|item| item.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.retain(|path| {
            path.extension()
                .is_some_and(|extension| extension == "fskpack")
        });
        paths.sort();
        let mut packs = Vec::with_capacity(paths.len());
        let mut ids = HashSet::new();
        for path in paths {
            let pack = Pack::open(&path)?;
            if !ids.insert(pack.manifest.id.clone()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate catalogue pack identifier",
                ));
            }
            packs.push(pack);
        }
        Ok(Self { packs })
    }

    /// Loaded packs with their licence and attribution information.
    pub fn packs(&self) -> impl Iterator<Item = &PackManifest> {
        self.packs.iter().map(|pack| &pack.manifest)
    }

    /// Look up an object by primary identifier or exact normalized alias.
    pub fn object(&self, id: &str) -> io::Result<Option<CatalogObject>> {
        let needle = normalize_identifier(id);
        if needle.is_empty() {
            return Ok(None);
        }
        let mut alias = None;
        for pack in &self.packs {
            for record in pack.hits(&needle, Rank::Exact) {
                let item = pack.object(record)?;
                if item.id == id || normalize_identifier(&item.id) == needle {
                    return Ok(Some(item));
                }
                if alias.is_none() {
                    alias = Some(item);
                }
            }
        }
        Ok(alias)
    }

    /// Search names and cross-identifiers. Exact matches precede prefix and substring hits.
    pub fn search(
        &self,
        query: &str,
        filters: &Filters,
        limit: usize,
    ) -> io::Result<Vec<CatalogObject>> {
        let needle = normalize_identifier(query);
        if needle.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for rank in [Rank::Exact, Rank::Prefix, Rank::Substring] {
            for pack in self.filtered_packs(filters) {
                for record in pack.hits(&needle, rank) {
                    if seen.insert((&pack.manifest.id, record)) {
                        if pack
                            .summary(record)
                            .is_some_and(|summary| !filters.matches_summary(&summary))
                        {
                            continue;
                        }
                        let item = pack.object(record)?;
                        if filters.matches(&item) {
                            result.push(item);
                            if result.len() == limit {
                                return Ok(result);
                            }
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    /// Query spatial and object filters without a text search.
    pub fn query(&self, filters: &Filters, limit: usize) -> io::Result<Vec<CatalogObject>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut result = Vec::new();
        for pack in self.filtered_packs(filters) {
            for record in 0..pack.manifest.object_count {
                if pack
                    .summary(record)
                    .is_some_and(|summary| !filters.matches_summary(&summary))
                {
                    continue;
                }
                let item = pack.object(record)?;
                if filters.matches(&item) {
                    result.push(item);
                    if result.len() == limit {
                        return Ok(result);
                    }
                }
            }
        }
        Ok(result)
    }

    /// Export a layer's original normalized object records without merging other packs.
    pub fn export(&self, layer: &str) -> io::Result<Option<Vec<Value>>> {
        let Some(pack) = self.packs.iter().find(|pack| pack.manifest.id == layer) else {
            return Ok(None);
        };
        (0..pack.manifest.object_count)
            .map(|record| pack.object(record).map(|item| item.details))
            .collect::<io::Result<_>>()
            .map(Some)
    }

    fn filtered_packs<'a>(&'a self, filters: &'a Filters) -> impl Iterator<Item = &'a Pack> {
        self.packs.iter().filter(|pack| {
            filters
                .pack
                .as_ref()
                .is_none_or(|id| id == &pack.manifest.id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Tonight;

    #[test]
    fn the_highest_altitude_of_the_span() {
        // Latitude 50, the span runs from sidereal time 0h to 6h.
        let night = Tonight {
            latitude_deg: 50.0,
            sidereal_start_deg: 0.0,
            sidereal_length_deg: 90.0,
            min_altitude_deg: 30.0,
            horizon_deg: Vec::new(),
        };
        let close = |ra: f64, dec: f64, expected: f64| {
            let found = night.highest_altitude_deg(ra, dec);
            assert!((found - expected).abs() < 1e-6, "{ra} {dec}: {found}");
        };
        // Culminates within the span, at its edges, and on the equator outside of it.
        close(45.0, 20.0, 60.0);
        close(0.0, 60.0, 80.0);
        close(90.0, 0.0, 40.0);
        close(180.0, 0.0, 0.0);
        // Three hours after the end it is still on its way up.
        close(135.0, 0.0, 27.034_020_840);
        // The span may cross 0h.
        let late = Tonight {
            sidereal_start_deg: 330.0,
            ..night.clone()
        };
        assert!((late.highest_altitude_deg(10.0, 0.0) - 40.0).abs() < 1e-6);
    }

    #[test]
    fn the_horizon_of_the_site_hides_objects() {
        // Latitude 50, sidereal time 0h to 6h, a house of 50 degrees from east to west over south.
        let house: Vec<f64> = (0..360)
            .map(|az| if (90..=270).contains(&az) { 50.0 } else { 10.0 })
            .collect();
        let free = Tonight {
            latitude_deg: 50.0,
            sidereal_start_deg: 0.0,
            sidereal_length_deg: 90.0,
            min_altitude_deg: 30.0,
            horizon_deg: Vec::new(),
        };
        let site = Tonight {
            horizon_deg: house,
            ..free.clone()
        };
        // On the equator an object culminates at 40 degrees in the south: free sky only.
        assert!(free.sees(45.0, 0.0) && !site.sees(45.0, 0.0));
        // At 20 degrees it passes above the house, and near the pole beside it.
        assert!(site.sees(45.0, 20.0) && site.sees(45.0, 80.0));
        // The asked altitude still counts where the horizon is lower.
        assert!(
            !Tonight {
                min_altitude_deg: 70.0,
                ..site.clone()
            }
            .sees(45.0, 80.0)
        );
        // One moment only.
        let now = Tonight {
            sidereal_length_deg: 0.0,
            ..site
        };
        assert!(now.sees(0.0, 20.0) && !now.sees(0.0, 0.0));
    }

    #[test]
    fn the_azimuth_runs_from_north_through_east_across_the_wrap() {
        let night = Tonight {
            latitude_deg: 50.0,
            sidereal_start_deg: 0.0,
            sidereal_length_deg: 0.0,
            min_altitude_deg: 0.0,
            horizon_deg: vec![0.0, 10.0, 20.0, 40.0],
        };
        // Rising in the east, culminating in the south, setting in the west.
        for (hour_angle, azimuth) in [(270.0, 90.0), (0.0, 180.0), (90.0, 270.0)] {
            let found = night.direction(hour_angle, 0.0);
            assert!((found.1 - azimuth).abs() < 1e-6, "{hour_angle}: {found:?}");
        }
        for (azimuth, altitude) in [(0.0, 0.0), (45.0, 5.0), (270.0, 40.0), (315.0, 20.0)] {
            assert!((night.horizon_at(azimuth) - altitude).abs() < 1e-9);
        }
        assert!(night.horizon_at(360.0).abs() < 1e-9);
    }
}
