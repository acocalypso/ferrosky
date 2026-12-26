// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyWeatherData/OpenMeteo.cs

//! Open-Meteo current conditions (`OpenMeteo`).

use ferrosky_equipment::{WeatherReading, WeatherSensor as S};
use serde_json::Value;

use super::Site;
use super::util::{KMH_TO_MS, number, readings};

const BASE_URL: &str = "https://api.open-meteo.com/v1/forecast";
const PARAMETERS: &str = "current=temperature_2m,relative_humidity_2m,precipitation,cloud_cover,surface_pressure,wind_direction_10m,wind_speed_10m,wind_gusts_10m";

pub(super) fn url(site: Site) -> String {
    format!(
        "{BASE_URL}?latitude={}&longitude={}&{PARAMETERS}",
        site.latitude_deg, site.longitude_deg
    )
}

pub(super) fn parse(value: &Value) -> Option<Vec<WeatherReading>> {
    let current = value.get("current")?;
    let get = |key: &str| number(current, &format!("/{key}"));
    Some(readings(vec![
        (S::Temperature, get("temperature_2m")),
        (S::Pressure, get("surface_pressure")),
        (S::Humidity, get("relative_humidity_2m")),
        (S::WindDirection, get("wind_direction_10m")),
        (S::WindSpeed, get("wind_speed_10m").map(|v| v * KMH_TO_MS)),
        (S::WindGust, get("wind_gusts_10m").map(|v| v * KMH_TO_MS)),
        (S::CloudCover, get("cloud_cover")),
        // Precipitation of the current interval, reported by NINA as the rain rate.
        (S::RainRate, get("precipitation")),
    ]))
}
