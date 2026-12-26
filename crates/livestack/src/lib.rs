// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live stacking compute (M14, T154): triangle-asterism registration with a RANSAC similarity
//! fit, bias/dark/flat calibration, mean and kappa-sigma accumulation, binning 1 to 4 and
//! debayer.
//!
//! The crate is pure compute: it reads [`RawFrame`](ferrosky_core::frame::RawFrame)s, owns its
//! accumulators and knows nothing about files, threads or the daemon. Nothing is allocated until
//! a [`Stacker`] is created, and dropping it frees everything.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    reason = "image-geometry code: coordinates are floats and bounds are checked before indexing"
)]

pub mod accumulate;
pub mod calibrate;
pub mod preview;
pub mod register;
pub mod stacker;

pub use accumulate::{Accumulator, Combine};
pub use calibrate::{Calibration, MasterBuilder, MasterFrame};
pub use preview::{PreviewFormat, PreviewOptions, composite_rgb, plane_statistics, render_preview};
pub use register::{RegisterError, RegisterParams, Registration, Similarity, register};
pub use stacker::{
    FrameInfo, FrameOutcome, Rejection, Stacker, StackerConfig, estimate_bytes, reduce,
};

/// Largest accepted binning factor.
pub const MAX_BINNING: u8 = 4;

/// The pool type returned by [`thread_pool`].
pub type Pool = rayon::ThreadPool;

/// A thread pool for stacking, so the work never competes with the daemon's global pool.
///
/// Run stacking calls inside [`rayon::ThreadPool::install`].
///
/// # Errors
/// [`StackError::Pool`] when the operating system refuses the threads.
pub fn thread_pool(threads: usize) -> Result<Pool, StackError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads.max(1))
        .thread_name(|index| format!("livestack-{index}"))
        .build()
        .map_err(|error| StackError::Pool(error.to_string()))
}

/// Errors of the stacking pipeline that are not a per-frame rejection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StackError {
    /// Width, height, binning or the pixel count are unusable.
    #[error("invalid image dimensions or binning")]
    Dimensions,
    /// A master frame does not match the stack geometry.
    #[error("the master frame does not match the stack geometry")]
    Mismatch,
    /// Encoding a preview failed.
    #[error("encode failed: {0}")]
    Encode(String),
    /// The worker threads could not be started.
    #[error("cannot start the stacking threads: {0}")]
    Pool(String),
}

impl From<ferrosky_image::ImageError> for StackError {
    fn from(error: ferrosky_image::ImageError) -> Self {
        match error {
            ferrosky_image::ImageError::Dimensions => Self::Dimensions,
            ferrosky_image::ImageError::Encode(detail) => Self::Encode(detail),
        }
    }
}
