// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Astrometry/Coordinates.cs

use ferrosky_core::{coords::Equatorial, units::Angle};

/// Plate-solved stereographic projection used by the TPPA correction overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageProjection {
    /// Image center's celestial coordinates in the same epoch as the target.
    pub center: Equatorial,
    /// Image center in pixels.
    pub center_px: [f64; 2],
    /// Image scale in arcseconds per pixel.
    pub arcsec_per_px: f64,
    /// Clockwise camera rotation as reported by the solver.
    pub rotation: Angle,
}

impl ImageProjection {
    /// Project a coordinate to pixel X/Y, or return none for an invalid or antipodal direction.
    #[must_use]
    pub fn project(self, target: Equatorial) -> Option<[f64; 2]> {
        if target.epoch != self.center.epoch || self.arcsec_per_px <= 0.0 {
            return None;
        }
        let (target_sin, target_cos) = target.dec.rad().sin_cos();
        let (center_sin, center_cos) = self.center.dec.rad().sin_cos();
        let (ra_sin, ra_cos) = (target.ra - self.center.ra).rad().sin_cos();
        let denominator = 1.0 + target_sin * center_sin + target_cos * center_cos * ra_cos;
        if denominator <= 0.0 {
            return None;
        }
        let scale = 2.0 / denominator;
        let ra = scale * ra_sin * target_cos;
        let dec = scale * (target_sin * center_cos - target_cos * center_sin * ra_cos);
        let (rotation_sin, rotation_cos) = self.rotation.rad().sin_cos();
        let x = Angle::from_rad(ra * rotation_cos + dec * rotation_sin).arcsec();
        let y = Angle::from_rad(dec * rotation_cos - ra * rotation_sin).arcsec();
        let point = [
            self.center_px[0] - x / self.arcsec_per_px,
            self.center_px[1] - y / self.arcsec_per_px,
        ];
        (self.arcsec_per_px.is_finite() && point.into_iter().all(f64::is_finite)).then_some(point)
    }
}
