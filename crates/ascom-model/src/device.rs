// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::kind::DeviceKind;

/// A device class in the ASCOM Platform and Alpaca Management API.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeviceType {
    /// Imaging or guide camera.
    Camera,
    /// Telescope cover and flat light.
    CoverCalibrator,
    /// Observatory dome or roof.
    Dome,
    /// Filter wheel.
    FilterWheel,
    /// Focuser.
    Focuser,
    /// Weather or observing conditions station.
    ObservingConditions,
    /// Camera rotator.
    Rotator,
    /// Safety monitor.
    SafetyMonitor,
    /// Switch and analog channel bank.
    Switch,
    /// Telescope mount.
    Telescope,
}

impl DeviceType {
    /// All ten ASCOM device classes.
    pub const ALL: [Self; 10] = [
        Self::Camera,
        Self::CoverCalibrator,
        Self::Dome,
        Self::FilterWheel,
        Self::Focuser,
        Self::ObservingConditions,
        Self::Rotator,
        Self::SafetyMonitor,
        Self::Switch,
        Self::Telescope,
    ];

    /// Class name used by ASCOM registration and management responses.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Camera => "Camera",
            Self::CoverCalibrator => "CoverCalibrator",
            Self::Dome => "Dome",
            Self::FilterWheel => "FilterWheel",
            Self::Focuser => "Focuser",
            Self::ObservingConditions => "ObservingConditions",
            Self::Rotator => "Rotator",
            Self::SafetyMonitor => "SafetyMonitor",
            Self::Switch => "Switch",
            Self::Telescope => "Telescope",
        }
    }

    /// Device class path segment in the Alpaca API.
    #[must_use]
    pub const fn alpaca_path(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::CoverCalibrator => "covercalibrator",
            Self::Dome => "dome",
            Self::FilterWheel => "filterwheel",
            Self::Focuser => "focuser",
            Self::ObservingConditions => "observingconditions",
            Self::Rotator => "rotator",
            Self::SafetyMonitor => "safetymonitor",
            Self::Switch => "switch",
            Self::Telescope => "telescope",
        }
    }

    /// First `InterfaceVersion` of this class with the Platform 7 `Connect()`, `Disconnect()`
    /// and `Connecting` members. Older drivers are connected by writing `Connected`.
    #[must_use]
    pub const fn platform7_interface_version(self) -> u16 {
        match self {
            Self::Camera | Self::Focuser | Self::Rotator | Self::Telescope => 4,
            Self::Dome | Self::FilterWheel | Self::SafetyMonitor | Self::Switch => 3,
            Self::CoverCalibrator | Self::ObservingConditions => 2,
        }
    }

    /// Match an ASCOM class name independently of ASCII casing.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|device| device.name().eq_ignore_ascii_case(name))
    }

    /// The ASCOM class corresponding to a Ferrosky equipment slot.
    #[must_use]
    pub const fn for_slot(slot: DeviceKind) -> Option<Self> {
        Some(match slot {
            DeviceKind::Camera | DeviceKind::GuideCamera => Self::Camera,
            DeviceKind::FlatDevice => Self::CoverCalibrator,
            DeviceKind::Dome => Self::Dome,
            DeviceKind::FilterWheel => Self::FilterWheel,
            DeviceKind::Focuser => Self::Focuser,
            DeviceKind::Weather => Self::ObservingConditions,
            DeviceKind::Rotator => Self::Rotator,
            DeviceKind::SafetyMonitor => Self::SafetyMonitor,
            DeviceKind::Switch => Self::Switch,
            DeviceKind::Mount => Self::Telescope,
            DeviceKind::Guider => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform7_versions_follow_each_interface() {
        for (device, version) in [
            (DeviceType::Camera, 4),
            (DeviceType::Focuser, 4),
            (DeviceType::Rotator, 4),
            (DeviceType::Telescope, 4),
            (DeviceType::Dome, 3),
            (DeviceType::FilterWheel, 3),
            (DeviceType::SafetyMonitor, 3),
            (DeviceType::Switch, 3),
            (DeviceType::CoverCalibrator, 2),
            (DeviceType::ObservingConditions, 2),
        ] {
            assert_eq!(device.platform7_interface_version(), version);
        }
    }

    #[test]
    fn classes_round_trip_and_cover_every_supported_slot() {
        for device in DeviceType::ALL {
            assert_eq!(DeviceType::from_name(device.name()), Some(device));
            assert_eq!(DeviceType::from_name(device.alpaca_path()), Some(device));
            assert!(
                DeviceKind::ALL
                    .into_iter()
                    .any(|slot| DeviceType::for_slot(slot) == Some(device))
            );
        }
        assert_eq!(
            DeviceType::for_slot(DeviceKind::Camera),
            DeviceType::for_slot(DeviceKind::GuideCamera)
        );
        assert_eq!(DeviceType::for_slot(DeviceKind::Guider), None);
        assert_eq!(DeviceType::from_name("Guider"), None);
    }
}
