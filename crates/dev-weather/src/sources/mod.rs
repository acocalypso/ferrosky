// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Web weather services: request URLs and response mapping to weather readings.

mod open_meteo;
mod open_weather_map;
mod util;
mod weather_company;
mod weather_underground;

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{WeatherReading, WeatherSensor};

/// Observing site used for location-based queries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Site {
    /// Latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Elevation above sea level in metres.
    pub elevation_m: f64,
}

/// Credentials and site for building a request. The API keys are secrets: they appear
/// only in the request URL, which is never logged.
#[derive(Clone, Default, PartialEq)]
pub struct Credentials {
    /// API key, if the service needs one.
    pub api_key: String,
    /// Personal weather station ID (Weather Underground).
    pub station: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("station", &self.station)
            .finish()
    }
}

/// A supported web weather service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Open-Meteo (no key).
    OpenMeteo,
    /// `OpenWeatherMap` current weather (API key).
    OpenWeatherMap,
    /// Weather Underground personal weather station (API key and station ID).
    WeatherUnderground,
    /// The Weather Company observations (API key).
    WeatherCompany,
}

impl Source {
    /// Every source.
    pub const ALL: [Self; 4] = [
        Self::OpenMeteo,
        Self::OpenWeatherMap,
        Self::WeatherUnderground,
        Self::WeatherCompany,
    ];

    /// Key used in device IDs.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::OpenMeteo => "open-meteo",
            Self::OpenWeatherMap => "openweathermap",
            Self::WeatherUnderground => "weather-underground",
            Self::WeatherCompany => "weather-company",
        }
    }

    /// Source for an ID key.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.key() == key)
    }

    /// Display name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OpenMeteo => "Open-Meteo",
            Self::OpenWeatherMap => "OpenWeatherMap",
            Self::WeatherUnderground => "Weather Underground",
            Self::WeatherCompany => "The Weather Company",
        }
    }

    /// Shortest poll interval allowed for the free tiers (Open-Meteo 10 000 calls a day,
    /// Weather Underground and The Weather Company 1 500 a day, `OpenWeatherMap` updates every
    /// 10 minutes).
    #[must_use]
    pub const fn min_interval(self) -> Duration {
        match self {
            Self::OpenMeteo | Self::WeatherUnderground | Self::WeatherCompany => {
                Duration::from_secs(60)
            }
            Self::OpenWeatherMap => Duration::from_secs(120),
        }
    }

    /// Sensors the source reports.
    #[must_use]
    pub fn sensors(self) -> Vec<WeatherSensor> {
        use WeatherSensor as S;
        match self {
            Self::OpenMeteo | Self::OpenWeatherMap => vec![
                S::Temperature,
                S::Pressure,
                S::Humidity,
                S::WindDirection,
                S::WindSpeed,
                S::WindGust,
                S::CloudCover,
                S::RainRate,
                S::DewPoint,
            ],
            Self::WeatherUnderground => vec![
                S::Temperature,
                S::Pressure,
                S::DewPoint,
                S::Humidity,
                S::RainRate,
                S::WindSpeed,
                S::WindDirection,
                S::WindGust,
            ],
            Self::WeatherCompany => vec![
                S::Temperature,
                S::Pressure,
                S::Humidity,
                S::WindSpeed,
                S::WindDirection,
                S::CloudCover,
                S::DewPoint,
            ],
        }
    }

    /// Check that the request inputs are present and well-formed.
    pub fn validate(self, site: Option<Site>, credentials: &Credentials) -> DeviceResult<()> {
        let missing = |what: &str| {
            DeviceError::new(
                ErrorKind::InvalidArgument,
                format!("{}: {what}", self.name()),
            )
        };
        let key = credentials.api_key.trim();
        if self != Self::OpenMeteo && key.is_empty() {
            return Err(missing("no API key is configured"));
        }
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(missing("the API key contains invalid characters"));
        }
        match self {
            Self::WeatherUnderground if credentials.station.trim().is_empty() => {
                Err(missing("no station ID is configured"))
            }
            Self::WeatherUnderground => Ok(()),
            _ => match site {
                Some(site) if site.latitude_deg.is_finite() && site.longitude_deg.is_finite() => {
                    Ok(())
                }
                _ => Err(missing("the site latitude and longitude are not set")),
            },
        }
    }

    /// Request URL. Contains the API key: never log it.
    pub(crate) fn url(self, site: Option<Site>, credentials: &Credentials) -> String {
        let site = site.unwrap_or(Site {
            latitude_deg: 0.0,
            longitude_deg: 0.0,
            elevation_m: 0.0,
        });
        let key = credentials.api_key.trim();
        match self {
            Self::OpenMeteo => open_meteo::url(site),
            Self::OpenWeatherMap => open_weather_map::url(site, key),
            Self::WeatherUnderground => weather_underground::url(credentials.station.trim(), key),
            Self::WeatherCompany => weather_company::url(site, key),
        }
    }

    /// Map a response body to readings.
    pub fn parse(self, body: &[u8], site: Option<Site>) -> DeviceResult<Vec<WeatherReading>> {
        let value: serde_json::Value = serde_json::from_slice(body).map_err(|error| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("{}: invalid response: {error}", self.name()),
            )
        })?;
        let parsed = match self {
            Self::OpenMeteo => open_meteo::parse(&value),
            Self::OpenWeatherMap => {
                open_weather_map::parse(&value, site.map_or(f64::NAN, |s| s.elevation_m))
            }
            Self::WeatherUnderground => weather_underground::parse(&value),
            Self::WeatherCompany => weather_company::parse(&value),
        };
        parsed.ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("{}: the response has no current observation", self.name()),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: Site = Site {
        latitude_deg: 48.137,
        longitude_deg: 11.575,
        elevation_m: 520.0,
    };

    fn value(readings: &[WeatherReading], sensor: WeatherSensor) -> Option<f64> {
        readings
            .iter()
            .find(|r| r.sensor == sensor)
            .and_then(|r| r.value)
    }

    fn close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("missing value");
        assert!((actual - expected).abs() < 1e-3, "{actual} != {expected}");
    }

    fn creds(key: &str, station: &str) -> Credentials {
        Credentials {
            api_key: key.into(),
            station: station.into(),
        }
    }

    #[test]
    fn urls() {
        assert_eq!(
            Source::OpenMeteo.url(Some(SITE), &Credentials::default()),
            "https://api.open-meteo.com/v1/forecast?latitude=48.137&longitude=11.575&current=temperature_2m,relative_humidity_2m,precipitation,cloud_cover,surface_pressure,wind_direction_10m,wind_speed_10m,wind_gusts_10m"
        );
        assert_eq!(
            Source::OpenWeatherMap.url(Some(SITE), &creds(" abc123 ", "")),
            "https://api.openweathermap.org/data/2.5/weather?appid=abc123&lat=48.137&lon=11.575"
        );
        assert_eq!(
            Source::WeatherUnderground.url(None, &creds("k", "IMUNICH 1")),
            "https://api.weather.com/v2/pws/observations/current?stationId=IMUNICH%201&format=json&units=m&apiKey=k&numericPrecision=decimal"
        );
        assert_eq!(
            Source::WeatherCompany.url(Some(SITE), &creds("k", "")),
            "https://api.weather.com/v1/geocode/48.137/11.575/observations.json?language=en-US&units=m&apiKey=k"
        );
    }

    #[test]
    fn validation() {
        assert!(
            Source::OpenMeteo
                .validate(Some(SITE), &Credentials::default())
                .is_ok()
        );
        assert!(
            Source::OpenMeteo
                .validate(None, &Credentials::default())
                .is_err()
        );
        assert!(
            Source::OpenWeatherMap
                .validate(Some(SITE), &creds("", ""))
                .is_err()
        );
        assert!(
            Source::OpenWeatherMap
                .validate(Some(SITE), &creds("a&b", ""))
                .is_err()
        );
        assert!(
            Source::WeatherUnderground
                .validate(None, &creds("k", ""))
                .is_err()
        );
        assert!(
            Source::WeatherUnderground
                .validate(None, &creds("k", "IX"))
                .is_ok()
        );
        let debug = format!("{:?}", creds("secret123", "IX"));
        assert!(!debug.contains("secret123"), "{debug}");
    }

    #[test]
    fn open_meteo_fixture() {
        let r = Source::OpenMeteo
            .parse(include_bytes!("../../fixtures/open-meteo.json"), Some(SITE))
            .unwrap();
        close(value(&r, WeatherSensor::Temperature), 6.4);
        close(value(&r, WeatherSensor::Humidity), 81.0);
        close(value(&r, WeatherSensor::Pressure), 955.3);
        close(value(&r, WeatherSensor::CloudCover), 37.0);
        close(value(&r, WeatherSensor::RainRate), 0.1);
        close(value(&r, WeatherSensor::WindDirection), 248.0);
        close(value(&r, WeatherSensor::WindSpeed), 11.5 * 0.277_778);
        close(value(&r, WeatherSensor::WindGust), 25.2 * 0.277_778);
        close(
            value(&r, WeatherSensor::DewPoint),
            util::dew_point(6.4, 81.0).unwrap(),
        );
        assert_eq!(r.len(), Source::OpenMeteo.sensors().len());
    }

    #[test]
    fn open_weather_map_fixture() {
        let r = Source::OpenWeatherMap
            .parse(
                include_bytes!("../../fixtures/openweathermap.json"),
                Some(SITE),
            )
            .unwrap();
        close(value(&r, WeatherSensor::Temperature), 279.82 - 273.15);
        close(
            value(&r, WeatherSensor::Pressure),
            util::msl_to_local_pressure(1019.0, 520.0),
        );
        close(value(&r, WeatherSensor::Humidity), 76.0);
        close(value(&r, WeatherSensor::RainRate), 0.25);
        close(value(&r, WeatherSensor::WindSpeed), 3.6);
        close(value(&r, WeatherSensor::WindDirection), 250.0);
        close(value(&r, WeatherSensor::WindGust), 7.2);
        close(value(&r, WeatherSensor::CloudCover), 75.0);
        // Without a site elevation the ground-level pressure is used.
        let r = Source::OpenWeatherMap
            .parse(include_bytes!("../../fixtures/openweathermap.json"), None)
            .unwrap();
        close(value(&r, WeatherSensor::Pressure), 957.0);
    }

    #[test]
    fn open_weather_map_without_rain_or_gusts() {
        let body = br#"{"main":{"temp":273.15,"humidity":50,"pressure":1000},"wind":{"speed":1,"deg":0},"clouds":{"all":0}}"#;
        let r = Source::OpenWeatherMap.parse(body, Some(SITE)).unwrap();
        close(value(&r, WeatherSensor::RainRate), 0.0);
        assert_eq!(value(&r, WeatherSensor::WindGust), None);
        close(value(&r, WeatherSensor::Temperature), 0.0);
    }

    #[test]
    fn weather_underground_fixture() {
        let r = Source::WeatherUnderground
            .parse(
                include_bytes!("../../fixtures/weather-underground.json"),
                None,
            )
            .unwrap();
        close(value(&r, WeatherSensor::Temperature), 5.8);
        close(value(&r, WeatherSensor::Pressure), 1016.6);
        close(value(&r, WeatherSensor::DewPoint), 3.1);
        close(value(&r, WeatherSensor::Humidity), 83.0);
        close(value(&r, WeatherSensor::RainRate), 0.0);
        close(value(&r, WeatherSensor::WindSpeed), 7.2 * 0.2778);
        close(value(&r, WeatherSensor::WindDirection), 225.0);
        close(value(&r, WeatherSensor::WindGust), 14.4 * 0.2778);
        assert!(
            Source::WeatherUnderground
                .parse(br#"{"observations":[]}"#, None)
                .is_err()
        );
    }

    #[test]
    fn weather_company_fixture() {
        let r = Source::WeatherCompany
            .parse(
                include_bytes!("../../fixtures/weather-company.json"),
                Some(SITE),
            )
            .unwrap();
        close(value(&r, WeatherSensor::Temperature), 7.0);
        close(value(&r, WeatherSensor::Pressure), 1017.27);
        close(value(&r, WeatherSensor::Humidity), 87.0);
        close(value(&r, WeatherSensor::WindSpeed), 11.0 * util::KMH_TO_MS);
        close(value(&r, WeatherSensor::WindDirection), 240.0);
        close(value(&r, WeatherSensor::CloudCover), 80.0);
        for (code, cover) in [
            ("SKC", 0.0),
            ("CLR", 20.0),
            ("SCT", 40.0),
            ("FEW", 60.0),
            ("BKN", 80.0),
            ("OVC", 100.0),
            ("???", 100.0),
        ] {
            let body = format!(r#"{{"observation":{{"temp":1,"rh":50,"clds":"{code}"}}}}"#);
            let r = Source::WeatherCompany.parse(body.as_bytes(), None).unwrap();
            close(value(&r, WeatherSensor::CloudCover), cover);
        }
    }

    #[test]
    fn invalid_json_is_a_driver_error() {
        let error = Source::OpenMeteo.parse(b"<html>", None).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Driver);
    }
}
