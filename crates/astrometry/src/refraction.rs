// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (C) 2013-2023, NumFOCUS Foundation (ERFA, derived from IAU SOFA)
// Ported-From: erfa@v2.0.1 src/refco.c
// Ported-From: erfa@v2.0.1 src/atioq.c

//! Atmospheric refraction and opt-in observed horizontal coordinates.

use std::f64::consts::FRAC_PI_2;

use ferrosky_core::coords::{Equatorial, Horizontal, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use crate::sidereal::to_horizontal_with_dut1;

/// Atmospheric coefficients for one observing site and wavelength.
///
/// The model assumes a horizontally uniform atmosphere. It is intended for above-horizon
/// positions and is most reliable above 15 degrees geometric altitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Atmosphere {
    linear: f64,
    cubic: f64,
}

impl Atmosphere {
    /// Atmospheric model with no refraction.
    pub const VACUUM: Self = Self {
        linear: 0.0,
        cubic: 0.0,
    };

    /// Builds coefficients from site pressure (hPa), temperature (°C), humidity (0–1)
    /// and wavelength (µm).
    ///
    /// Supply the pressure at the observer, which already reflects the site's elevation.
    /// Zero pressure gives [`Self::VACUUM`]. The ERFA model supports both optical/IR
    /// wavelengths up to 100 µm and radio wavelengths above 100 µm. Returns none for
    /// nonfinite values, values outside the model's bounds, or impossible vapor pressure.
    #[must_use]
    pub fn new(
        pressure_hpa: f64,
        temperature_c: f64,
        relative_humidity: f64,
        wavelength_um: f64,
    ) -> Option<Self> {
        if !(0.0..=10_000.0).contains(&pressure_hpa)
            || !(-150.0..=200.0).contains(&temperature_c)
            || !(0.0..=1.0).contains(&relative_humidity)
            || !(0.1..=1_000_000.0).contains(&wavelength_um)
        {
            return None;
        }
        if pressure_hpa <= 0.0 {
            return Some(Self::VACUUM);
        }
        let vapor = vapor_pressure(pressure_hpa, temperature_c, relative_humidity)?;
        let kelvin = temperature_c + 273.15;
        let optical = wavelength_um <= 100.0;
        let refractivity = if optical {
            let wavelength_sq = wavelength_um * wavelength_um;
            ((77.534_84e-6 + (4.391_08e-7 + 3.666e-9 / wavelength_sq) / wavelength_sq)
                * pressure_hpa
                - 11.268_4e-6 * vapor)
                / kelvin
        } else {
            (77.689_0e-6 * pressure_hpa - (6.393_8e-6 - 0.375_463 / kelvin) * vapor) / kelvin
        };
        let mut beta = 4.447_4e-6 * kelvin;
        if !optical {
            beta -= 0.0074 * vapor * beta;
        }
        Some(Self {
            linear: refractivity * (1.0 - beta),
            cubic: -refractivity * (beta - refractivity / 2.0),
        })
    }

    /// Bends a geometric altitude toward the zenith using the ERFA observed model.
    ///
    /// Altitudes at and below the geometric horizon are returned unchanged. Use geometric
    /// horizon-crossing logic when an unambiguous rise or set is needed.
    #[must_use]
    pub fn observed_altitude(self, geometric: Angle) -> Angle {
        let altitude = geometric.rad();
        if !(0.0 < altitude && altitude < FRAC_PI_2) || self.linear == 0.0 {
            return geometric;
        }
        let (vertical, horizontal) = altitude.sin_cos();
        let bounded_horizontal = horizontal.max(1e-6);
        let bounded_vertical = vertical.max(0.05);
        let tan_zenith = bounded_horizontal / bounded_vertical;
        let cubic_term = self.cubic * tan_zenith * tan_zenith;
        let delta = (self.linear + cubic_term) * tan_zenith
            / (1.0 + (self.linear + 3.0 * cubic_term) / (bounded_vertical * bounded_vertical));
        let cos_delta = 1.0 - delta * delta / 2.0;
        let bend_horizontal = cos_delta - delta * bounded_vertical / bounded_horizontal;
        let observed_horizontal = horizontal * bend_horizontal;
        let observed_vertical = cos_delta * vertical + delta * bounded_horizontal;
        Angle::from_rad(observed_vertical.atan2(observed_horizontal.abs()))
    }
}

fn vapor_pressure(pressure: f64, temperature: f64, humidity: f64) -> Option<f64> {
    if humidity <= 0.0 {
        return Some(0.0);
    }
    let saturation = 10.0_f64
        .powf((0.7859 + 0.034_77 * temperature) / (1.0 + 0.004_12 * temperature))
        * (1.0 + pressure * (4.5e-6 + 6e-10 * temperature * temperature));
    let vapor = humidity * saturation / (1.0 - (1.0 - humidity) * saturation / pressure);
    (0.0..=pressure).contains(&vapor).then_some(vapor)
}

/// Convert coordinates to observed horizontal altitude and azimuth given UT1-UTC (seconds).
///
/// This adds atmospheric bending to the existing geometric epoch rotation. It takes the
/// supplied equatorial direction as given and does not model annual or diurnal aberration,
/// parallax, polar motion or light deflection. In this atmosphere azimuth is unchanged.
#[must_use]
pub fn to_observed_horizontal(
    coordinates: Equatorial,
    site: &Site,
    t: Timestamp,
    dut1_s: f64,
    atmosphere: Atmosphere,
) -> Horizontal {
    let geometric = to_horizontal_with_dut1(coordinates, site, t, dut1_s);
    Horizontal {
        alt: atmosphere.observed_altitude(geometric.alt),
        az: geometric.az,
    }
}
