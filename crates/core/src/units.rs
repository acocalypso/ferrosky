// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Angle newtype. Stored in radians; construct and read with explicit units.

use serde::{Deserialize, Serialize};
use std::ops::{Add, Mul, Neg, Sub};

/// An angle stored in radians.
#[derive(Copy, Clone, Debug, PartialEq, PartialOrd, Default, Serialize, Deserialize)]
pub struct Angle(f64);

impl Angle {
    /// Zero angle.
    pub const ZERO: Self = Self(0.0);

    /// From radians.
    #[must_use]
    pub const fn from_rad(r: f64) -> Self {
        Self(r)
    }
    /// From degrees.
    #[must_use]
    pub fn from_deg(d: f64) -> Self {
        Self(d.to_radians())
    }
    /// From hours of right ascension (15 degrees per hour).
    #[must_use]
    pub fn from_hours(h: f64) -> Self {
        Self::from_deg(h * 15.0)
    }
    /// From arcminutes.
    #[must_use]
    pub fn from_arcmin(m: f64) -> Self {
        Self::from_deg(m / 60.0)
    }
    /// From arcseconds.
    #[must_use]
    pub fn from_arcsec(s: f64) -> Self {
        Self::from_deg(s / 3600.0)
    }
    /// Radians.
    #[must_use]
    pub fn rad(self) -> f64 {
        self.0
    }
    /// Degrees.
    #[must_use]
    pub fn deg(self) -> f64 {
        self.0.to_degrees()
    }
    /// Hours (15 degrees per hour).
    #[must_use]
    pub fn hours(self) -> f64 {
        self.deg() / 15.0
    }
    /// Arcminutes.
    #[must_use]
    pub fn arcmin(self) -> f64 {
        self.deg() * 60.0
    }
    /// Arcseconds.
    #[must_use]
    pub fn arcsec(self) -> f64 {
        self.deg() * 3600.0
    }
    /// Wrap into `[0, 360)` degrees.
    #[must_use]
    pub fn wrap_0_360(self) -> Self {
        let mut d = self.deg().rem_euclid(360.0);
        if d >= 360.0 {
            d = 0.0;
        }
        Self::from_deg(d)
    }
    /// Wrap into `[-180, 180)` degrees.
    #[must_use]
    pub fn wrap_pm180(self) -> Self {
        let mut d = (self.deg() + 180.0).rem_euclid(360.0) - 180.0;
        if d >= 180.0 {
            d = -180.0;
        }
        Self::from_deg(d)
    }
}

impl Add for Angle {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self(self.0 + o.0)
    }
}
impl Sub for Angle {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self(self.0 - o.0)
    }
}
impl Neg for Angle {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}
impl Mul<f64> for Angle {
    type Output = Self;
    fn mul(self, k: f64) -> Self {
        Self(self.0 * k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn deg_round_trip(d in -1.0e6f64..1.0e6) {
            prop_assert!((Angle::from_deg(d).deg() - d).abs() <= 1e-12 * d.abs().max(1.0));
        }
        #[test]
        fn hours_round_trip(h in -1.0e5f64..1.0e5) {
            prop_assert!((Angle::from_hours(h).hours() - h).abs() <= 1e-12 * h.abs().max(1.0));
        }
        #[test]
        fn arcsec_round_trip(s in -1.0e8f64..1.0e8) {
            prop_assert!((Angle::from_arcsec(s).arcsec() - s).abs() <= 1e-12 * s.abs().max(1.0));
        }
        #[test]
        fn arcmin_round_trip(m in -1.0e7f64..1.0e7) {
            prop_assert!((Angle::from_arcmin(m).arcmin() - m).abs() <= 1e-12 * m.abs().max(1.0));
        }
        #[test]
        fn wrap_ranges(d in -1.0e5f64..1.0e5) {
            let a = Angle::from_deg(d).wrap_0_360().deg();
            prop_assert!((0.0..360.0).contains(&a));
            let b = Angle::from_deg(d).wrap_pm180().deg();
            prop_assert!((-180.0..180.0).contains(&b));
        }
    }

    #[test]
    fn known_values() {
        assert!((Angle::from_hours(6.0).deg() - 90.0).abs() < 1e-12);
        assert!((Angle::from_deg(190.0).wrap_pm180().deg() + 170.0).abs() < 1e-12);
        assert!((Angle::from_deg(-10.0).wrap_0_360().deg() - 350.0).abs() < 1e-12);
        let a = Angle::from_deg(10.0) + Angle::from_deg(5.0) - Angle::from_deg(3.0);
        assert!(((a * 2.0).deg() - 24.0).abs() < 1e-12);
        assert!(((-a).deg() + 12.0).abs() < 1e-12);
    }
}
