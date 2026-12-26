// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/GuidePoint.cs

//! A 2D point that can be invalid (PHD2 `PHD_Point`).

use std::fmt;
use std::ops::{Add, Sub};

use serde::{Deserialize, Serialize};

/// A 2D point that can be invalid, mirroring PHD2's `PHD_Point` semantics.
///
/// `Default` is `(0, 0, invalid)`, like C# `default(GuidePoint)`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct GuidePoint {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// False for an unset point.
    pub is_valid: bool,
}

impl GuidePoint {
    /// The invalid point `(0, 0, invalid)`.
    pub const INVALID: Self = Self {
        x: 0.0,
        y: 0.0,
        is_valid: false,
    };

    /// A valid point.
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self {
            x,
            y,
            is_valid: true,
        }
    }

    /// A point with explicit validity.
    #[must_use]
    pub const fn with_validity(x: f64, y: f64, is_valid: bool) -> Self {
        Self { x, y, is_valid }
    }

    /// `self.x - p.x`.
    #[must_use]
    pub fn dx(self, p: Self) -> f64 {
        self.x - p.x
    }

    /// `self.y - p.y`.
    #[must_use]
    pub fn dy(self, p: Self) -> f64 {
        self.y - p.y
    }

    /// Distance to `p`.
    #[must_use]
    pub fn distance_to(self, p: Self) -> f64 {
        (self.dx(p) * self.dx(p) + self.dy(p) * self.dy(p)).sqrt()
    }

    /// Distance from the origin.
    #[must_use]
    pub fn distance(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    /// Angle of the vector from `p` to this point, radians.
    #[must_use]
    pub fn angle_to(self, p: Self) -> f64 {
        self.dy(p).atan2(self.dx(p))
    }

    /// Angle of the vector from the origin, radians.
    #[must_use]
    pub fn angle(self) -> f64 {
        self.y.atan2(self.x)
    }
}

impl Add for GuidePoint {
    type Output = Self;

    fn add(self, b: Self) -> Self {
        Self::with_validity(self.x + b.x, self.y + b.y, self.is_valid && b.is_valid)
    }
}

impl Sub for GuidePoint {
    type Output = Self;

    fn sub(self, b: Self) -> Self {
        Self::with_validity(self.x - b.x, self.y - b.y, self.is_valid && b.is_valid)
    }
}

impl fmt::Display for GuidePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_valid {
            write!(f, "({:.3}, {:.3})", self.x, self.y)
        } else {
            f.write_str("(invalid)")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_and_validity() {
        let a = GuidePoint::new(3.0, 4.0);
        assert!((a.distance() - 5.0).abs() < 1e-15);
        assert!((a.distance_to(GuidePoint::new(0.0, 0.0)) - 5.0).abs() < 1e-15);
        assert!(!(a + GuidePoint::INVALID).is_valid);
        assert_eq!(a - a, GuidePoint::new(0.0, 0.0));
        assert_eq!(GuidePoint::default(), GuidePoint::INVALID);
        assert_eq!(a.to_string(), "(3.000, 4.000)");
        assert_eq!(GuidePoint::INVALID.to_string(), "(invalid)");
    }
}
