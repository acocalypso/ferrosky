// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/landscape.js

//! Local horizon and equirectangular panorama mapping.
use crate::{Point, constellations::vector, j2000};
pub use ferrosky_astrometry::coords_atlas::HorizonPoint;
use ferrosky_astrometry::{
    coords_atlas::horizon_altitude_at_azimuth, ephem::equator_j2000_to_horizon,
};
use ferrosky_core::coords::Site;
use jiff::Timestamp;

/// Rotation computed once per observing epoch, including optional local obstructions.
#[derive(Clone)]
pub struct Horizon {
    rotation: [[f64; 3]; 3],
    profile: Vec<HorizonPoint>,
    offset: f64,
    mask: Option<std::sync::Arc<[u8]>>,
}

impl Horizon {
    /// Create a horizon from the active observing site. The points may come in any order.
    #[must_use]
    pub fn new(site: &Site, at: Timestamp, mut profile: Vec<HorizonPoint>) -> Option<Self> {
        profile.sort_by(|a, b| a.azimuth_deg.total_cmp(&b.azimuth_deg));
        Some(Self {
            rotation: equator_j2000_to_horizon(at, site)?,
            profile,
            offset: 0.,
            mask: None,
        })
    }

    /// Horizontal direction in degrees (north through east, altitude).
    #[must_use]
    pub fn horizontal(&self, point: Point) -> [f64; 2] {
        let v = vector(point);
        let [north, west, up] = self
            .rotation
            .map(|row| std::iter::zip(row, v).map(|(a, b)| a * b).sum::<f64>());
        [
            (-west).atan2(north).to_degrees().rem_euclid(360.),
            up.clamp(-1., 1.).asin().to_degrees(),
        ]
    }

    /// Local sky to equatorial J2000.
    #[must_use]
    pub fn direction(&self, azimuth: f64, altitude: f64) -> Point {
        let v = vector(j2000(-azimuth, altitude));
        let [x, y, z]: [f64; 3] =
            std::array::from_fn(|i| (0..3).map(|j| self.rotation[j][i] * v[j]).sum());
        j2000(
            y.atan2(x).to_degrees(),
            z.clamp(-1., 1.).asin().to_degrees(),
        )
    }

    /// Height of the opaque foreground at an azimuth.
    #[must_use]
    pub fn altitude(&self, azimuth: f64) -> f64 {
        horizon_altitude_at_azimuth(&self.profile, azimuth, 0.)
    }

    /// Optional 1024 by 512 panorama alpha mask, north at the left edge.
    pub fn set_mask(&mut self, mask: Option<std::sync::Arc<[u8]>>) {
        self.mask = mask.filter(|m| m.len() == 1024 * 512);
    }
    /// Set the true azimuth at the left edge of the panorama in degrees.
    pub fn set_offset(&mut self, degrees: f64) {
        self.offset = degrees;
    }
    /// Normalized panorama longitude shared by texture and obstruction mask.
    #[must_use]
    pub fn panorama_x(&self, az: f64) -> f64 {
        (az - self.offset).rem_euclid(360.) / 360.
    }
    /// Whether a J2000 object is at or above the local horizon.
    #[must_use]
    pub fn visible(&self, point: Point) -> bool {
        let [az, alt] = self.horizontal(point);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let covered = self.mask.as_ref().is_some_and(|mask| {
            let x = (self.panorama_x(az) * 1024.) as usize % 1024;
            let y = (((90. - alt) / 180. * 512.) as usize).min(511);
            mask[y * 1024 + x] >= 128
        });
        !covered && alt >= self.altitude(az)
    }
}
