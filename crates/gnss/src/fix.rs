// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The position fix every GNSS source produces.

use serde::{Deserialize, Serialize};

/// How the receiver obtained a usable position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FixQuality {
    /// Standalone GPS or GNSS fix.
    Gps,
    /// Differential fix (DGPS, SBAS).
    Dgps,
    /// Precise positioning service fix.
    Pps,
    /// Real-time kinematic fix with fixed integer ambiguities.
    RtkFixed,
    /// Real-time kinematic fix with float ambiguities.
    RtkFloat,
    /// Dead reckoning.
    Estimated,
}

impl FixQuality {
    /// Stable camelCase name used on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gps => "gps",
            Self::Dgps => "dgps",
            Self::Pps => "pps",
            Self::RtkFixed => "rtkFixed",
            Self::RtkFloat => "rtkFloat",
            Self::Estimated => "estimated",
        }
    }
}

/// A usable position, optionally with the satellite time.
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    /// Geodetic latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Height above mean sea level in metres.
    pub elevation_m: f64,
    /// UTC of the fix; `None` while the receiver has not reported a date yet.
    pub utc: Option<jiff::Timestamp>,
    /// Fix quality.
    pub quality: FixQuality,
    /// Satellites used, when reported.
    pub satellites: Option<u32>,
    /// Horizontal dilution of precision, when reported.
    pub hdop: Option<f64>,
    /// When the daemon received the fix, on the daemon's base (unadjusted) clock.
    pub received_at: jiff::Timestamp,
}

/// Why a sentence or message carried no usable position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoFix {
    /// The receiver reports that it has no fix yet.
    Invalid,
    /// The receiver reports a manual or simulated position, which is never trusted.
    Untrusted,
    /// Only a two-dimensional fix without altitude.
    TwoDimensional,
    /// The position fields are empty.
    Incomplete,
}

impl NoFix {
    /// Short English description for logs and the `detail` of a state.
    #[must_use]
    pub const fn describe(&self) -> &'static str {
        match self {
            Self::Invalid => "the receiver has no fix yet",
            Self::Untrusted => "the receiver reports a manual or simulated position",
            Self::TwoDimensional => "the receiver has only a 2D fix",
            Self::Incomplete => "the position fields are empty",
        }
    }
}
