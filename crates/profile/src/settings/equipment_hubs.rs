// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Web weather services and device hubs (M10).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_length, check_range, push};

/// Credentials and polling for the web weather devices (`weatherweb:*`). Open-Meteo needs no
/// key and uses the site location; the other services appear once their key is set.
///
/// The API keys are write-only secrets (see [`crate::secret`]): reads return `{"set": bool}`,
/// daemon logs never contain them and the diagnostics bundle redacts them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct WebWeatherSettings {
    /// `OpenWeatherMap` API key.
    #[schema(schema_with = crate::secret::schema)]
    pub open_weather_map_api_key: String,
    /// Weather Underground API key.
    #[schema(schema_with = crate::secret::schema)]
    pub weather_underground_api_key: String,
    /// Weather Underground personal weather station ID.
    #[schema(max_length = 64)]
    pub weather_underground_station: String,
    /// The Weather Company API key.
    #[schema(schema_with = crate::secret::schema)]
    pub weather_company_api_key: String,
    /// Poll interval in seconds, 60 to 3600 (default 600). Each service raises it to its own
    /// minimum (120 s for `OpenWeatherMap`).
    #[schema(minimum = 60.0, maximum = 3600.0)]
    pub poll_interval_s: f64,
}

impl Default for WebWeatherSettings {
    fn default() -> Self {
        Self {
            open_weather_map_api_key: String::new(),
            weather_underground_api_key: String::new(),
            weather_underground_station: String::new(),
            weather_company_api_key: String::new(),
            poll_interval_s: 600.0,
        }
    }
}

impl WebWeatherSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(out, p, "pollIntervalS", self.poll_interval_s, 60.0, 3600.0);
        let station = &self.weather_underground_station;
        check_length(out, p, "weatherUndergroundStation", station, 64);
        for (field, key) in [
            ("openWeatherMapApiKey", &self.open_weather_map_api_key),
            (
                "weatherUndergroundApiKey",
                &self.weather_underground_api_key,
            ),
            ("weatherCompanyApiKey", &self.weather_company_api_key),
        ] {
            if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                push(
                    out,
                    &format!("{p}/{field}"),
                    "only letters, digits and '-' are allowed".into(),
                );
            }
        }
    }
}

/// Device kind of a hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum HubKind {
    /// Safety monitor hub.
    SafetyMonitor,
    /// Switch hub.
    Switch,
    /// Weather hub.
    Weather,
}

/// Weather sensor names accepted in `sensorSources`.
pub const WEATHER_SENSORS: &[&str] = &[
    "cloudCover",
    "dewPoint",
    "humidity",
    "pressure",
    "rainRate",
    "skyBrightness",
    "skyQuality",
    "skyTemperature",
    "starFwhm",
    "temperature",
    "windDirection",
    "windGust",
    "windSpeed",
];

/// A hub: one logical device (`hub:<id>`) of `kind` that aggregates `members`.
///
/// - Safety monitor: safe while every member is connected and safe, or at least `minSafe`.
/// - Weather: each sensor comes from the first member (in list order) that has a value,
///   unless `sensorSources` binds it to one member.
/// - Switch: the channels of all members, with IDs `<member number>:<channel id>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HubSettings {
    /// Stable ID: 1 to 32 characters `a-z`, `0-9` and `-`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Device kind.
    pub kind: HubKind,
    /// Member device IDs, at least one; hubs cannot be members.
    pub members: Vec<String>,
    /// Safety hubs: members that must be safe; absent means all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_safe: Option<u32>,
    /// Weather hubs: sensor name to member device ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sensor_sources: BTreeMap<String, String>,
}

impl Default for HubSettings {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: HubKind::SafetyMonitor,
            members: Vec::new(),
            min_safe: None,
            sensor_sources: BTreeMap::new(),
        }
    }
}

pub(crate) fn validate_hubs(hubs: &[HubSettings], out: &mut Vec<Violation>) {
    for (i, hub) in hubs.iter().enumerate() {
        let p = format!("/hubs/{i}");
        let id_ok = (1..=32).contains(&hub.id.len())
            && hub
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !id_ok {
            push(
                out,
                &format!("{p}/id"),
                "must be 1 to 32 of a-z, 0-9, '-'".into(),
            );
        }
        if hubs[..i].iter().any(|other| other.id == hub.id) {
            push(out, &format!("{p}/id"), "duplicate hub id".into());
        }
        if hub.members.is_empty() {
            push(out, &format!("{p}/members"), "at least one member".into());
        }
        for (j, member) in hub.members.iter().enumerate() {
            if member.is_empty() || member.starts_with("hub:") {
                push(
                    out,
                    &format!("{p}/members/{j}"),
                    "must be a device id that is not a hub".into(),
                );
            } else if hub.members[..j].contains(member) {
                push(out, &format!("{p}/members/{j}"), "duplicate member".into());
            }
        }
        if let Some(min) = hub.min_safe {
            if hub.kind != HubKind::SafetyMonitor {
                push(
                    out,
                    &format!("{p}/minSafe"),
                    "only for safety monitor hubs".into(),
                );
            } else if min == 0 || usize::try_from(min).map_or(true, |m| m > hub.members.len()) {
                push(
                    out,
                    &format!("{p}/minSafe"),
                    "must be 1 to the member count".into(),
                );
            }
        }
        if !hub.sensor_sources.is_empty() && hub.kind != HubKind::Weather {
            push(
                out,
                &format!("{p}/sensorSources"),
                "only for weather hubs".into(),
            );
        }
        for (sensor, member) in &hub.sensor_sources {
            if !WEATHER_SENSORS.contains(&sensor.as_str()) {
                push(
                    out,
                    &format!("{p}/sensorSources/{sensor}"),
                    "unknown weather sensor".into(),
                );
            } else if !hub.members.contains(member) {
                push(
                    out,
                    &format!("{p}/sensorSources/{sensor}"),
                    "must be one of the members".into(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> HubSettings {
        HubSettings {
            id: "roof-1".into(),
            name: "Roof".into(),
            kind: HubKind::Weather,
            members: vec!["alpaca:x".into(), "weatherweb:open-meteo".into()],
            min_safe: None,
            sensor_sources: BTreeMap::from([("cloudCover".into(), "alpaca:x".into())]),
        }
    }

    #[test]
    fn valid_hub_and_json_shape() {
        let mut out = Vec::new();
        validate_hubs(&[hub()], &mut out);
        assert_eq!(out, []);
        let json = serde_json::to_value(hub()).unwrap();
        assert_eq!(json["kind"], "weather");
        assert_eq!(json["sensorSources"]["cloudCover"], "alpaca:x");
        assert!(json.get("minSafe").is_none());
    }

    #[test]
    fn invalid_hubs() {
        let mut bad = hub();
        bad.id = "Roof".into();
        bad.members.push("hub:other".into());
        bad.min_safe = Some(1);
        bad.sensor_sources.insert("fwhm".into(), "alpaca:x".into());
        bad.sensor_sources
            .insert("humidity".into(), "alpaca:missing".into());
        let mut out = Vec::new();
        validate_hubs(&[bad, hub(), hub()], &mut out);
        let pointers: Vec<_> = out.iter().map(|v| v.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/hubs/0/id",
                "/hubs/0/members/2",
                "/hubs/0/minSafe",
                "/hubs/0/sensorSources/fwhm",
                "/hubs/0/sensorSources/humidity",
                "/hubs/2/id",
            ]
        );
    }

    #[test]
    fn web_weather_limits() {
        let mut settings = WebWeatherSettings {
            poll_interval_s: 10.0,
            open_weather_map_api_key: "a b".into(),
            ..WebWeatherSettings::default()
        };
        let mut out = Vec::new();
        settings.validate("/webWeather", &mut out);
        assert_eq!(out.len(), 2);
        settings.poll_interval_s = 600.0;
        settings.open_weather_map_api_key = "abc123".into();
        out.clear();
        settings.validate("/webWeather", &mut out);
        assert_eq!(out, []);
    }
}
