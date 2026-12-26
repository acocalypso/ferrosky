// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/reference-lines.js

//! Reference circles on the mean J2000 sky.
use crate::{Point, j2000};

/// Full ecliptic or galactic coordinates, in degrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plane {
    /// Mean obliquity at the J2000 epoch.
    Ecliptic,
    /// IAU galactic grid.
    Galactic,
}

impl Plane {
    /// Convert a reference line sample to the equatorial frame.
    #[must_use]
    pub fn point(self, longitude: f64, latitude: f64) -> Point {
        let (sin_lon, cos_lon) = longitude.to_radians().sin_cos();
        let (sin_lat, cos_lat) = latitude.to_radians().sin_cos();
        let vector = [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat];
        let [x, y, z] = match self {
            Self::Ecliptic => {
                let (sin, cos) = 23.439_291_111_f64.to_radians().sin_cos();
                [
                    vector[0],
                    vector[1] * cos - vector[2] * sin,
                    vector[1] * sin + vector[2] * cos,
                ]
            }
            Self::Galactic => [
                [-0.054_875_560_4, 0.494_109_427_9, -0.867_666_149],
                [-0.873_437_090_2, -0.444_829_63, -0.198_076_373_4],
                [-0.483_835_015_5, 0.746_982_244_5, 0.455_983_776_2],
            ]
            .map(|row| std::iter::zip(row, vector).map(|(a, b)| a * b).sum::<f64>()),
        };
        j2000(
            y.atan2(x).to_degrees(),
            z.clamp(-1., 1.).asin().to_degrees(),
        )
    }
}
