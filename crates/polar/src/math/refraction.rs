// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/RefractionParameters.cs

//! Refraction inputs for the TPPA observing site.

use ferrosky_astrometry::Atmosphere;

/// Local weather and wavelength used for atmospheric refraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefractionParameters {
    /// Pressure at the observing site, in hPa.
    pub pressure_hpa: f64,
    /// Air temperature in degrees Celsius.
    pub temperature_c: f64,
    /// Relative humidity on the 0 to 1 scale used by ERFA.
    pub relative_humidity: f64,
    /// Wavelength in micrometres.
    pub wavelength_um: f64,
}

impl RefractionParameters {
    /// Explicitly disable refraction.
    pub const VACUUM: Self = Self {
        pressure_hpa: 0.0,
        temperature_c: 15.0,
        relative_humidity: 0.0,
        wavelength_um: 0.55,
    };

    /// Build parameters from connected weather readings (relative humidity in percent).
    ///
    /// Missing or invalid readings fall back to the standard optical conditions.
    #[must_use]
    pub fn from_weather(
        pressure_hpa: Option<f64>,
        temperature_c: Option<f64>,
        relative_humidity_pct: Option<f64>,
        wavelength_um: f64,
    ) -> Self {
        let defaults = Self::default();
        Self {
            pressure_hpa: pressure_hpa
                .filter(|value| (500.0..=10_000.0).contains(value))
                .unwrap_or(defaults.pressure_hpa),
            temperature_c: temperature_c
                .filter(|value| (-100.0..=100.0).contains(value))
                .unwrap_or(defaults.temperature_c),
            relative_humidity: relative_humidity_pct
                .filter(|value| (0.0..=100.0).contains(value))
                .map_or(defaults.relative_humidity, |value| value / 100.0),
            wavelength_um: if (0.1..=1_000_000.0).contains(&wavelength_um) {
                wavelength_um
            } else {
                defaults.wavelength_um
            },
        }
    }

    /// Build the ERFA atmosphere. Invalid explicit parameters fall back to geometric altitude.
    #[must_use]
    pub fn atmosphere(self) -> Atmosphere {
        Atmosphere::new(
            self.pressure_hpa,
            self.temperature_c,
            self.relative_humidity,
            self.wavelength_um,
        )
        .unwrap_or(Atmosphere::VACUUM)
    }
}

impl Default for RefractionParameters {
    fn default() -> Self {
        Self {
            pressure_hpa: 1013.25,
            ..Self::VACUUM
        }
    }
}
