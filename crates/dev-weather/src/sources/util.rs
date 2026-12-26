// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Astrometry/AstroUtil.cs

//! Meteorological helpers shared by the web sources (`AstroUtil`).

use std::fmt::Write as _;

use ferrosky_equipment::{WeatherReading, WeatherSensor};
use serde_json::Value;

/// Kilometres per hour to metres per second, as NINA's Open-Meteo client converts.
pub(crate) const KMH_TO_MS: f64 = 0.277_778;

/// Magnus approximation of the dew point in °C (`ApproximateDewPoint`). `None` when the
/// inputs give no finite result (for example 0 % humidity).
pub(crate) fn dew_point(temperature: f64, humidity: f64) -> Option<f64> {
    // 0 °C <= T <= 50 °C: error <= 0.05 %; -40 °C <= T < 0 °C: error <= 0.06 %
    let (b, c) = if temperature < 0.0 {
        (17.966, 247.15)
    } else {
        (17.368, 233.88)
    };
    let gamma = (humidity / 100.0).ln() + (b * temperature) / (c + temperature);
    let dew = (c * gamma) / (b - gamma);
    dew.is_finite().then_some(dew)
}

/// Station pressure from mean-sea-level pressure with the ISO 2533:1975 standard
/// atmosphere (`MslToLocalPressure`).
pub(crate) fn msl_to_local_pressure(msl: f64, elevation_m: f64) -> f64 {
    msl * (1.0 - 2.25577e-5 * elevation_m).powf(5.25588)
}

/// Number at a JSON pointer.
pub(crate) fn number(value: &Value, pointer: &str) -> Option<f64> {
    value
        .pointer(pointer)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

/// `.NET`'s `double.IsNormal` for optional values: finite, non-zero and not subnormal.
pub(crate) fn normal(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_normal())
}

/// Reading list in sensor order, with the dew point derived when it is missing.
pub(crate) fn readings(mut values: Vec<(WeatherSensor, Option<f64>)>) -> Vec<WeatherReading> {
    let get = |values: &[(WeatherSensor, Option<f64>)], sensor| {
        values
            .iter()
            .find(|(s, _)| *s == sensor)
            .and_then(|(_, v)| *v)
    };
    if !values.iter().any(|(s, _)| *s == WeatherSensor::DewPoint) {
        let dew = get(&values, WeatherSensor::Temperature)
            .zip(get(&values, WeatherSensor::Humidity))
            .and_then(|(t, h)| dew_point(t, h));
        values.push((WeatherSensor::DewPoint, dew));
    }
    values
        .into_iter()
        .map(|(sensor, value)| WeatherReading::new(sensor, value))
        .collect()
}

/// Percent-encode a query value (RFC 3986 unreserved characters pass).
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dew_point_matches_magnus() {
        // Reference values computed independently with Python.
        let dew = dew_point(20.0, 50.0).unwrap();
        assert!((dew - 9.458_047).abs() < 1e-5, "{dew}");
        let cold = dew_point(-5.0, 80.0).unwrap();
        assert!((cold - (-7.911_308)).abs() < 1e-5, "{cold}");
        assert_eq!(dew_point(10.0, 0.0), None);
    }

    #[test]
    fn standard_atmosphere() {
        assert!((msl_to_local_pressure(1013.25, 0.0) - 1013.25).abs() < 1e-9);
        let p = msl_to_local_pressure(1013.25, 520.0);
        assert!((p - 952.321_16).abs() < 1e-4, "{p}");
    }

    #[test]
    fn query_encoding() {
        assert_eq!(encode("KCASANFR 5&x"), "KCASANFR%205%26x");
    }
}
