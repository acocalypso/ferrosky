// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device kinds.

use serde::{Deserialize, Serialize};

/// Kind of equipment slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceKind {
    /// Main camera.
    Camera,
    /// Guide camera.
    GuideCamera,
    /// Mount.
    Mount,
    /// Focuser.
    Focuser,
    /// Filter wheel.
    FilterWheel,
    /// Rotator.
    Rotator,
    /// Dome.
    Dome,
    /// Flat panel / cover.
    FlatDevice,
    /// Guider.
    Guider,
    /// Safety monitor.
    SafetyMonitor,
    /// Switch.
    Switch,
    /// Weather station.
    Weather,
}

impl DeviceKind {
    /// All kinds, in declaration order.
    pub const ALL: [DeviceKind; 12] = [
        Self::Camera,
        Self::GuideCamera,
        Self::Mount,
        Self::Focuser,
        Self::FilterWheel,
        Self::Rotator,
        Self::Dome,
        Self::FlatDevice,
        Self::Guider,
        Self::SafetyMonitor,
        Self::Switch,
        Self::Weather,
    ];

    /// Lowercase path segment used in API URLs.
    #[must_use]
    pub fn api_path(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::GuideCamera => "guide-camera",
            Self::Mount => "mount",
            Self::Focuser => "focuser",
            Self::FilterWheel => "filter-wheel",
            Self::Rotator => "rotator",
            Self::Dome => "dome",
            Self::FlatDevice => "flat-device",
            Self::Guider => "guider",
            Self::SafetyMonitor => "safety-monitor",
            Self::Switch => "switch",
            Self::Weather => "weather",
        }
    }

    /// Inverse of [`DeviceKind::api_path`].
    #[must_use]
    pub fn from_api_path(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.api_path() == s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_round_trip() {
        for k in DeviceKind::ALL {
            assert_eq!(DeviceKind::from_api_path(k.api_path()), Some(k));
        }
        assert_eq!(DeviceKind::from_api_path("nope"), None);
        assert_eq!(DeviceKind::GuideCamera.api_path(), "guide-camera");
    }
}
