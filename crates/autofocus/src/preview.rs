// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Small stretched JPEG previews of the frames measured during a focus sweep.

use crate::analysis::MAX_STEP_STARS;
use crate::run::{StepPreviewInfo, StepStar};
use ferrosky_core::frame::RawFrame;
use ferrosky_image::{
    BayerPattern, RenderFormat, RenderRequest, StretchParams, render, stars::Star, statistics,
};

/// Longest edge of a step preview, in pixels.
pub const MAX_EDGE_PX: u32 = 512;
/// Largest encoded preview, in bytes.
pub const MAX_JPEG_BYTES: usize = 64 * 1024;
/// JPEG qualities tried in turn until the preview fits [`MAX_JPEG_BYTES`].
const QUALITIES: [u8; 3] = [80, 65, 50];

/// An encoded step preview with its geometry and the stars in preview coordinates.
#[derive(Clone, Debug)]
pub struct RenderedPreview {
    /// JPEG bytes, at most [`MAX_JPEG_BYTES`].
    pub jpeg: Vec<u8>,
    /// Size of the preview.
    pub info: StepPreviewInfo,
    /// The brightest stars, at most 64.
    pub stars: Vec<StepStar>,
}

/// Render a stretched JPEG of at most [`MAX_EDGE_PX`] on the long edge, from the frame that is
/// already in memory. Returns `None` when the frame cannot be rendered or no quality fits the
/// size bound. Call this from a blocking worker.
#[must_use]
pub fn render_step_preview(frame: &RawFrame, stars: &[Star]) -> Option<RenderedPreview> {
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 {
        return None;
    }
    let width = if w >= h {
        w.min(MAX_EDGE_PX)
    } else {
        u32::try_from(u64::from(w) * u64::from(MAX_EDGE_PX) / u64::from(h))
            .ok()?
            .clamp(1, w)
    };
    let stats = statistics(&frame.pixels, w, h, frame.bit_depth);
    let debayer = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset);
    let (jpeg, (out_w, out_h)) = QUALITIES.iter().find_map(|&quality| {
        let request = RenderRequest {
            width: Some(width),
            stretch: Some(StretchParams::default()),
            debayer,
            format: RenderFormat::Jpeg { quality },
        };
        let bytes = render(frame, &stats, &request).ok()?;
        let size = jpeg_size(&bytes)?;
        (bytes.len() <= MAX_JPEG_BYTES).then(|| (bytes.to_vec(), size))
    })?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the scale is a small positive ratio and f32 precision is ample"
    )]
    let scale = (f64::from(out_w) / f64::from(w)) as f32;
    let stars = stars
        .iter()
        .take(MAX_STEP_STARS)
        .map(|star| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "preview coordinates stay below 512 and f32 precision is ample"
            )]
            StepStar {
                x: ((star.x + 0.5) * f64::from(scale)) as f32,
                y: ((star.y + 0.5) * f64::from(scale)) as f32,
                hfr_px: star.hfr_px as f32,
                used: true,
            }
        })
        .collect();
    Some(RenderedPreview {
        jpeg,
        info: StepPreviewInfo {
            width: u16::try_from(out_w).ok()?,
            height: u16::try_from(out_h).ok()?,
            scale,
        },
        stars,
    })
}

/// Width and height from the first start-of-frame marker of a JPEG.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xFF {
            return None;
        }
        let marker = bytes[at + 1];
        let length = usize::from(bytes[at + 2]) << 8 | usize::from(bytes[at + 3]);
        if (0xC0..=0xC3).contains(&marker) {
            let height = u32::from(bytes[at + 5]) << 8 | u32::from(bytes[at + 6]);
            let width = u32::from(bytes[at + 7]) << 8 | u32::from(bytes[at + 8]);
            return Some((width, height));
        }
        at += 2 + length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::{Pixels, SensorType};
    use std::time::Duration;

    fn frame(width: u32, height: u32) -> RawFrame {
        let mut seed = 11u64;
        let pixels = (0..width * height)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                u16::try_from(2000 + (seed >> 40) % 300).unwrap_or(2000)
            })
            .collect();
        RawFrame {
            width,
            height,
            bit_depth: 16,
            pixels: Pixels::from_vec(pixels),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        }
    }

    #[test]
    fn long_edge_is_bounded_and_stars_are_scaled() {
        let star = Star {
            x: 999.5,
            y: 499.5,
            hfr_px: 4.0,
            fwhm_px: 5.0,
            eccentricity: 0.1,
            flux: 1.0,
        };
        let wide = render_step_preview(&frame(2000, 1000), &[star]).unwrap();
        assert_eq!((wide.info.width, wide.info.height), (512, 256));
        assert!(wide.jpeg.len() <= MAX_JPEG_BYTES);
        assert_eq!(&wide.jpeg[..2], [0xFF, 0xD8]);
        assert!((wide.stars[0].x - 256.0).abs() < 0.01, "{:?}", wide.stars);
        let tall = render_step_preview(&frame(300, 900), &[]).unwrap();
        assert_eq!(tall.info.width, 170);
        assert!((510..=512).contains(&tall.info.height), "{:?}", tall.info);
        let small = render_step_preview(&frame(200, 100), &[]).unwrap();
        assert_eq!((small.info.width, small.info.height), (200, 100));
    }
}
