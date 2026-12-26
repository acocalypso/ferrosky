// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Weather devices for the web services configured in the active profile.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_weather};
use futures::future::BoxFuture;
use parking_lot::Mutex;

use crate::driver::{Fetch, HttpFetch, WebWeather, WebWeatherSettings};
use crate::sources::{Credentials, Site, Source};

/// Backend key and ID prefix.
pub const BACKEND: &str = "weatherweb";

/// Web weather configuration, read from the active profile when devices are listed or
/// opened. API keys are secrets; `Debug` redacts them.
#[derive(Clone, Default, PartialEq)]
pub struct WebWeatherConfig {
    /// Observing site.
    pub site: Option<Site>,
    /// `OpenWeatherMap` API key.
    pub open_weather_map_api_key: String,
    /// Weather Underground API key.
    pub weather_underground_api_key: String,
    /// Weather Underground station ID.
    pub weather_underground_station: String,
    /// The Weather Company API key.
    pub weather_company_api_key: String,
    /// Requested poll interval (each service enforces its own minimum).
    pub poll_interval: Duration,
}

impl std::fmt::Debug for WebWeatherConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let secret = |key: &String| if key.is_empty() { "" } else { "<redacted>" };
        f.debug_struct("WebWeatherConfig")
            .field("site", &self.site)
            .field(
                "open_weather_map_api_key",
                &secret(&self.open_weather_map_api_key),
            )
            .field(
                "weather_underground_api_key",
                &secret(&self.weather_underground_api_key),
            )
            .field(
                "weather_underground_station",
                &self.weather_underground_station,
            )
            .field(
                "weather_company_api_key",
                &secret(&self.weather_company_api_key),
            )
            .field("poll_interval", &self.poll_interval)
            .finish()
    }
}

impl WebWeatherConfig {
    /// Credentials for `source`.
    #[must_use]
    pub fn credentials(&self, source: Source) -> Credentials {
        let api_key = match source {
            Source::OpenMeteo => String::new(),
            Source::OpenWeatherMap => self.open_weather_map_api_key.clone(),
            Source::WeatherUnderground => self.weather_underground_api_key.clone(),
            Source::WeatherCompany => self.weather_company_api_key.clone(),
        };
        let station = if source == Source::WeatherUnderground {
            self.weather_underground_station.clone()
        } else {
            String::new()
        };
        Credentials { api_key, station }
    }

    /// Whether `source` is configured (Open-Meteo needs only the site).
    #[must_use]
    pub fn offers(&self, source: Source) -> bool {
        match source {
            Source::OpenMeteo => self.site.is_some(),
            Source::WeatherUnderground => {
                !self.weather_underground_api_key.trim().is_empty()
                    && !self.weather_underground_station.trim().is_empty()
            }
            _ => !self.credentials(source).api_key.trim().is_empty(),
        }
    }
}

type ConfigFn = Arc<dyn Fn() -> WebWeatherConfig + Send + Sync>;

/// Provider for Open-Meteo, `OpenWeatherMap`, Weather Underground and The Weather Company.
pub struct WebWeatherProvider {
    config: ConfigFn,
    fetch: Mutex<Option<Arc<dyn Fetch>>>,
}

impl WebWeatherProvider {
    /// Provider that reads its configuration from `config` (the active profile).
    pub fn new(config: impl Fn() -> WebWeatherConfig + Send + Sync + 'static) -> Self {
        Self {
            config: Arc::new(config),
            fetch: Mutex::new(None),
        }
    }

    /// Use `fetch` instead of HTTPS (tests).
    #[must_use]
    pub fn with_fetch(self, fetch: Arc<dyn Fetch>) -> Self {
        *self.fetch.lock() = Some(fetch);
        self
    }

    fn fetcher(&self) -> DeviceResult<Arc<dyn Fetch>> {
        let mut fetch = self.fetch.lock();
        if let Some(fetch) = fetch.as_ref() {
            return Ok(fetch.clone());
        }
        let http: Arc<dyn Fetch> = Arc::new(HttpFetch::new()?);
        *fetch = Some(http.clone());
        Ok(http)
    }
}

fn descriptor(source: Source, kind: DeviceKind) -> DeviceDescriptor {
    let mut d = DeviceDescriptor::new(
        format!("{BACKEND}:{}", source.key()),
        source.name(),
        BACKEND,
        kind,
    );
    d.description = format!("Current conditions from {}", source.name());
    d.driver_info = "Ferrosky web weather client".into();
    d.driver_version = env!("CARGO_PKG_VERSION").into();
    d
}

fn source_of(id: &str) -> Option<Source> {
    Source::from_key(id.strip_prefix(BACKEND)?.strip_prefix(':')?)
}

impl DeviceProvider for WebWeatherProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        let config = (self.config)();
        let items = if kind == DeviceKind::Weather {
            Source::ALL
                .into_iter()
                .filter(|source| config.offers(*source))
                .map(|source| descriptor(source, kind))
                .collect()
        } else {
            Vec::new()
        };
        Box::pin(std::future::ready(Ok(items)))
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        (kind == DeviceKind::Weather)
            .then(|| source_of(id))
            .flatten()
            .map(|source| descriptor(source, kind))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let source = source_of(&ctx.descriptor.id)
                .filter(|_| ctx.kind == DeviceKind::Weather)
                .ok_or_else(|| {
                    DeviceError::new(
                        ErrorKind::NotFound,
                        format!("unknown web weather device {}", ctx.descriptor.id),
                    )
                })?;
            let config = (self.config)();
            let settings = WebWeatherSettings {
                source,
                site: config.site,
                credentials: config.credentials(source),
                poll_interval: config.poll_interval,
            };
            let driver = WebWeather::new(settings, self.fetcher()?);
            Ok(spawn_weather(driver, ctx).into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> WebWeatherConfig {
        WebWeatherConfig {
            site: Some(Site {
                latitude_deg: 1.0,
                longitude_deg: 2.0,
                elevation_m: 3.0,
            }),
            open_weather_map_api_key: "owmkey".into(),
            weather_underground_api_key: "wukey".into(),
            weather_underground_station: String::new(),
            weather_company_api_key: String::new(),
            poll_interval: Duration::from_secs(600),
        }
    }

    #[tokio::test]
    async fn lists_configured_sources() {
        let provider = WebWeatherProvider::new(config);
        let ids: Vec<_> = provider
            .discover(DeviceKind::Weather)
            .await
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(ids, ["weatherweb:open-meteo", "weatherweb:openweathermap"]);
        assert_eq!(
            provider.discover(DeviceKind::Switch).await.unwrap().len(),
            0
        );
        assert!(
            provider
                .resolve(DeviceKind::Weather, "weatherweb:weather-company")
                .is_some()
        );
        assert!(
            provider
                .resolve(DeviceKind::Weather, "weatherweb:x")
                .is_none()
        );
    }

    #[test]
    fn debug_redacts_keys() {
        let text = format!("{:?}", config());
        assert!(
            !text.contains("owmkey") && !text.contains("wukey"),
            "{text}"
        );
    }
}
