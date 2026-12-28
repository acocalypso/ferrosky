// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observing-night query and predicted events.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::Timestamp;

/// Select the observing night containing an instant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NightQuery {
    /// RFC 3339 instant. Defaults to the daemon clock.
    pub at: Option<Timestamp>,
}

/// Horizon or twilight crossings within the forecast window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NightCrossings {
    /// UTC times when the body rises through the threshold.
    pub rising: Vec<Timestamp>,
    /// UTC times when the body falls through the threshold.
    pub falling: Vec<Timestamp>,
}

/// A period when the Sun is below astronomical twilight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DarkWindow {
    /// Inclusive start, clipped to the forecast window.
    pub start: Timestamp,
    /// Exclusive end, clipped to the forecast window.
    pub end: Timestamp,
}

/// Geometric topocentric Moon position at the requested instant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NightMoon {
    /// Geometric altitude above the reference horizon, degrees.
    pub altitude_deg: f64,
    /// Azimuth east of north, degrees.
    pub azimuth_deg: f64,
    /// Fraction of the Moon's disc illuminated, between zero and one.
    pub illumination_fraction: Option<f64>,
    /// Standard sea-level moonrise and moonset.
    pub horizon: NightCrossings,
}

/// Twilight and darkness forecast for the active observing site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NightForecast {
    /// Requested instant.
    pub at: Timestamp,
    /// Start of the forecast at local mean solar noon.
    pub window_start: Timestamp,
    /// End of the 24-hour forecast.
    pub window_end: Timestamp,
    /// Standard sea-level sunrise and sunset.
    pub sun_horizon: NightCrossings,
    /// Civil twilight, Sun at −6 degrees.
    pub civil: NightCrossings,
    /// Nautical twilight, Sun at −12 degrees.
    pub nautical: NightCrossings,
    /// Astronomical twilight, Sun at −18 degrees.
    pub astronomical: NightCrossings,
    /// Periods when the Sun is below −18 degrees. Empty when astronomical darkness is absent.
    pub dark_windows: Vec<DarkWindow>,
    /// Moon position, phase and crossings during the forecast.
    pub moon: NightMoon,
    /// `false` while nobody entered the observing site: the times are those of the example site of a
    /// new profile. Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_configured: Option<bool>,
}
