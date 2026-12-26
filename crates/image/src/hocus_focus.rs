// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/StarDetector.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/HocusFocusStarDetection.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/StarDetectionOptions.cs
// Copyright (c) 2021-2026 George Hilios

//! Star detection of the Hocus Focus plugin, for autofocus.
//!
//! It looks for structures of any size instead of peaks, so it also measures the large faint discs
//! and rings of stars far from focus. The steps are: remove hot pixels, find the structures that
//! stand out, then check and measure each one. The settings are the "simple mode" of the plugin,
//! with these changes, which found more stars in the synthetic focus runs
//! of `crates/autofocus/tests/star_detection.rs`:
//!
//! - The noise is measured per block of 128 pixels. One value for the whole picture is far too
//!   high as soon as the sky has a gradient.
//! - Rings and flat discs count as stars without a setting.
//! - The limits for size, noise and brightness are lower.
//! - The hot pixel filter spares sharp stars, see `filter`.
//!
//! The size of a star is its mean radius weighted with the flux, not the radius that holds half of
//! the flux. For a star in focus it is up to a fifth larger.

mod filter;
mod measure;
mod structure;

use crate::ImageError;
use crate::stars::{BIN_THRESHOLD, MAX_PIXELS, MAX_STARS, StarAnalysis, saturation};
use ferrosky_core::frame::{RawFrame, SensorType};
use filter::Layout;
use measure::{Measured, Picture, Scratch};
use rayon::prelude::*;
use structure::Grid;

/// Radius of the smoothing before and after the removal of large structures.
const SMOOTHING: usize = 4;
/// Wavelet layers of the structures that are kept: up to 64 pixels.
const LAYERS: usize = 6;
/// A structure stands this many times the noise above the background.
const STRUCTURE_CLIP: f32 = 3.0;
/// Smallest star in pixels. What is smaller is a leftover hot pixel or a cosmic ray.
const MIN_HFR: f64 = 0.6;
/// The same after 2x2 binning.
const MIN_HFR_BINNED: f64 = 0.36;
/// Differences to the neighbours above this share of the full scale are hot pixels.
const HOT: f64 = 0.001;
/// Pixels from this share of the full scale on are saturated.
const SATURATED: f64 = 0.99;

/// Detects stars like [`crate::stars::detect_frame`]. Saturated stars are left out as long as at
/// least three others remain. Call it from a blocking worker.
///
/// # Errors
/// The frame's dimensions, bit depth or pixel count cannot be analyzed.
pub fn detect_frame(frame: &RawFrame) -> Result<StarAnalysis, ImageError> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let pixels: &[u16] = &frame.pixels;
    if width == 0
        || height == 0
        || width.checked_mul(height) != Some(pixels.len())
        || pixels.len() > MAX_PIXELS
        || !(1..=16).contains(&frame.bit_depth)
    {
        return Err(ImageError::Dimensions);
    }
    if width < 16 || height < 16 {
        return Ok(StarAnalysis::default());
    }
    let full = f64::from(saturation(pixels, frame.bit_depth)) + 1.0;
    let offset = usize::from(frame.bayer_offset.0) + usize::from(frame.bayer_offset.1);
    let layout = match frame.sensor_type {
        SensorType::Monochrome | SensorType::Color => Layout::Mono,
        SensorType::Rggb | SensorType::Bggr => Layout::Mosaic {
            green: Some((1 + offset) % 2),
        },
        SensorType::Grbg | SensorType::Gbrg => Layout::Mosaic {
            green: Some(offset % 2),
        },
        _ => Layout::Mosaic { green: None },
    };
    let bin = layout != Layout::Mono || pixels.len() > BIN_THRESHOLD;
    let clean = filter::prepare(pixels, width, layout, (full * HOT) as u16, bin);
    let width = if bin { width / 2 } else { width };
    let rows = structure::structure_map(
        &clean,
        width,
        [SMOOTHING; 2],
        LAYERS,
        STRUCTURE_CLIP,
        // Only matters for a picture without noise.
        (full * 1e-6) as f32,
    );
    let rows = structure::close(&rows, width);
    let noise = Grid::new(&clean, width, true);
    let picture = Picture {
        pixels: &clean,
        width,
        height: clean.len() / width,
        noise: 0.0,
        saturation: SATURATED * full,
        min_hfr: if bin { MIN_HFR_BINNED } else { MIN_HFR },
    };
    let found: Vec<Measured> = structure::candidates(&rows)
        .par_iter()
        .map_init(Scratch::default, |scratch, candidate| {
            let x = candidate.left + candidate.width / 2;
            let y = candidate.top + candidate.height / 2;
            let picture = Picture {
                // Whole numbers hide a noise below half a unit.
                noise: f64::from(noise.at(x, y)).max(0.5),
                ..picture
            };
            measure::measure(&picture, candidate, scratch)
        })
        .flatten()
        .collect();
    let unsaturated = found.iter().filter(|found| !found.saturated).count();
    let mut stars: Vec<_> = found
        .into_iter()
        .filter(|found| !found.saturated || unsaturated < 3)
        .map(|found| found.star)
        .collect();
    if bin {
        for star in &mut stars {
            star.x = star.x * 2.0 + 0.5;
            star.y = star.y * 2.0 + 0.5;
            star.hfr_px *= 2.0;
            star.fwhm_px *= 2.0;
            star.flux *= 4.0;
        }
    }
    stars.sort_unstable_by(|a, b| b.flux.total_cmp(&a.flux));
    stars.truncate(MAX_STARS);
    Ok(StarAnalysis { stars })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::Pixels;
    use std::time::Duration;

    const WIDTH: usize = 400;
    const HEIGHT: usize = 300;

    /// Sky with noise, plus the light that `light` gives for each pixel.
    fn picture(sensor: SensorType, noise: f64, light: impl Fn(f64, f64) -> f64) -> RawFrame {
        let mut state = 5_u32;
        let mut uniform = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state >> 8) / f64::from(1 << 24)
        };
        let pixels = (0..WIDTH * HEIGHT)
            .map(|index| {
                // Twelve uniform numbers have a standard deviation of one.
                let normal: f64 = (0..12).map(|_| uniform()).sum::<f64>() - 6.0;
                let (x, y) = ((index % WIDTH) as f64, (index / WIDTH) as f64);
                (1000.0 + noise * normal + light(x, y)).round() as u16
            })
            .collect();
        RawFrame {
            pixels: Pixels::from_vec(pixels),
            width: WIDTH as u32,
            height: HEIGHT as u32,
            bit_depth: 16,
            sensor_type: sensor,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::from_secs(1),
        }
    }

    #[test]
    fn noise_alone_has_no_stars() {
        for sensor in [SensorType::Monochrome, SensorType::Rggb] {
            for noise in [0.0, 0.3, 1.0, 30.0] {
                let found = detect_frame(&picture(sensor, noise, |_, _| 0.0)).unwrap();
                assert!(found.stars.is_empty(), "{noise}: {:?}", found.stars);
            }
        }
    }

    #[test]
    fn a_star_is_measured_where_it_is() {
        let light = |x: f64, y: f64| {
            let squares = (x - 140.3).powi(2) + (y - 99.8).powi(2);
            3000.0 * (-squares / (2.0 * 3.0 * 3.0)).exp()
        };
        for sensor in [SensorType::Monochrome, SensorType::Rggb] {
            let found = detect_frame(&picture(sensor, 10.0, light)).unwrap();
            let [star] = found.stars[..] else {
                panic!("{sensor:?}: {:?}", found.stars);
            };
            assert!((star.x - 140.3).abs() < 0.2, "{sensor:?}: {star:?}");
            assert!((star.y - 99.8).abs() < 0.2, "{sensor:?}: {star:?}");
            // Mean radius and full width of a Gaussian.
            assert!(
                (star.hfr_px / (1.2533 * 3.0) - 1.0).abs() < 0.1,
                "{sensor:?}: {star:?}"
            );
            assert!(
                (star.fwhm_px / (2.3548 * 3.0) - 1.0).abs() < 0.15,
                "{sensor:?}: {star:?}"
            );
            assert!(
                (star.flux / 169_646.0 - 1.0).abs() < 0.05,
                "{sensor:?}: {star:?}"
            );
            assert!(star.eccentricity < 0.3, "{sensor:?}: {star:?}");
        }
    }

    #[test]
    fn a_ring_is_one_star() {
        let ring = |x: f64, y: f64| {
            let distance = (x - 200.0).hypot(y - 150.0);
            120.0 / (1.0 + (2.0 * (distance - 20.0)).exp()) / (1.0 + (2.0 * (8.0 - distance)).exp())
        };
        let found = detect_frame(&picture(SensorType::Monochrome, 30.0, ring)).unwrap();
        let [star] = found.stars[..] else {
            panic!("{:?}", found.stars);
        };
        // Mean radius of a ring from 8 to 20 pixels.
        let expected = 2.0 / 3.0 * (20.0_f64.powi(3) - 512.0) / (400.0 - 64.0);
        assert!((star.hfr_px / expected - 1.0).abs() < 0.05, "{star:?}");
        assert!((star.x - 200.0).hypot(star.y - 150.0) < 0.5, "{star:?}");
        // The detector for the picture statistics sees nothing or fragments here.
        let fragments = crate::stars::detect_frame(&picture(SensorType::Monochrome, 30.0, ring));
        assert!(
            fragments
                .unwrap()
                .median_hfr_px()
                .is_none_or(|size| size < 8.0)
        );
    }

    #[test]
    fn hot_pixels_are_no_stars() {
        let hot = |x: f64, y: f64| {
            if (x as u32 % 50, y as u32 % 50) == (25, 25) {
                9000.0
            } else {
                0.0
            }
        };
        for sensor in [SensorType::Monochrome, SensorType::Rggb, SensorType::Gbrg] {
            let found = detect_frame(&picture(sensor, 10.0, hot)).unwrap();
            assert!(found.stars.is_empty(), "{sensor:?}: {:?}", found.stars);
        }
    }

    #[test]
    fn broken_and_tiny_frames_are_no_problem() {
        let mut frame = picture(SensorType::Monochrome, 1.0, |_, _| 0.0);
        frame.width += 1;
        assert!(matches!(detect_frame(&frame), Err(ImageError::Dimensions)));
        frame.pixels = Pixels::from_vec(vec![5; 17 * 16]);
        (frame.width, frame.height) = (17, 16);
        for sensor in [SensorType::Monochrome, SensorType::Rggb] {
            frame.sensor_type = sensor;
            assert_eq!(detect_frame(&frame).unwrap(), StarAnalysis::default());
        }
    }
}
