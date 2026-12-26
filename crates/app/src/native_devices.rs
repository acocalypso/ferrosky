// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Registration of the native serial, `OnStep`, web weather and hub providers (M10). Their
//! configuration is read from the active profile whenever devices are listed or opened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_dev_hub::{HubConfig, HubProvider, ManagerMembers, SafetyRule, sensor_from_key};
use ferrosky_dev_weather::{Site, WebWeatherConfig, WebWeatherProvider};
use ferrosky_equipment::DeviceManager;
use ferrosky_profile::ProfileStore;
use ferrosky_profile::settings::{HubKind, HubSettings, Settings};

/// Register the providers with `manager`. `raw_library` is the configured `LibRaw` file for DSLR
/// images.
pub(crate) fn register(
    manager: &Arc<DeviceManager>,
    profiles: &Arc<ProfileStore>,
    raw_library: Option<PathBuf>,
) {
    manager.register_provider(Arc::new(ferrosky_dev_serial::SerialProvider::new()));
    manager.register_provider(Arc::new(ferrosky_dev_onstep::OnStepProvider::new()));
    manager.register_provider(Arc::new(ferrosky_dev_gphoto::GphotoProvider::new(
        raw_library,
    )));
    let weather_profiles = profiles.clone();
    manager.register_provider(Arc::new(WebWeatherProvider::new(move || {
        web_weather(&weather_profiles.active().settings)
    })));
    let hub_profiles = profiles.clone();
    manager.register_provider(Arc::new(HubProvider::new(
        move || hubs(&hub_profiles.active().settings),
        Arc::new(ManagerMembers(Arc::downgrade(manager))),
    )));
}

fn web_weather(settings: &Settings) -> WebWeatherConfig {
    let web = settings.web_weather.clone().unwrap_or_default();
    WebWeatherConfig {
        site: Some(Site {
            latitude_deg: settings.site.latitude_deg,
            longitude_deg: settings.site.longitude_deg,
            elevation_m: settings.site.elevation_m,
        }),
        open_weather_map_api_key: web.open_weather_map_api_key,
        weather_underground_api_key: web.weather_underground_api_key,
        weather_underground_station: web.weather_underground_station,
        weather_company_api_key: web.weather_company_api_key,
        poll_interval: Duration::from_secs_f64(web.poll_interval_s.clamp(60.0, 3600.0)),
    }
}

fn hub(settings: &HubSettings) -> HubConfig {
    use ferrosky_core::kind::DeviceKind;
    HubConfig {
        id: settings.id.clone(),
        name: if settings.name.trim().is_empty() {
            settings.id.clone()
        } else {
            settings.name.clone()
        },
        kind: match settings.kind {
            HubKind::SafetyMonitor => DeviceKind::SafetyMonitor,
            HubKind::Switch => DeviceKind::Switch,
            HubKind::Weather => DeviceKind::Weather,
        },
        members: settings.members.clone(),
        safety_rule: settings
            .min_safe
            .and_then(|count| usize::try_from(count).ok())
            .map_or(SafetyRule::AllSafe, SafetyRule::AtLeast),
        sensor_sources: settings
            .sensor_sources
            .iter()
            .filter_map(|(sensor, member)| Some((sensor_from_key(sensor)?, member.clone())))
            .collect(),
    }
}

fn hubs(settings: &Settings) -> Vec<HubConfig> {
    settings.hubs.iter().map(hub).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ferrosky_equipment::WeatherSensor;
    use ferrosky_profile::settings::WebWeatherSettings;

    use super::*;

    #[test]
    fn maps_profile_settings() {
        let mut settings = Settings {
            web_weather: Some(WebWeatherSettings {
                open_weather_map_api_key: "abc".into(),
                poll_interval_s: 900.0,
                ..WebWeatherSettings::default()
            }),
            ..Settings::default()
        };
        settings.hubs.push(HubSettings {
            id: "wx".into(),
            name: String::new(),
            kind: HubKind::Weather,
            members: vec!["a".into(), "b".into()],
            min_safe: None,
            sensor_sources: BTreeMap::from([("humidity".into(), "b".into())]),
        });
        let weather = web_weather(&settings);
        assert_eq!(weather.open_weather_map_api_key, "abc");
        assert_eq!(weather.poll_interval, Duration::from_mins(15));
        assert_eq!(
            weather.site.unwrap().latitude_deg,
            settings.site.latitude_deg
        );
        let hubs = hubs(&settings);
        assert_eq!(hubs[0].name, "wx");
        assert_eq!(
            hubs[0].sensor_sources,
            [(WeatherSensor::Humidity, "b".into())]
        );
        assert!(hubs[0].validate().is_ok());
    }
}
