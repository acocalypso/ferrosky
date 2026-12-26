// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/Optics.cs

//! Guide optics and the image scale.

use serde::{Deserialize, Serialize};

/// Guide optics description used to derive the image scale.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GuideOptics {
    /// Focal length, mm.
    pub focal_length_mm: f64,
    /// Unbinned pixel size, µm.
    pub pixel_size_um: f64,
    /// Binning (C# default 1).
    pub binning: i32,
}

impl GuideOptics {
    /// Optics at binning 1.
    #[must_use]
    pub const fn new(focal_length_mm: f64, pixel_size_um: f64) -> Self {
        Self {
            focal_length_mm,
            pixel_size_um,
            binning: 1,
        }
    }

    /// Image scale in arcsec per (binned) pixel. 1.0 when the optics are unknown.
    #[must_use]
    pub fn pixel_scale(&self) -> f64 {
        if self.focal_length_mm > 0.0 && self.pixel_size_um > 0.0 {
            206.265 * self.pixel_size_um * f64::from(self.binning) / self.focal_length_mm
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_scale() {
        let o = GuideOptics {
            focal_length_mm: 200.0,
            pixel_size_um: 3.75,
            binning: 2,
        };
        assert!((o.pixel_scale() - 206.265 * 3.75 * 2.0 / 200.0).abs() < 1e-15);
        assert!((GuideOptics::new(0.0, 3.75).pixel_scale() - 1.0).abs() < f64::EPSILON);
    }
}
