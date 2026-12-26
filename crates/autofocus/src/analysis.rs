// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Focus metrics calculated directly from shared sensor samples.

use crate::run::{Metric, StarDetection};
use ferrosky_core::frame::{RawFrame, SensorType};
use ferrosky_image::stars::{Star, StarAnalysis};
use ferrosky_image::{hocus_focus, stars};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use crate::trend::HfrTrend;

/// A frame cannot supply the requested quality measurement.
#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    /// Frame dimensions and pixel count do not describe a usable image.
    #[error("invalid sensor image")]
    Frame,
    /// No isolated, unsaturated stars reached the detection threshold.
    #[error("no usable stars were detected")]
    NoStars,
    /// The frame contains no usable gradient.
    #[error("image contrast is too low to measure focus")]
    NoContrast,
    /// Star photometry could not process the frame.
    #[error("star detection failed: {0}")]
    Detector(String),
}

/// Aggregate photometry in original sensor pixel units.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StarMetrics {
    /// Number of isolated, unsaturated stars used for the aggregates.
    pub star_count: u32,
    /// Median half-flux radius in pixels.
    pub median_hfr_px: Option<f64>,
    /// Median geometric full width at half maximum in pixels.
    pub median_fwhm_px: Option<f64>,
    /// Median eccentricity.
    pub median_eccentricity: Option<f64>,
}

/// Measure the selected focus metric. Call this from a blocking worker.
///
/// # Errors
/// The frame is invalid or does not yield a usable measurement.
pub fn measure(
    frame: &RawFrame,
    metric: Metric,
    detection: StarDetection,
) -> Result<f64, AnalysisError> {
    match metric {
        Metric::Hfr => detect(frame, detection)?
            .median_hfr_px()
            .ok_or(AnalysisError::NoStars),
        Metric::Contrast => contrast(frame),
    }
}

/// Most stars kept per step for the Focus view.
pub const MAX_STEP_STARS: usize = 64;

/// One focus measurement with the details the Focus view shows next to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    /// The metric used for the fit.
    pub value: f64,
    /// Stars used for the median. HFR metric only.
    pub star_count: Option<u32>,
    /// Median half-flux radius in sensor pixels. HFR metric only.
    pub hfr_px: Option<f64>,
    /// Median full width at half maximum in sensor pixels. HFR metric only.
    pub fwhm_px: Option<f64>,
    /// The brightest stars, at most [`MAX_STEP_STARS`], in sensor pixels.
    pub stars: Vec<Star>,
}

/// Measure like [`measure`] and keep the star statistics, so detection runs only once.
/// Call this from a blocking worker.
///
/// # Errors
/// The frame is invalid or does not yield a usable measurement.
pub fn measure_detailed(
    frame: &RawFrame,
    metric: Metric,
    detection: StarDetection,
) -> Result<Measurement, AnalysisError> {
    match metric {
        Metric::Hfr => {
            let analysis = detect(frame, detection)?;
            let value = analysis.median_hfr_px().ok_or(AnalysisError::NoStars)?;
            let fwhm_px = analysis.median_fwhm_px();
            let mut kept = analysis.stars;
            let star_count = u32::try_from(kept.len()).unwrap_or(u32::MAX);
            kept.truncate(MAX_STEP_STARS);
            Ok(Measurement {
                value,
                star_count: Some(star_count),
                hfr_px: Some(value),
                fwhm_px,
                stars: kept,
            })
        }
        Metric::Contrast => Ok(Measurement {
            value: contrast(frame)?,
            star_count: None,
            hfr_px: None,
            fwhm_px: None,
            stars: Vec::new(),
        }),
    }
}

/// Calculate star statistics with the detection for picture statistics. Call from a blocking worker.
///
/// # Errors
/// The frame's dimensions, layout or pixel values cannot be analyzed.
pub fn star_metrics(frame: &RawFrame) -> Result<StarMetrics, AnalysisError> {
    let analysis = detect(frame, StarDetection::Ferrosky)?;
    Ok(StarMetrics {
        star_count: u32::try_from(analysis.stars.len()).unwrap_or(u32::MAX),
        median_hfr_px: analysis.median_hfr_px(),
        median_fwhm_px: analysis.median_fwhm_px(),
        median_eccentricity: analysis.median_eccentricity(),
    })
}

fn detect(frame: &RawFrame, detection: StarDetection) -> Result<StarAnalysis, AnalysisError> {
    match detection {
        StarDetection::Ferrosky => stars::detect_frame(frame),
        StarDetection::HocusFocus => hocus_focus::detect_frame(frame),
    }
    .map_err(|error| AnalysisError::Detector(error.to_string()))
}

fn contrast(frame: &RawFrame) -> Result<f64, AnalysisError> {
    let width = usize::try_from(frame.width).map_err(|_| AnalysisError::Frame)?;
    let height = usize::try_from(frame.height).map_err(|_| AnalysisError::Frame)?;
    if width.checked_mul(height) != Some(frame.pixels.len()) || !(1..=16).contains(&frame.bit_depth)
    {
        return Err(AnalysisError::Frame);
    }
    let step = if matches!(
        frame.sensor_type,
        SensorType::Monochrome | SensorType::Color
    ) {
        1
    } else {
        2
    };
    if width < 3 * step || height < 3 * step {
        return Err(AnalysisError::Frame);
    }
    let mut energy = 0.0;
    let mut samples = 0u32;
    for y in (step..=height - 2 * step).step_by(step) {
        for x in (step..=width - 2 * step).step_by(step) {
            let dx = luminance(&frame.pixels, width, x + step, y, step)
                - luminance(&frame.pixels, width, x - step, y, step);
            let dy = luminance(&frame.pixels, width, x, y + step, step)
                - luminance(&frame.pixels, width, x, y - step, step);
            energy += dx.mul_add(dx, dy * dy);
            samples = samples.checked_add(1).ok_or(AnalysisError::Frame)?;
        }
    }
    let scale = f64::from((1u32 << frame.bit_depth) - 1);
    let score = energy / (f64::from(samples) * scale * scale);
    if score > 0.0 {
        Ok(score)
    } else {
        Err(AnalysisError::NoContrast)
    }
}

fn luminance(samples: &[u16], width: usize, x: usize, y: usize, step: usize) -> f64 {
    let index = y * width + x;
    if step == 1 {
        f64::from(samples[index])
    } else {
        let sum = u32::from(samples[index])
            + u32::from(samples[index + 1])
            + u32::from(samples[index + width])
            + u32::from(samples[index + width + 1]);
        f64::from(sum) * 0.25
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::Pixels;
    use std::time::Duration;

    fn frame(pixels: Vec<u16>, sensor_type: SensorType) -> RawFrame {
        RawFrame {
            width: 8,
            height: 8,
            bit_depth: 16,
            pixels: Pixels::from_vec(pixels),
            sensor_type,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        }
    }

    #[test]
    fn contrast_orders_edges_and_rejects_flat_frames() {
        let edge = |right: u16| {
            frame(
                (0..64)
                    .map(|i| if i % 8 < 4 { 100 } else { right })
                    .collect(),
                SensorType::Monochrome,
            )
        };
        let weaker = measure(&edge(300), Metric::Contrast, StarDetection::default()).unwrap();
        let sharper = measure(&edge(1000), Metric::Contrast, StarDetection::default()).unwrap();
        assert!(sharper > weaker);
        assert!(matches!(
            measure(&edge(100), Metric::Contrast, StarDetection::default()),
            Err(AnalysisError::NoContrast)
        ));
    }
}
