// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Coordinate types.

use crate::units::Angle;
use serde::{Deserialize, Serialize};

/// Equatorial coordinate epoch.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Epoch {
    /// Of date.
    JNow,
    /// B1950.
    B1950,
    /// J2000.
    J2000,
    /// J2050.
    J2050,
}

/// Equatorial position.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Equatorial {
    /// Right ascension.
    pub ra: Angle,
    /// Declination.
    pub dec: Angle,
    /// Epoch of the coordinates.
    pub epoch: Epoch,
}

/// Horizontal position.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Horizontal {
    /// Altitude.
    pub alt: Angle,
    /// Azimuth.
    pub az: Angle,
}

/// Observing site.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Site {
    /// Latitude (north positive).
    pub latitude: Angle,
    /// Longitude (east positive).
    pub longitude: Angle,
    /// Elevation in metres.
    pub elevation_m: f64,
}

/// Side of the pier a German equatorial mount is on.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PierSide {
    /// East.
    East,
    /// West.
    West,
    /// Unknown.
    Unknown,
}
