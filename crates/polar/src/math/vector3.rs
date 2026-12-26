// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Vector3.cs

//! Vectors in the local north-west-up convention used by TPPA.

use std::ops::{Add, Mul, Sub};

use ferrosky_core::{coords::Horizontal, units::Angle};

/// Cartesian vector in the local north-west-up frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector3 {
    /// North component.
    pub x: f64,
    /// West component.
    pub y: f64,
    /// Up component.
    pub z: f64,
}

impl Vector3 {
    /// Construct a vector from its components.
    #[must_use]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Construct a unit vector from a north-through-east azimuth and altitude.
    #[must_use]
    pub fn from_horizontal(horizontal: Horizontal) -> Self {
        let (sin_az, cos_az) = horizontal.az.rad().sin_cos();
        let (sin_alt, cos_alt) = horizontal.alt.rad().sin_cos();
        Self::new(cos_alt * cos_az, -cos_alt * sin_az, sin_alt)
    }

    /// Recover the direction of a vector, with azimuth wrapped into `[0, 360)` degrees.
    #[must_use]
    pub fn to_horizontal(self) -> Horizontal {
        let az = Angle::from_rad((-self.y).atan2(self.x)).wrap_0_360();
        let alt = Angle::from_rad(self.z.atan2(self.x.hypot(self.y)));
        Horizontal { alt, az }
    }

    /// Euclidean length.
    #[must_use]
    pub fn length(self) -> f64 {
        self.x.hypot(self.y).hypot(self.z)
    }

    /// Normalize a nonzero vector. A zero vector stays zero.
    #[must_use]
    pub fn unit(self) -> Self {
        let len = self.length();
        if len == 0.0 {
            return Self::default();
        }
        Self::new(self.x / len, self.y / len, self.z / len)
    }

    /// Scalar product.
    #[must_use]
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    /// Cross product in the local right-handed frame.
    #[must_use]
    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    /// Rotate about the given unit axis using Rodrigues' rotation formula.
    #[must_use]
    pub fn rotate(self, axis: Self, angle: Angle) -> Self {
        let (sin, cos) = angle.rad().sin_cos();
        self * cos + axis.cross(self) * sin + axis * (axis.dot(self) * (1.0 - cos))
    }

    /// Unit normal of the plane through the three vectors, if it has a finite normal.
    #[must_use]
    pub fn plane_normal(a: Self, b: Self, c: Self) -> Option<Self> {
        let ab = b - a;
        let bc = c - b;
        let normal = ab.cross(bc);
        let length = normal.length();
        if !length.is_finite() || length <= f64::EPSILON * ab.length() * bc.length() {
            return None;
        }
        Some(normal.unit())
    }
}

impl Add for Vector3 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl Sub for Vector3 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl Mul<f64> for Vector3 {
    type Output = Self;

    fn mul(self, rhs: f64) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}
