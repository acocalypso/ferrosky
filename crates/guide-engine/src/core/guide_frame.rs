// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/GuideFrame.cs

//! A 16-bit guide camera frame (PHD2 `usImage`).

use std::ops::{Index, IndexMut};

use super::clock::Time;
use super::int_rect::IntRect;

/// Invalid frame dimensions or pixel buffer (the C# constructor's argument exceptions).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GuideFrameError {
    /// Width or height is not positive.
    #[error("frame size {width}x{height} is not positive")]
    InvalidSize {
        /// Requested width.
        width: i32,
        /// Requested height.
        height: i32,
    },
    /// The pixel buffer does not hold `width * height` pixels.
    #[error("pixel buffer size mismatch: {len} pixels for {width}x{height}")]
    BufferSizeMismatch {
        /// Buffer length.
        len: usize,
        /// Frame width.
        width: i32,
        /// Frame height.
        height: i32,
    },
}

/// A 16-bit guide camera frame, mirroring PHD2's `usImage`.
///
/// Pixel data is always sized to the full sensor (`width` x `height`); when `subframe` is not
/// empty only that region contains valid data.
#[derive(Debug, Clone, PartialEq)]
pub struct GuideFrame {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Row-major pixel data, length `width * height`.
    pub pixels: Vec<u16>,
    /// Region containing valid data; empty means the full frame is valid.
    pub subframe: IntRect,
    /// Offset added by dark subtraction; saturation checks subtract it.
    pub pedestal: u16,
    /// Bits per pixel delivered by the camera (8..16).
    pub bits_per_pixel: i32,
    /// Hardware binning the frame was taken at.
    pub binning: i32,
    /// Exposure, milliseconds.
    pub exposure_ms: f64,
    /// Start of the exposure. C# `default(DateTimeOffset)` maps to [`Time::UNIX_EPOCH`].
    pub start_time: Time,
    /// Frame counter.
    pub frame_number: i64,
}

impl GuideFrame {
    /// A zero-filled frame.
    ///
    /// # Panics
    /// When `width` or `height` is not positive (C# `ArgumentOutOfRangeException`); use
    /// [`GuideFrame::from_pixels`] for a fallible constructor.
    #[must_use]
    pub fn new(width: i32, height: i32) -> Self {
        assert!(
            width > 0 && height > 0,
            "frame size {width}x{height} is not positive"
        );
        let len = Self::len_for(width, height);
        Self::build(width, height, vec![0; len])
    }

    /// A frame over an existing pixel buffer of length `width * height`.
    pub fn from_pixels(width: i32, height: i32, pixels: Vec<u16>) -> Result<Self, GuideFrameError> {
        if width <= 0 || height <= 0 {
            return Err(GuideFrameError::InvalidSize { width, height });
        }
        if pixels.len() != Self::len_for(width, height) {
            return Err(GuideFrameError::BufferSizeMismatch {
                len: pixels.len(),
                width,
                height,
            });
        }
        Ok(Self::build(width, height, pixels))
    }

    fn build(width: i32, height: i32, pixels: Vec<u16>) -> Self {
        Self {
            width,
            height,
            pixels,
            subframe: IntRect::EMPTY,
            pedestal: 0,
            bits_per_pixel: 16,
            binning: 1,
            exposure_ms: 0.0,
            start_time: Time::UNIX_EPOCH,
            frame_number: 0,
        }
    }

    #[allow(clippy::cast_sign_loss, reason = "sizes are checked positive")]
    fn len_for(width: i32, height: i32) -> usize {
        width as usize * height as usize
    }

    /// The valid region: the subframe, or the full frame when the subframe is empty.
    #[must_use]
    pub fn valid_rect(&self) -> IntRect {
        if self.subframe.is_empty() {
            IntRect::new(0, 0, self.width, self.height)
        } else {
            self.subframe
        }
    }

    /// Pixel at `(x, y)`.
    ///
    /// # Panics
    /// When the coordinates lie outside the frame.
    #[must_use]
    pub fn get(&self, x: i32, y: i32) -> u16 {
        self[(x, y)]
    }

    /// Sets the pixel at `(x, y)`.
    ///
    /// # Panics
    /// When the coordinates lie outside the frame.
    pub fn set(&mut self, x: i32, y: i32, value: u16) {
        self[(x, y)] = value;
    }

    #[allow(
        clippy::cast_sign_loss,
        reason = "negative indices panic like the C# indexer"
    )]
    fn offset(&self, x: i32, y: i32) -> usize {
        let i = i64::from(y) * i64::from(self.width) + i64::from(x);
        assert!(
            x >= 0 && x < self.width && i >= 0,
            "pixel ({x}, {y}) outside {}x{}",
            self.width,
            self.height
        );
        i as usize
    }
}

impl Index<(i32, i32)> for GuideFrame {
    type Output = u16;

    fn index(&self, (x, y): (i32, i32)) -> &u16 {
        &self.pixels[self.offset(x, y)]
    }
}

impl IndexMut<(i32, i32)> for GuideFrame {
    fn index_mut(&mut self, (x, y): (i32, i32)) -> &mut u16 {
        let i = self.offset(x, y);
        &mut self.pixels[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construction_and_indexing() {
        let mut f = GuideFrame::new(4, 3);
        f[(3, 2)] = 7;
        assert_eq!(f.pixels[11], 7);
        assert_eq!(f.get(3, 2), 7);
        assert_eq!(f.valid_rect(), IntRect::new(0, 0, 4, 3));
        f.subframe = IntRect::new(1, 1, 2, 1);
        assert_eq!(f.valid_rect(), IntRect::new(1, 1, 2, 1));
        assert!(GuideFrame::from_pixels(2, 2, vec![0; 3]).is_err());
        assert!(GuideFrame::from_pixels(0, 2, vec![]).is_err());
        let c = f.clone();
        assert_eq!(c, f);
    }
}
