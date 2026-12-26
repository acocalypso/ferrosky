// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyWeatherData/OpenWeatherMap.cs

//! `OpenWeatherMap` current weather (`OpenWeatherMap`).

use ferrosky_equipment::{WeatherReading, WeatherSensor as S};
use serde_json::Value;

use super::Site;
use super::util::{msl_to_local_pressure, normal, number, readings};

const BASE_URL: &str = "https://api.openweathermap.org/data/2.5/weather";

pub(super) fn url(site: Site, key: &str) -> String {
    format!(
        "{BASE_URL}?appid={key}&lat={}&lon={}",
        site.latitude_deg, site.longitude_deg
    )
}

/// `elevation_m` is the site elevation; without a normal value the ground-level pressure is
/// used, otherwise the sea-level pressure is reduced to the site.
pub(super) fn parse(value: &Value, elevation_m: f64) -> Option<Vec<WeatherReading>> {
    let main = value.get("main")?;
    let temperature = number(main, "/temp").map(|kelvin| kelvin - 273.15);
    let pressure = if elevation_m.is_normal() {
        normal(number(main, "/sea_level"))
            .or_else(|| normal(number(main, "/pressure")))
            .map(|msl| msl_to_local_pressure(msl, elevation_m))
    } else {
        normal(number(main, "/grnd_level"))
    };
    Some(readings(vec![
        (S::Temperature, temperature),
        (S::Pressure, pressure),
        (S::Humidity, number(main, "/humidity")),
        (S::RainRate, Some(number(value, "/rain/1h").unwrap_or(0.0))),
        (S::WindSpeed, number(value, "/wind/speed")),
        (S::WindDirection, number(value, "/wind/deg")),
        (S::WindGust, number(value, "/wind/gust")),
        (S::CloudCover, number(value, "/clouds/all")),
    ]))
}
