// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2013-2016 Andy Galasso
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/MinMove.cs (PHD2 src/guide_algorithm.cpp a6c02722)

//! Port of `Algorithms/MinMove.cs` (PHD2 smart default min-move).

/// Fallback when the focal length is unknown (PHD2 returns 0.2).
pub const UNKNOWN_SCALE_DEFAULT: f64 = 0.2;

/// `max(0.1515 + 0.1548 / pixelScale, 0.15)` px; `pixel_scale` in arcsec/px.
#[must_use]
pub fn smart_default(pixel_scale: f64) -> f64 {
    // Following based on empirical data with a range of image scales
    // (Math.Max propagates NaN, f64::max does not)
    let v = 0.1515 + 0.1548 / pixel_scale;
    if v.is_nan() { v } else { v.max(0.15) }
}

/// Smart default from guide optics. Scale = 206.265 · pixelSize · binning / focalLength (PHD2
/// `MyFrame::GetPixelScale`). Returns 0.2 when the focal length is 0 (unknown).
#[must_use]
pub fn smart_default_from_optics(focal_length_mm: f64, pixel_size_um: f64, binning: i32) -> f64 {
    // Deviation from PHD2: PHD2 truncates the focal length to int; we keep the double.
    if focal_length_mm == 0.0 {
        return UNKNOWN_SCALE_DEFAULT;
    }
    let image_scale = 206.265 * pixel_size_um * f64::from(binning) / focal_length_mm;
    smart_default(image_scale)
}
