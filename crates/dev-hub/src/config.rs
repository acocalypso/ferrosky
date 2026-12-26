// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Hub configuration.

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::WeatherSensor;

use crate::BACKEND;

/// When a safety hub reports safe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SafetyRule {
    /// Every member is connected and reports safe (N.I.N.A.'s rule).
    #[default]
    AllSafe,
    /// At least this many members are connected and report safe.
    AtLeast(usize),
}

/// One logical device that aggregates several devices of its kind.
#[derive(Clone, Debug, PartialEq)]
pub struct HubConfig {
    /// Stable ID; the device ID is `hub:<id>`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `SafetyMonitor`, `Switch` or `Weather`.
    pub kind: DeviceKind,
    /// Member device IDs. For a weather hub the order is the priority.
    pub members: Vec<String>,
    /// Safety hubs only.
    pub safety_rule: SafetyRule,
    /// Weather hubs only: sensors read from one member instead of by priority.
    pub sensor_sources: Vec<(WeatherSensor, String)>,
}

impl HubConfig {
    /// Device ID of this hub.
    #[must_use]
    pub fn device_id(&self) -> String {
        format!("{BACKEND}:{}", self.id)
    }

    /// Whether hubs of `kind` exist.
    #[must_use]
    pub const fn supports(kind: DeviceKind) -> bool {
        matches!(
            kind,
            DeviceKind::SafetyMonitor | DeviceKind::Switch | DeviceKind::Weather
        )
    }

    /// Check the configuration before opening.
    pub fn validate(&self) -> DeviceResult<()> {
        let invalid = |what: String| Err(DeviceError::invalid(format!("hub {}: {what}", self.id)));
        if !Self::supports(self.kind) {
            return invalid(format!("{} hubs are not supported", self.kind.api_path()));
        }
        if self.members.is_empty() {
            return invalid("no member devices".into());
        }
        for (i, member) in self.members.iter().enumerate() {
            if member.starts_with(&format!("{BACKEND}:")) {
                return invalid(format!("member {member} is a hub"));
            }
            if self.members[..i].contains(member) {
                return invalid(format!("member {member} is listed twice"));
            }
        }
        if let SafetyRule::AtLeast(count) = self.safety_rule
            && (count == 0 || count > self.members.len())
        {
            return invalid(format!("at least {count} safe members cannot be met"));
        }
        for (_, member) in &self.sensor_sources {
            if !self.members.contains(member) {
                return invalid(format!("sensor source {member} is not a member"));
            }
        }
        Ok(())
    }
}

/// Weather sensor for an API name (`cloudCover`, `dewPoint`, ...).
#[must_use]
pub fn sensor_from_key(key: &str) -> Option<WeatherSensor> {
    use WeatherSensor as S;
    Some(match key {
        "cloudCover" => S::CloudCover,
        "dewPoint" => S::DewPoint,
        "humidity" => S::Humidity,
        "pressure" => S::Pressure,
        "rainRate" => S::RainRate,
        "skyBrightness" => S::SkyBrightness,
        "skyQuality" => S::SkyQuality,
        "skyTemperature" => S::SkyTemperature,
        "starFwhm" => S::StarFwhm,
        "temperature" => S::Temperature,
        "windDirection" => S::WindDirection,
        "windGust" => S::WindGust,
        "windSpeed" => S::WindSpeed,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> HubConfig {
        HubConfig {
            id: "roof".into(),
            name: "Roof".into(),
            kind: DeviceKind::SafetyMonitor,
            members: vec!["sim:a".into(), "sim:b".into()],
            safety_rule: SafetyRule::AllSafe,
            sensor_sources: Vec::new(),
        }
    }

    #[test]
    fn validation() {
        assert!(hub().validate().is_ok());
        let mut h = hub();
        h.members.push("hub:other".into());
        assert!(h.validate().is_err());
        let mut h = hub();
        h.members.push("sim:a".into());
        assert!(h.validate().is_err());
        let mut h = hub();
        h.safety_rule = SafetyRule::AtLeast(3);
        assert!(h.validate().is_err());
        let mut h = hub();
        h.kind = DeviceKind::Camera;
        assert!(h.validate().is_err());
        let mut h = hub();
        h.sensor_sources = vec![(WeatherSensor::Humidity, "sim:c".into())];
        assert!(h.validate().is_err());
        let mut h = hub();
        h.members.clear();
        assert!(h.validate().is_err());
        assert_eq!(hub().device_id(), "hub:roof");
        assert_eq!(sensor_from_key("starFwhm"), Some(WeatherSensor::StarFwhm));
        assert_eq!(sensor_from_key("fwhm"), None);
    }
}
