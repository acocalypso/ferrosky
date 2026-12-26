// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stars/StarFinderOptions.cs

//! Star detection settings.

use serde::{Deserialize, Serialize};

use super::star::StarFindMode;

/// Star detection settings (PHD2 defaults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StarFinderOptions {
    /// Search region half-size, px (default 15).
    pub search_region: i32,
    /// Minimum HFD, px (default 1.5).
    pub min_hfd: f64,
    /// Maximum HFD, px (default 20).
    pub max_hfd: f64,
    /// Minimum SNR for auto-selected stars (default 6).
    pub min_snr: f64,
    /// Saturation ADU; 0 = detect from star profile.
    pub saturation_adu: u16,
    /// Maximum number of guide stars (default 9).
    pub max_stars: i32,
    /// Auto-find downsample: 0 = auto (x2 when scale ≤ 0.6″/px), else 1 or 2.
    pub auto_find_downsample: i32,
    /// Image scale ″/px, used by auto downsample (default 1).
    pub pixel_scale: f64,
    /// Star find mode used for tracking (PHD2 `GetStarFindMode`, default centroid).
    pub find_mode: StarFindMode,
    /// Extension (own code, idea from `KStars`' star selection): when choosing the `AutoFind`
    /// primary, de-prioritise candidates that look like hot pixels (lowest HFD quartile and
    /// clearly below the median HFD), are crowded, or lie close to the frame edge. PHD2's pass
    /// structure is kept; within a pass the brightest un-penalised candidate wins, falling back to
    /// PHD2's choice when every eligible candidate is penalised. Set to false for exact PHD2
    /// behaviour.
    pub auto_find_scoring: bool,
}

impl Default for StarFinderOptions {
    fn default() -> Self {
        Self {
            search_region: 15,
            min_hfd: 1.5,
            max_hfd: 20.0,
            min_snr: 6.0,
            saturation_adu: 0,
            max_stars: 9,
            auto_find_downsample: 0,
            pixel_scale: 1.0,
            find_mode: StarFindMode::Centroid,
            auto_find_scoring: true,
        }
    }
}
