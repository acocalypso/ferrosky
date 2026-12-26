// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Weather driver that polls a web service with caching and back-off.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceProperty, PropertyType, WeatherCaps, WeatherDriver, WeatherReading, WeatherStatus,
};
use futures::future::BoxFuture;
use tokio::time::Instant;

use crate::sources::{Credentials, Site, Source};

/// Fetches a URL. The URL may contain an API key, so implementations must not log it or
/// include it in errors.
pub trait Fetch: Send + Sync + 'static {
    /// GET `url` and return the body of a successful response.
    fn get(&self, url: String) -> BoxFuture<'static, DeviceResult<Vec<u8>>>;
}

/// HTTPS fetcher on the shared `reqwest` client.
#[derive(Clone)]
pub struct HttpFetch(reqwest::Client);

impl HttpFetch {
    /// Client with 10 s connect and 20 s request timeouts.
    pub fn new() -> DeviceResult<Self> {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("Ferrosky/", env!("CARGO_PKG_VERSION")))
            .build()
            .map(Self)
            .map_err(|error| DeviceError::new(ErrorKind::Internal, error.without_url().to_string()))
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: String) -> BoxFuture<'static, DeviceResult<Vec<u8>>> {
        let client = self.0.clone();
        Box::pin(async move {
            // `without_url` keeps API keys in the query string out of error messages.
            let failed = |error: reqwest::Error| {
                let kind = if error.is_timeout() {
                    ErrorKind::Timeout
                } else {
                    ErrorKind::Io
                };
                DeviceError::new(kind, error.without_url().to_string())
            };
            let response = client.get(url).send().await.map_err(failed)?;
            let status = response.status();
            if !status.is_success() {
                let message = match status.as_u16() {
                    401 | 403 => "the service rejected the API key".to_owned(),
                    429 => "the service rate limit was exceeded".to_owned(),
                    code => format!("the service answered HTTP {code}"),
                };
                return Err(DeviceError::new(ErrorKind::Driver, message));
            }
            response
                .bytes()
                .await
                .map(|body| body.to_vec())
                .map_err(failed)
        })
    }
}

/// Settings of one web weather device.
#[derive(Clone, Debug)]
pub struct WebWeatherSettings {
    /// Service.
    pub source: Source,
    /// Site for location-based services.
    pub site: Option<Site>,
    /// API key and station.
    pub credentials: Credentials,
    /// Requested poll interval; raised to [`Source::min_interval`].
    pub poll_interval: Duration,
}

impl WebWeatherSettings {
    /// Effective poll interval.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.poll_interval
            .clamp(self.source.min_interval(), Duration::from_secs(3600))
    }
}

/// Retry delay after the first failed fetch; doubles per failure up to the poll interval.
const RETRY_BASE: Duration = Duration::from_secs(30);
/// Cached readings are served this many poll intervals after the last success.
const STALE_INTERVALS: u32 = 3;

struct Cache {
    fetched: Instant,
    readings: Vec<WeatherReading>,
}

/// Weather device backed by a web service. Readings are fetched at most once per poll
/// interval, whatever the actor's poll rate; failures back off and the last readings stay
/// valid for three intervals.
pub struct WebWeather {
    settings: WebWeatherSettings,
    fetch: Arc<dyn Fetch>,
    cache: Option<Cache>,
    next_fetch: Option<Instant>,
    failures: u32,
    last_error: Option<String>,
}

impl WebWeather {
    /// Driver for `settings` using `fetch`.
    pub fn new(settings: WebWeatherSettings, fetch: Arc<dyn Fetch>) -> Self {
        Self {
            settings,
            fetch,
            cache: None,
            next_fetch: None,
            failures: 0,
            last_error: None,
        }
    }

    async fn fetch(&mut self) -> DeviceResult<()> {
        let url = self
            .settings
            .source
            .url(self.settings.site, &self.settings.credentials);
        let body = self.fetch.get(url).await?;
        let readings = self.settings.source.parse(&body, self.settings.site)?;
        self.cache = Some(Cache {
            fetched: Instant::now(),
            readings,
        });
        Ok(())
    }

    async fn refresh(&mut self) -> DeviceResult<()> {
        let now = Instant::now();
        if self.next_fetch.is_some_and(|next| now < next) {
            return Ok(());
        }
        let interval = self.settings.interval();
        match self.fetch().await {
            Ok(()) => {
                self.failures = 0;
                self.last_error = None;
                self.next_fetch = Some(now + interval);
                Ok(())
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                let backoff = RETRY_BASE
                    .saturating_mul(1 << self.failures.saturating_sub(1).min(16))
                    .min(interval);
                self.next_fetch = Some(now + backoff);
                tracing::warn!(
                    source = self.settings.source.name(),
                    error = %error,
                    retry_s = backoff.as_secs(),
                    "weather fetch failed"
                );
                self.last_error = Some(error.message.clone());
                Err(error)
            }
        }
    }
}

impl WeatherDriver for WebWeather {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.settings
            .source
            .validate(self.settings.site, &self.settings.credentials)?;
        self.next_fetch = None;
        self.failures = 0;
        self.refresh().await
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.cache = None;
        self.next_fetch = None;
        std::future::ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<WeatherCaps>> + Send {
        std::future::ready(Ok(WeatherCaps {
            sensors: self.settings.source.sensors(),
        }))
    }

    async fn status(&mut self) -> DeviceResult<WeatherStatus> {
        let refreshed = self.refresh().await;
        let stale_after = self.settings.interval() * STALE_INTERVALS;
        match &self.cache {
            Some(cache) if cache.fetched.elapsed() <= stale_after => Ok(WeatherStatus {
                readings: cache.readings.clone(),
            }),
            _ => Err(refreshed.err().unwrap_or_else(|| {
                DeviceError::new(ErrorKind::Driver, "weather readings are out of date")
            })),
        }
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        let read_only = |name: &str, label: &str, ty, value| DeviceProperty {
            name: name.into(),
            label: label.into(),
            ty,
            value,
            writable: false,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: None,
        };
        let age = self
            .cache
            .as_ref()
            .map(|cache| cache.fetched.elapsed().as_secs());
        let mut interval = read_only(
            "pollIntervalS",
            "Poll interval",
            PropertyType::Integer,
            self.settings.interval().as_secs().into(),
        );
        interval.unit = Some("s".into());
        let mut age = read_only(
            "readingAgeS",
            "Age of the readings",
            PropertyType::Integer,
            age.into(),
        );
        age.unit = Some("s".into());
        let error = read_only(
            "lastFetchError",
            "Last fetch error",
            PropertyType::String,
            self.last_error.clone().into(),
        );
        std::future::ready(Ok(vec![interval, age, error]))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ferrosky_equipment::WeatherSensor;

    use super::*;

    struct Scripted {
        calls: AtomicUsize,
        fail: parking_lot::Mutex<bool>,
    }

    impl Fetch for Arc<Scripted> {
        fn get(&self, url: String) -> BoxFuture<'static, DeviceResult<Vec<u8>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert!(url.starts_with("https://api.open-meteo.com/"));
            let fail = *self.fail.lock();
            Box::pin(async move {
                if fail {
                    Err(DeviceError::new(ErrorKind::Io, "offline"))
                } else {
                    Ok(include_bytes!("../fixtures/open-meteo.json").to_vec())
                }
            })
        }
    }

    fn driver() -> (WebWeather, Arc<Scripted>) {
        let scripted = Arc::new(Scripted {
            calls: AtomicUsize::new(0),
            fail: parking_lot::Mutex::new(false),
        });
        let settings = WebWeatherSettings {
            source: Source::OpenMeteo,
            site: Some(Site {
                latitude_deg: 48.0,
                longitude_deg: 11.0,
                elevation_m: 500.0,
            }),
            credentials: Credentials::default(),
            // Below the minimum: raised to 60 s.
            poll_interval: Duration::from_secs(1),
        };
        (
            WebWeather::new(settings, Arc::new(scripted.clone())),
            scripted,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn polls_at_most_once_per_interval() {
        let (mut weather, fetch) = driver();
        weather.connect().await.unwrap();
        for _ in 0..30 {
            let status = weather.status().await.unwrap();
            assert!(
                status
                    .readings
                    .iter()
                    .any(|r| r.sensor == WeatherSensor::CloudCover && r.value == Some(37.0))
            );
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_secs(31)).await;
        weather.status().await.unwrap();
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn failures_back_off_and_stale_readings_expire() {
        let (mut weather, fetch) = driver();
        weather.connect().await.unwrap();
        *fetch.fail.lock() = true;
        tokio::time::advance(Duration::from_secs(60)).await;
        // The fetch fails but the last readings are still fresh enough.
        weather.status().await.unwrap();
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 2);
        // Back-off: no new request within 30 s.
        tokio::time::advance(Duration::from_secs(20)).await;
        weather.status().await.unwrap();
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 2);
        tokio::time::advance(Duration::from_secs(200)).await;
        let error = weather.status().await.unwrap_err();
        assert_eq!(error.message, "offline");
        let props = weather.properties().await.unwrap();
        assert_eq!(props[2].value, serde_json::json!("offline"));
    }

    #[tokio::test]
    async fn missing_key_fails_connect_without_a_request() {
        let (mut weather, fetch) = driver();
        weather.settings.source = Source::OpenWeatherMap;
        let error = weather.connect().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument);
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 0);
    }

    /// Live check against the real services. Run with
    /// `cargo test -p ferrosky-dev-weather live_ -- --ignored --nocapture`; keyed sources
    /// need `FERROSKY_OWM_KEY` (never commit a key).
    async fn live(source: Source, credentials: Credentials) {
        let site = Some(Site {
            latitude_deg: 48.137,
            longitude_deg: 11.575,
            elevation_m: 520.0,
        });
        let fetch = HttpFetch::new().unwrap();
        let body = fetch.get(source.url(site, &credentials)).await.unwrap();
        let readings = source.parse(&body, site).unwrap();
        println!("{}: {readings:?}", source.name());
        assert!(readings.iter().any(|reading| reading.value.is_some()));
    }

    #[tokio::test]
    #[ignore = "network"]
    async fn live_open_meteo() {
        live(Source::OpenMeteo, Credentials::default()).await;
    }

    #[tokio::test]
    #[ignore = "network and FERROSKY_OWM_KEY"]
    async fn live_open_weather_map() {
        let api_key = std::env::var("FERROSKY_OWM_KEY").expect("FERROSKY_OWM_KEY");
        let credentials = Credentials {
            api_key,
            station: String::new(),
        };
        live(Source::OpenWeatherMap, credentials).await;
    }
}
