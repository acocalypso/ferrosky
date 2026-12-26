// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Imaging/FramePreprocessor.cs

//! Per-frame image pipeline in PHD2 order: defect-map correction (replaces dark subtraction when a
//! map is set) or dark subtraction → optional software binning → optional noise reduction.
//!
//! PHD2 subtracts darks inside the camera capture, bins in `GuideCamera::Capture` and applies noise
//! reduction in the worker thread; this module reproduces that order. Darks are expected at
//! software binning 1 (as PHD2 captures them) so one library serves every software binning level.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::dark_library::DarkLibrary;
use super::defect_map::DefectMap;
use super::image_math;
use crate::core::guide_frame::GuideFrame;

/// Noise reduction applied after dark/defect correction (PHD2 `NOISE_REDUCTION_METHOD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NoiseReduction {
    /// None.
    #[default]
    None,
    /// Sliding 2x2 mean (PHD2 `QuickLRecon`).
    Mean2x2,
    /// 3x3 median (PHD2 `Median3`).
    Median3x3,
}

/// Result summary of `FramePreprocessor::process`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PreprocessInfo {
    /// The defect map was applied.
    pub defect_map_applied: bool,
    /// A dark was subtracted.
    pub dark_subtracted: bool,
    /// Exposure of the subtracted dark, ms.
    pub dark_exposure_ms: Option<f64>,
    /// Software binning factor used.
    pub software_binning: i32,
    /// Noise reduction used.
    pub noise_reduction: NoiseReduction,
}

/// Per-frame image pipeline (see the module documentation). Works on subframes (only the valid
/// region is processed). Reuses an internal scratch buffer, so an instance must not be used
/// concurrently.
#[derive(Debug, Clone)]
pub struct FramePreprocessor {
    scratch: Vec<u16>,
    /// Dark library used when no defect map is loaded (`None` = no dark subtraction).
    pub darks: Option<Arc<DarkLibrary>>,
    /// Defect map; when set it replaces dark subtraction (PHD2 `SubtractDark`).
    pub defect_map: Option<Arc<DefectMap>>,
    /// Noise reduction (default none).
    pub noise_reduction: NoiseReduction,
    /// Software binning factor 1..4 applied after dark/defect correction (default 1).
    pub software_binning: i32,
}

impl Default for FramePreprocessor {
    fn default() -> Self {
        Self::new()
    }
}

impl FramePreprocessor {
    /// A preprocessor that does nothing (no darks, no defect map, no binning, no noise reduction).
    #[must_use]
    pub fn new() -> Self {
        Self {
            scratch: Vec::new(),
            darks: None,
            defect_map: None,
            noise_reduction: NoiseReduction::None,
            software_binning: 1,
        }
    }

    /// Processes `frame`. Returns the same frame (modified in place) unless software binning is
    /// active, in which case a new, binned frame is returned.
    #[must_use]
    pub fn process(&mut self, mut frame: GuideFrame) -> GuideFrame {
        self.process_in_place(&mut frame);
        frame
    }

    /// Like [`process`](Self::process), also returning the [`PreprocessInfo`].
    #[must_use]
    pub fn process_with_info(&mut self, mut frame: GuideFrame) -> (GuideFrame, PreprocessInfo) {
        let info = self.process_in_place(&mut frame);
        (frame, info)
    }

    /// Processes `frame` in place; with software binning the frame is replaced by the binned one.
    pub fn process_in_place(&mut self, frame: &mut GuideFrame) -> PreprocessInfo {
        let mut defects = false;
        let mut dark = false;
        let mut dark_exp = None;

        if let Some(map) = &self.defect_map {
            map.apply(frame);
            defects = true;
        } else if let Some(lib) = &self.darks
            && let Some(d) = lib.select_dark(frame.exposure_ms, frame.binning)
            && DarkLibrary::subtract_dark(frame, &d, lib.pedestal_mode())
        {
            dark = true;
            dark_exp = Some(d.exposure_ms());
        }

        if self.software_binning > 1 {
            *frame = image_math::software_bin(frame, self.software_binning);
        }

        match self.noise_reduction {
            NoiseReduction::Mean2x2 => {
                self.ensure_scratch(frame.pixels.len());
                image_math::quick_l_recon(frame, Some(&mut self.scratch));
            }
            NoiseReduction::Median3x3 => {
                self.ensure_scratch(frame.pixels.len());
                image_math::median3(frame, Some(&mut self.scratch));
            }
            NoiseReduction::None => {}
        }

        PreprocessInfo {
            defect_map_applied: defects,
            dark_subtracted: dark,
            dark_exposure_ms: dark_exp,
            software_binning: self.software_binning,
            noise_reduction: self.noise_reduction,
        }
    }

    fn ensure_scratch(&mut self, length: usize) {
        if self.scratch.len() < length {
            self.scratch.resize(length, 0);
        }
    }
}
