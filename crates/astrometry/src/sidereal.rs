// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (C) 2013-2023, NumFOCUS Foundation (ERFA, derived from IAU SOFA)
// Ported-From: erfa@v2.0.1 src/era00.c
// Ported-From: erfa@v2.0.1 src/gmst00.c
// Ported-From: erfa@v2.0.1 src/ee00b.c

//! Earth rotation angle, sidereal time and horizontal coordinates.

use crate::iau2006;
use crate::iers::{Dut1, Dut1Source, IersCache};
use crate::precession::{DAS2R, Mat, bias_precession_nutation, dpsi_and_obliquity, omega};
use crate::time::{tt_centuries, ut1_days_since_j2000};
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

const TAU: f64 = std::f64::consts::TAU;

/// Earth rotation angle (radians, `[0, 2pi)`) from UT1 days since J2000.0 (ERFA `era00`).
fn era(ut1_days: f64) -> f64 {
    let f = ut1_days % 1.0;
    let theta = TAU * (f + 0.779_057_273_264_0 + 0.002_737_811_911_354_48 * ut1_days);
    theta.rem_euclid(TAU)
}

/// Greenwich mean sidereal time, IAU 2000 (ERFA `gmst00`), radians.
fn gmst00(ut1_days: f64, t: f64) -> f64 {
    let poly = 0.014_506
        + (4_612.156_534
            + (1.391_581_7 + (-0.000_000_44 + (-0.000_029_956 + (-0.000_000_036_8) * t) * t) * t)
                * t)
            * t;
    (era(ut1_days) + poly * DAS2R).rem_euclid(TAU)
}

/// Equation of the equinoxes: IAU 2000B nutation plus the two leading complementary terms (radians).
fn equation_of_equinoxes(t: f64) -> f64 {
    let (dpsi, epsa) = dpsi_and_obliquity(t);
    let om = omega(t);
    let eect = (0.002_640_96 * om.sin() + 0.000_063_52 * (2.0 * om).sin()) * DAS2R;
    dpsi * epsa.cos() + eect
}

/// Earth orientation at a fixed instant, reusable for many coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Astrometry {
    of_date: Mat,
    greenwich_apparent: Angle,
}

impl Astrometry {
    /// Calculate IAU 2006/2000A orientation with the specified UT1-UTC offset in seconds.
    #[must_use]
    pub fn new(time: Timestamp, dut1_seconds: f64) -> Self {
        let centuries = tt_centuries(time);
        let of_date = iau2006::matrix(centuries);
        let rotation = era(ut1_days_since_j2000(time, dut1_seconds));
        let gst = rotation - iau2006::equation_of_origins(centuries, &of_date);
        Self {
            of_date,
            greenwich_apparent: Angle::from_rad(gst.rem_euclid(TAU)),
        }
    }

    /// Use the local IERS cache, an optional TT−UT1 estimate, or UTC in order of preference.
    #[must_use]
    pub fn from_iers(
        time: Timestamp,
        cache: Option<&IersCache>,
        delta_t_seconds: Option<f64>,
    ) -> (Self, Dut1) {
        let correction = cache
            .and_then(|cache| cache.dut1(time))
            .or_else(|| delta_t_seconds.and_then(|value| Dut1::from_delta_t(time, value)))
            .unwrap_or(Dut1 {
                seconds: 0.0,
                source: Dut1Source::UtcApproximation,
            });
        (Self::new(time, correction.seconds), correction)
    }

    /// Calculate the shorter IAU 2000B approximation with UT1-UTC in seconds.
    #[must_use]
    pub fn fast(time: Timestamp, dut1_seconds: f64) -> Self {
        let centuries = tt_centuries(time);
        let gst = gmst00(ut1_days_since_j2000(time, dut1_seconds), centuries)
            + equation_of_equinoxes(centuries);
        Self {
            of_date: bias_precession_nutation(centuries),
            greenwich_apparent: Angle::from_rad(gst.rem_euclid(TAU)),
        }
    }

    /// Greenwich apparent sidereal time.
    #[must_use]
    pub fn greenwich_apparent_sidereal_time(&self) -> Angle {
        self.greenwich_apparent
    }

    /// Local apparent sidereal time at an east-positive longitude.
    #[must_use]
    pub fn local_sidereal_time(&self, longitude: Angle) -> Angle {
        (self.greenwich_apparent + longitude).wrap_0_360()
    }

    /// Convert between equatorial epochs using this instant for `JNow`.
    #[must_use]
    pub fn transform(&self, c: Equatorial, to: Epoch) -> Equatorial {
        crate::transform::transform_with_matrix(c, to, &self.of_date)
    }

    /// Convert coordinates to geometric altitude and azimuth at the given site.
    #[must_use]
    pub fn to_horizontal(&self, c: Equatorial, site: &Site) -> Horizontal {
        let now = self.transform(c, Epoch::JNow);
        let lst = self.local_sidereal_time(site.longitude);
        from_hour_angle(
            crate::meridian::hour_angle(now.ra, lst),
            now.dec,
            site.latitude,
        )
    }

    /// Equatorial coordinates of date for geometric altitude and azimuth at the given site.
    #[must_use]
    pub fn from_horizontal(&self, h: Horizontal, site: &Site) -> Equatorial {
        let (sin_alt, cos_alt) = h.alt.rad().sin_cos();
        let (sin_az, cos_az) = h.az.rad().sin_cos();
        let (sin_lat, cos_lat) = site.latitude.rad().sin_cos();
        let dec = sin_alt * sin_lat + cos_alt * cos_lat * cos_az;
        let hour_angle = (-sin_az * cos_alt).atan2(sin_alt * cos_lat - cos_alt * sin_lat * cos_az);
        Equatorial {
            ra: (self.local_sidereal_time(site.longitude) - Angle::from_rad(hour_angle))
                .wrap_0_360(),
            dec: Angle::from_rad(dec.clamp(-1.0, 1.0).asin()),
            epoch: Epoch::JNow,
        }
    }
}

/// Greenwich apparent sidereal time with an explicit UT1-UTC (seconds).
#[must_use]
pub fn greenwich_apparent_sidereal_time_with_dut1(t: Timestamp, dut1_s: f64) -> Angle {
    Astrometry::new(t, dut1_s).greenwich_apparent_sidereal_time()
}

/// Local apparent sidereal time with UT1-UTC given explicitly (seconds); result in `[0, 360)` degrees.
#[must_use]
pub fn local_sidereal_time_with_dut1(t: Timestamp, longitude: Angle, dut1_s: f64) -> Angle {
    (greenwich_apparent_sidereal_time_with_dut1(t, dut1_s) + longitude).wrap_0_360()
}

/// Local apparent sidereal time (GAST with UT1 approximated by UTC, plus east longitude), `[0, 360)` degrees.
#[must_use]
pub fn local_sidereal_time(t: Timestamp, longitude: Angle) -> Angle {
    local_sidereal_time_with_dut1(t, longitude, 0.0)
}

/// Convert coordinates of any epoch to horizontal ones for `site` at `t` (no refraction).
#[must_use]
pub fn to_horizontal(c: Equatorial, site: &Site, t: Timestamp) -> Horizontal {
    to_horizontal_with_dut1(c, site, t, 0.0)
}

/// Convert coordinates to geometric horizontal coordinates with explicit UT1-UTC, in seconds.
///
/// The caller supplies the Earth orientation correction for the observing time. This applies
/// the existing epoch and site rotation only, without atmospheric bending.
#[must_use]
pub fn to_horizontal_with_dut1(
    c: Equatorial,
    site: &Site,
    t: Timestamp,
    dut1_s: f64,
) -> Horizontal {
    Astrometry::new(t, dut1_s).to_horizontal(c, site)
}

fn from_hour_angle(ha: Angle, declination: Angle, latitude: Angle) -> Horizontal {
    let (sd, cd) = declination.rad().sin_cos();
    let (sp, cp) = latitude.rad().sin_cos();
    let (sh, ch) = ha.rad().sin_cos();
    let alt = (sp * sd + cp * cd * ch).clamp(-1.0, 1.0).asin();
    let az = (-cd * sh).atan2(cp * sd - sp * cd * ch);
    Horizontal {
        alt: Angle::from_rad(alt),
        az: Angle::from_rad(az).wrap_0_360(),
    }
}
