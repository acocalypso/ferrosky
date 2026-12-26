// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA/ViewModel/AberrationInspectorVM.cs
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors

//! The aberration inspector: crops of the corners, the sides and the centre side by side.
//!
//! It works on sensor samples, before debayering and stretch, so one crop costs no full render.
//! Different from N.I.N.A.: a frame too small for nine full crops gets smaller ones instead of an
//! error, and crops keep the phase of the Bayer pattern.

use ferrosky_core::frame::{Pixels, RawFrame};

use crate::ImageError;

/// Crops per side.
pub const COLUMNS: usize = 3;
/// Black pixels between two crops (even, for the Bayer pattern).
pub const SEPARATION: usize = 4;
/// Side of one crop in pixels, unless the frame is too small.
pub const CELL: usize = 256;

/// Nine crops of `frame` as one square frame.
///
/// # Errors
/// Fails when the frame is smaller than 6 pixels or its size does not match its samples.
pub fn mosaic(frame: &RawFrame) -> Result<RawFrame, ImageError> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let cell = CELL.min(width.min(height) / COLUMNS) & !1;
    if cell == 0 || frame.pixels.len() != width * height {
        return Err(ImageError::Dimensions);
    }
    let side = cell * COLUMNS + SEPARATION * (COLUMNS - 1);
    let mut pixels = vec![0_u16; side * side];
    // Crops lie at the edges and evenly between them.
    let origin = |size: usize, n: usize| ((size - cell) * n / (COLUMNS - 1)) & !1;
    for row in 0..COLUMNS {
        for column in 0..COLUMNS {
            let (left, top) = (origin(width, column), origin(height, row));
            let at = column * (cell + SEPARATION);
            for line in 0..cell {
                let from = (top + line) * width + left;
                let to = (row * (cell + SEPARATION) + line) * side + at;
                pixels[to..to + cell].copy_from_slice(&frame.pixels[from..from + cell]);
            }
        }
    }
    Ok(RawFrame {
        width: side as u32,
        height: side as u32,
        pixels: Pixels::from_vec(pixels),
        ..frame.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::SensorType;

    /// Each sample holds its own position.
    fn frame(width: u32, height: u32) -> RawFrame {
        RawFrame {
            width,
            height,
            bit_depth: 16,
            pixels: Pixels::from_vec(
                (0..height)
                    .flat_map(|y| (0..width).map(move |x| (y * 256 + x) as u16))
                    .collect(),
            ),
            sensor_type: SensorType::Rggb,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: std::time::Duration::ZERO,
        }
    }

    #[test]
    fn crops_come_from_the_corners_and_the_centre() {
        let source = frame(101, 31);
        let out = mosaic(&source).unwrap();
        // 31 / 3 = 10 pixels per crop.
        assert_eq!((out.width, out.height), (38, 38));
        let at = |x: usize, y: usize| out.pixels[y * 38 + x];
        let value = |x: u16, y: u16| y * 256 + x;
        assert_eq!(at(0, 0), value(0, 0));
        assert_eq!(at(9, 9), value(9, 9));
        assert_eq!(at(10, 0), 0, "separator");
        // (101 - 10) / 2 = 45, made even.
        assert_eq!(at(14, 14), value(44, 10));
        assert_eq!(at(28, 28), value(90, 20));
        assert_eq!(out.sensor_type, SensorType::Rggb);
    }

    #[test]
    fn full_crops_are_256_pixels_wide() {
        assert_eq!(mosaic(&frame(1000, 800)).unwrap().width, 776);
    }

    #[test]
    fn a_tiny_or_broken_frame_is_refused() {
        assert!(matches!(mosaic(&frame(5, 40)), Err(ImageError::Dimensions)));
        let mut broken = frame(40, 40);
        broken.width = 41;
        assert!(matches!(mosaic(&broken), Err(ImageError::Dimensions)));
    }
}
