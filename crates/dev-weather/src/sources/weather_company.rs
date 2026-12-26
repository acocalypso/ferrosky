// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyWeatherData/TheWeatherCompany.cs

//! The Weather Company observations (`TheWeatherCompany`).
//!
//! Deviation from NINA: `wspd` is reported in km/h for metric units and is converted to
//! m/s here; NINA passes it through unchanged.

use ferrosky_equipment::{WeatherReading, WeatherSensor as S};
use serde_json::Value;

use super::Site;
use super::util::{KMH_TO_MS, number, readings};

const BASE_URL: &str = "https://api.weather.com/v1";

pub(super) fn url(site: Site, key: &str) -> String {
    format!(
        "{BASE_URL}/geocode/{}/{}/observations.json?language=en-US&units=m&apiKey={key}",
        site.latitude_deg, site.longitude_deg
    )
}

/// Cloud cover in percent for a METAR sky condition code (NINA's mapping).
fn cloud_cover(code: &str) -> f64 {
    match code {
        "SKC" => 0.0,
        "CLR" => 20.0,
        "SCT" => 40.0,
        "FEW" => 60.0,
        "BKN" => 80.0,
        _ => 100.0,
    }
}

pub(super) fn parse(value: &Value) -> Option<Vec<WeatherReading>> {
    let observation = value.get("observation")?;
    let clouds = observation
        .get("clds")
        .map(|code| cloud_cover(code.as_str().unwrap_or_default()));
    Some(readings(vec![
        (S::Temperature, number(observation, "/temp")),
        (S::Pressure, number(observation, "/pressure")),
        (S::Humidity, number(observation, "/rh")),
        (
            S::WindSpeed,
            number(observation, "/wspd").map(|v| v * KMH_TO_MS),
        ),
        (S::WindDirection, number(observation, "/wdir")),
        (S::CloudCover, clouds),
    ]))
}
