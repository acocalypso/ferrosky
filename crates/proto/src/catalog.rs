// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Astronomical catalogue searches, visibility, and saved targets.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{AnyJson, Coordinates, Timestamp};

/// Name, designation and spatial filters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct CatalogQuery {
    /// Search text for the search route.
    pub q: Option<String>,
    /// Limit results. Defaults to 50.
    pub limit: Option<usize>,
    /// Restrict results to a pack.
    pub pack: Option<String>,
    /// Exact object classification, case-insensitive.
    pub object_type: Option<String>,
    /// Maximum magnitude.
    pub max_magnitude: Option<f64>,
    /// Minimum major axis in arcminutes.
    pub min_size_arcmin: Option<f64>,
    /// Maximum major axis in arcminutes.
    pub max_size_arcmin: Option<f64>,
    /// Lowest value of the mean surface brightness, in magnitudes per square arcsecond. A lower
    /// value is brighter. Objects without the value never match; the bundled catalogues have it
    /// for galaxies only.
    pub min_surface_brightness: Option<f64>,
    /// Highest value of the mean surface brightness, in magnitudes per square arcsecond, to leave
    /// out objects that are too faint for the sky. Objects without the value never match.
    pub max_surface_brightness: Option<f64>,
    /// Exact IAU constellation abbreviation, case-insensitive.
    pub constellation: Option<String>,
    /// Cone center right ascension in degrees.
    pub ra_deg: Option<f64>,
    /// Cone center declination in degrees.
    pub dec_deg: Option<f64>,
    /// Cone radius in degrees.
    pub radius_deg: Option<f64>,
    /// First right-ascension limit for a rectangular query, in degrees.
    pub min_ra_deg: Option<f64>,
    /// Last right-ascension limit for a rectangular query, in degrees.
    pub max_ra_deg: Option<f64>,
    /// Lower declination limit for a rectangular query, in degrees.
    pub min_dec_deg: Option<f64>,
    /// Upper declination limit for a rectangular query, in degrees.
    pub max_dec_deg: Option<f64>,
    /// Only objects that stand high enough at some time of the coming night (default `false`).
    /// The night is the dark time at the site of the active profile, or the darkest part of the
    /// night when it does not get fully dark. The object must also stand above the horizon
    /// profile of the site at that time.
    pub visible_tonight: Option<bool>,
    /// Only objects that stand high enough and above the horizon profile of the site at this
    /// moment, day or night (default `false`).
    /// Together with `visibleTonight` this one counts.
    pub visible_now: Option<bool>,
    /// Altitude in degrees that `visibleNow` and `visibleTonight` ask for, 0 to 90 (default 30).
    pub min_altitude_deg: Option<f64>,
}

/// How a catalogue pack may be distributed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PackDistribution {
    /// May ship in the default bundle.
    Bundled,
    /// Separately installable and never part of the default install (`ODbL`, GPL data).
    Optional,
    /// Rights are unclear: built locally and not distributed.
    LocalBuildOnly,
}

/// Attribution, licence and revision for one installed pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPackDto {
    /// Stable pack identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Data licence (SPDX identifier or `LicenseRef-...`), if known.
    pub license: Option<String>,
    /// Link to the licence text.
    pub license_url: Option<String>,
    /// Original source.
    pub source: String,
    /// Upstream version or retrieval date.
    pub version: Option<String>,
    /// Attribution that clients must display.
    pub attribution: String,
    /// Statement of the modifications applied to the upstream data.
    pub modifications: Option<String>,
    /// Distribution tier of the pack.
    pub distribution: PackDistribution,
    /// SHA-256 of the normalized JSON input.
    pub source_sha256: String,
    /// Whether redistribution is restricted to local builds.
    pub local_only: bool,
    /// Number of objects.
    pub object_count: u32,
}

/// An astronomical catalogue entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogObjectDto {
    /// Primary identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Alternate designations.
    pub aliases: Vec<String>,
    /// Source classification.
    pub object_type: String,
    /// J2000 coordinates, if included in the catalogue.
    pub coordinates: Option<Coordinates>,
    /// Visual magnitude.
    pub magnitude: Option<f64>,
    /// Major axis in arcminutes.
    pub size_arcmin: Option<f64>,
    /// IAU constellation abbreviation.
    pub constellation: Option<String>,
    /// Mean surface brightness in magnitudes per square arcsecond, when the catalogue has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_brightness: Option<f64>,
    /// Catalogue-dependent properties including shape and cross-identifiers.
    pub details: AnyJson,
}

/// One sample of the geometric altitude curve.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AltitudeSample {
    /// Sample time.
    pub at: Timestamp,
    /// Altitude above the geometric horizon.
    pub altitude_deg: f64,
    /// Azimuth east of north.
    pub azimuth_deg: f64,
    /// Local horizon obstruction at that azimuth.
    pub horizon_deg: f64,
}

/// Query of `GET /sky/visibility`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct PointVisibilityQuery {
    /// J2000 right ascension in degrees, 0 up to 360.
    pub ra_deg: f64,
    /// J2000 declination in degrees.
    pub dec_deg: f64,
    /// Start of the forecast. Defaults to now.
    pub at: Option<Timestamp>,
}

/// Forecast over the 24 hours starting at the requested instant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogVisibility {
    /// Object identifier; empty for a position without an object (`GET /sky/visibility`).
    pub id: String,
    /// Observation time and first curve sample.
    pub at: Timestamp,
    /// Last curve sample.
    pub end: Timestamp,
    /// Next rise above the configured horizon, within the forecast period.
    pub rise: Option<Timestamp>,
    /// Next upper meridian transit, within the forecast period.
    pub transit: Option<Timestamp>,
    /// Next set below the configured horizon, within the forecast period.
    pub set: Option<Timestamp>,
    /// Angular separation from the Moon at the first sample.
    pub moon_separation_deg: Option<f64>,
    /// Samples at 30-minute intervals.
    pub curve: Vec<AltitudeSample>,
}

/// Input for creating or replacing a saved target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetFavoriteRequest {
    /// User-visible target name.
    pub name: String,
    /// J2000 right ascension in degrees.
    pub ra_deg: f64,
    /// J2000 declination in degrees.
    pub dec_deg: f64,
    /// Desired framing rotation in degrees.
    pub rotation_deg: Option<f64>,
    /// Observing notes.
    pub notes: Option<String>,
    /// Linked catalogue object.
    pub catalog_object_id: Option<String>,
}
