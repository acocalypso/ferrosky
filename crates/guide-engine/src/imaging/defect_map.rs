// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Imaging/DefectMap.cs (PHD2 src/image_math.cpp a6c02722)

//! Bad-pixel (defect) map and its builder (PHD2 `DefectMapBuilder`, `RemoveDefects`).

use std::fmt::Write as _;

use super::image_math::{self, ImageStats};
use crate::core::guide_frame::GuideFrame;
use crate::core::int_rect::IntRect;

/// A sensor pixel coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PixelCoord {
    /// Column.
    pub x: i32,
    /// Row.
    pub y: i32,
}

impl PixelCoord {
    /// A pixel coordinate.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A defect map text line could not be parsed (C# `FormatException`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid defect map line '{0}'")]
pub struct DefectMapParseError(pub String);

/// Bad-pixel (defect) map: a list of pixel coordinates that are replaced by the median of their
/// neighbours (PHD2 `RemoveDefects`). When loaded it replaces dark subtraction.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DefectMap {
    defects: Vec<PixelCoord>,
}

impl DefectMap {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A map of the given points.
    #[must_use]
    pub fn from_points(points: impl IntoIterator<Item = PixelCoord>) -> Self {
        Self {
            defects: points.into_iter().collect(),
        }
    }

    /// The defects in order.
    #[must_use]
    pub fn defects(&self) -> &[PixelCoord] {
        &self.defects
    }

    /// Number of defects.
    #[must_use]
    pub fn count(&self) -> usize {
        self.defects.len()
    }

    /// Adds a defect.
    pub fn add(&mut self, p: PixelCoord) {
        self.defects.push(p);
    }

    /// True when the pixel is listed.
    #[must_use]
    pub fn contains(&self, p: PixelCoord) -> bool {
        self.defects.contains(&p)
    }

    /// Replaces each defect inside the valid region of `light` by the median of its bordering
    /// pixels. Defects are corrected in list order, so later defects see already-corrected
    /// neighbours, exactly as in PHD2.
    #[allow(
        clippy::cast_sign_loss,
        reason = "coordinates are range-checked before indexing"
    )]
    pub fn apply(&self, light: &mut GuideFrame) {
        let w = light.width;
        let h = light.height;
        let sub = light.subframe;
        let use_sub = !sub.is_empty();
        for d in &self.defects {
            let inside = if use_sub {
                sub.contains(d.x, d.y)
            } else {
                d.x >= 0 && d.x < w && d.y >= 0 && d.y < h
            };
            if inside {
                let v = image_math::median_bordering_pixels_raw(&light.pixels, w, h, d.x, d.y);
                light.pixels[(d.y * w + d.x) as usize] = v;
            }
        }
    }

    /// Serialises to text, one `x y` pair per line (PHD2 defect map file body format).
    #[must_use]
    pub fn serialize(&self) -> String {
        let mut sb = String::new();
        for d in &self.defects {
            let _ = writeln!(sb, "{} {}", d.x, d.y);
        }
        sb
    }

    /// Parses the output of [`serialize`](Self::serialize). Lines starting with `#` are ignored.
    pub fn parse(text: &str) -> Result<Self, DefectMapParseError> {
        let mut map = Self::new();
        for raw in text.split('\n') {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            let err = || DefectMapParseError(line.to_string());
            if parts.len() != 2 {
                return Err(err());
            }
            let x: i32 = parts[0].parse().map_err(|_| err())?;
            let y: i32 = parts[1].parse().map_err(|_| err())?;
            map.add(PixelCoord::new(x, y));
        }
        Ok(map)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BadPixel {
    x: i32,
    y: i32,
    v: i32,
}

/// The builder was used before `init` (C# `InvalidOperationException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("DefectMapBuilder not initialized")]
pub struct NotInitialized;

/// Builds a [`DefectMap`] from a master dark (PHD2 `DefectMapBuilder`): the master dark is median
/// filtered (PHD2 window constant 15 = half-width, i.e. a 31x31 window) and pixels deviating from
/// the filtered value by more than an aggressiveness-dependent multiple of the dark's standard
/// deviation are hot (positive) or cold (negative) defects.
#[derive(Debug, Clone)]
pub struct DefectMapBuilder {
    cold_px: Vec<BadPixel>,
    hot_px: Vec<BadPixel>,
    aggr_cold: i32,
    aggr_hot: i32,
    /// Statistics of the master dark.
    pub stats: ImageStats,
    /// The median-filtered master dark.
    pub filtered_dark: Option<GuideFrame>,
    /// True after `init`.
    pub is_initialized: bool,
}

impl Default for DefectMapBuilder {
    fn default() -> Self {
        Self {
            cold_px: Vec::new(),
            hot_px: Vec::new(),
            aggr_cold: Self::DEFAULT_AGGRESSIVENESS,
            aggr_hot: Self::DEFAULT_AGGRESSIVENESS,
            stats: ImageStats::default(),
            filtered_dark: None,
            is_initialized: false,
        }
    }
}

impl DefectMapBuilder {
    /// PHD2 `BuildFilteredDark` WINDOW constant (passed as half-width to `MedianFilter`).
    pub const FILTER_HALF_WIDTH: i32 = 15;

    /// PHD2 default aggressiveness (`Refine_DefMap.cpp` `DefDMSigmaX`).
    pub const DEFAULT_AGGRESSIVENESS: i32 = 75;

    /// A new, uninitialised builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads potential defects from `master_dark`. `filtered_dark` may be supplied (e.g. cached);
    /// otherwise it is computed with [`image_math::median_filter`].
    #[allow(
        clippy::cast_sign_loss,
        reason = "pixel coordinates of a validated frame are non-negative"
    )]
    pub fn init(&mut self, master_dark: &GuideFrame, filtered_dark: Option<GuideFrame>) {
        let filtered = filtered_dark
            .unwrap_or_else(|| image_math::median_filter(master_dark, Self::FILTER_HALF_WIDTH));
        self.stats = image_math::get_image_stats(
            master_dark,
            IntRect::new(0, 0, master_dark.width, master_dark.height),
        );
        let thresh = (aggr_to_sigma(100) * self.stats.stdev) as i32;
        self.cold_px.clear();
        self.hot_px.clear();
        let w = master_dark.width;
        for y in 0..master_dark.height {
            for x in 0..w {
                let filt = i32::from(filtered.pixels[(y * w + x) as usize]);
                let val = i32::from(master_dark.pixels[(y * w + x) as usize]);
                let v = val - filt;
                if v > thresh {
                    self.hot_px.push(BadPixel { x, y, v });
                } else if -v > thresh {
                    self.cold_px.push(BadPixel { x, y, v: -v });
                }
            }
        }
        // Deviation from PHD2: PHD2 stores candidates in a std::set ordered by deviation only, which
        // silently drops every pixel whose deviation equals that of an already stored pixel. We keep
        // all of them (stable-sorted by deviation, scan order within equal deviations).
        self.cold_px.sort_by_key(|p| p.v);
        self.hot_px.sort_by_key(|p| p.v);
        self.filtered_dark = Some(filtered);
        self.is_initialized = true;
    }

    /// Aggressiveness 0..100 for cold and hot pixels (higher finds more defects).
    pub fn set_aggressiveness(&mut self, cold: i32, hot: i32) {
        self.aggr_cold = cold.clamp(0, 100);
        self.aggr_hot = hot.clamp(0, 100);
    }

    /// Number of cold pixels at the current aggressiveness.
    #[must_use]
    pub fn cold_pixel_count(&self) -> usize {
        self.cold_px.len() - lower_bound(&self.cold_px, self.cold_threshold())
    }

    /// Number of hot pixels at the current aggressiveness.
    #[must_use]
    pub fn hot_pixel_count(&self) -> usize {
        self.hot_px.len() - lower_bound(&self.hot_px, self.hot_threshold())
    }

    fn cold_threshold(&self) -> i32 {
        (aggr_to_sigma(self.aggr_cold) * self.stats.stdev) as i32
    }

    fn hot_threshold(&self) -> i32 {
        (aggr_to_sigma(self.aggr_hot) * self.stats.stdev) as i32
    }

    /// Aggressiveness 0..100 maps to a sigma factor from 8.0 to 0.125 (C# `AggrToSigma`).
    #[must_use]
    pub fn aggr_to_sigma(val: i32) -> f64 {
        aggr_to_sigma(val)
    }

    /// Builds the map: cold defects first, then hot, each in ascending deviation (PHD2 order).
    pub fn build(&self) -> Result<DefectMap, NotInitialized> {
        if !self.is_initialized {
            return Err(NotInitialized);
        }
        let mut map = DefectMap::new();
        for p in &self.cold_px[lower_bound(&self.cold_px, self.cold_threshold())..] {
            map.add(PixelCoord::new(p.x, p.y));
        }
        for p in &self.hot_px[lower_bound(&self.hot_px, self.hot_threshold())..] {
            map.add(PixelCoord::new(p.x, p.y));
        }
        Ok(map)
    }

    /// Convenience: build a defect map from a master dark with the given aggressiveness.
    #[must_use]
    pub fn from_master_dark(
        master_dark: &GuideFrame,
        cold_aggressiveness: i32,
        hot_aggressiveness: i32,
    ) -> DefectMap {
        let mut b = Self::new();
        b.init(master_dark, None);
        b.set_aggressiveness(cold_aggressiveness, hot_aggressiveness);
        b.build().unwrap_or_default()
    }
}

fn aggr_to_sigma(val: i32) -> f64 {
    2.0f64.powf(3.0 - (6.0 / 100.0) * f64::from(val))
}

/// First index with `v >= thresh` (`std::set::lower_bound`).
fn lower_bound(list: &[BadPixel], thresh: i32) -> usize {
    list.partition_point(|p| p.v < thresh)
}
