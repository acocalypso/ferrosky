// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Frame preprocessing: darks, defect maps, binning, noise reduction (port of
//! `NINA.GuideEngine/Imaging`).

pub mod dark_library;
pub mod defect_map;
pub mod fits_writer;
pub mod frame_preprocessor;
pub mod image_math;

pub use frame_preprocessor::{FramePreprocessor, NoiseReduction, PreprocessInfo};
