// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyWeatherData/WeatherUnderground.cs

//! Weather Underground personal weather station (`WeatherUnderground`).

use ferrosky_equipment::{WeatherReading, WeatherSensor as S};
use serde_json::Value;

use super::util::{encode, number, readings};

const BASE_URL: &str = "https://api.weather.com/v2/pws/observations/current";
/// NINA's km/h to m/s factor for this service.
const KMH_TO_MS: f64 = 0.2778;

pub(super) fn url(station: &str, key: &str) -> String {
    format!(
        "{BASE_URL}?stationId={}&format=json&units=m&apiKey={key}&numericPrecision=decimal",
        encode(station)
    )
}

pub(super) fn parse(value: &Value) -> Option<Vec<WeatherReading>> {
    let observation = value.get("observations")?.get(0)?;
    let metric = |key: &str| number(observation, &format!("/metric/{key}"));
    Some(readings(vec![
        (S::Temperature, metric("temp")),
        (S::Pressure, metric("pressure")),
        (S::DewPoint, metric("dewpt")),
        (S::Humidity, number(observation, "/humidity")),
        (S::RainRate, metric("precipRate")),
        (S::WindSpeed, metric("windSpeed").map(|v| v * KMH_TO_MS)),
        (S::WindDirection, number(observation, "/winddir")),
        (S::WindGust, metric("windGust").map(|v| v * KMH_TO_MS)),
    ]))
}
