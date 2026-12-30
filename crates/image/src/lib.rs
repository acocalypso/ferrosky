// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Frame statistics, stretch, debayer, downsample and encode.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    clippy::unreadable_literal
)]
#![cfg_attr(test, allow(clippy::many_single_char_names))]

pub mod aberration;
pub mod debayer;
pub mod downsample;
pub mod encode;
pub mod hocus_focus;
pub mod render;
pub mod stars;
pub mod stats;
pub mod stretch;
pub mod tilt;

pub use debayer::BayerPattern;
pub use render::{RenderFormat, RenderRequest, render, thumbnail_jpeg};
pub use stats::{Histogram, Statistics, histogram_bins, statistics};
pub use stretch::{StretchLut, StretchParams, stretch_lut};

/// Errors produced while rendering a frame.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// Width/height are zero, too small, too large, or do not match the pixel buffer.
    #[error("invalid image dimensions")]
    Dimensions,
    /// The PNG/JPEG encoder failed.
    #[error("encode failed: {0}")]
    Encode(String),
}
