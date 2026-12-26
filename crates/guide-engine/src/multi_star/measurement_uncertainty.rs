// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/MultiStar/MeasurementUncertainty.cs

//! Per-frame uncertainty of the measured guide-star position: how far the centroid is expected to
//! be off the star image's true position because of the noise in the frame, sigma per axis in px.
//! The seeing's image motion is not part of it (the star image really moved).
//!
//! One star: `sigma = HFD / SNR * (CENTROID_TERM + THRESHOLD_TERM / SNR)`. The first term is the
//! centroid precision of a Gaussian PSF; the second comes from PHD2's centroid, which only uses
//! pixels above background + 3 sigma. SNR is PHD2's estimate (`StarFinder`).
//!
//! Several stars: the refined offset is the weighted mean of the primary's offset (weight 1) and
//! the used secondaries' displacements (weight: SNR ratio), so `sigma = sqrt(sum w^2 sigma^2) /
//! sum w`. A primary estimated from secondaries is the median of their estimates:
//! `sqrt(pi/2) * sqrt(sum sigma^2) / n` from three stars on, the mean's `sqrt(sum sigma^2) / n`
//! below.
//!
//! A star without an SNR or HFD (not measured, or a peak-mode star without a size) makes the
//! frame's sigma unknown (`None`): that says nothing about the frame, it does not make it worse.

use super::types::{MultiStarFrameResult, TrackedStarStatus, TrackerOutcome};
use crate::stars::star::StarFindMode;

/// Gaussian-PSF centroid term: 1 / (2 sqrt(2 ln 2)).
pub const CENTROID_TERM: f64 = 0.42;

/// Threshold term of PHD2's centroid, fitted to the true centroid error of synthetic and simulated
/// stars.
pub const THRESHOLD_TERM: f64 = 10.0;

/// Upper bound of sigma (a star barely above the noise).
pub const MAX_SIGMA_PX: f64 = 5.0;

/// A frame's sigma up to this many times the usual sigma (the median of the recent frames) is the
/// usual frame-to-frame scatter, not a noisier frame (for example a multi-star frame that guides
/// on the primary alone). Used by the Predictive algorithm and the Coach's trial judge.
pub const USUAL_SIGMA_SPREAD: f64 = 1.5;

/// A peak-mode position is the brightest pixel: at least the quantisation error of a uniform
/// +-0.5 px.
fn peak_floor_px() -> f64 {
    1.0 / 12.0f64.sqrt()
}

fn median_factor() -> f64 {
    (std::f64::consts::PI / 2.0).sqrt()
}

/// Namespace of the measurement uncertainty functions (C# `internal static class`).
#[derive(Debug, Clone, Copy)]
pub struct MeasurementUncertainty;

impl MeasurementUncertainty {
    /// Gaussian-PSF centroid term.
    pub const CENTROID_TERM: f64 = CENTROID_TERM;
    /// Threshold term of PHD2's centroid.
    pub const THRESHOLD_TERM: f64 = THRESHOLD_TERM;
    /// Upper bound of sigma.
    pub const MAX_SIGMA_PX: f64 = MAX_SIGMA_PX;
    /// Usual frame-to-frame sigma spread.
    pub const USUAL_SIGMA_SPREAD: f64 = USUAL_SIGMA_SPREAD;

    /// Centroid sigma (px, per axis) of one star with the given HFD (px) and SNR; `None` without
    /// either (<= 0 or not finite).
    #[must_use]
    pub fn star_sigma_px(hfd: f64, snr: f64, mode: StarFindMode) -> Option<f64> {
        if !hfd.is_finite() || !snr.is_finite() || hfd <= 0.0 || snr <= 0.0 {
            return None;
        }
        let sigma = MAX_SIGMA_PX.min(hfd / snr * (CENTROID_TERM + THRESHOLD_TERM / snr));
        Some(if mode == StarFindMode::Peak {
            sigma.max(peak_floor_px())
        } else {
            sigma
        })
    }

    /// Sigma (px, per axis) of the offset a tracked frame guides on: the primary alone, the
    /// refined multi-star offset, or the estimate from secondaries. `None` when the frame has no
    /// star position or a star it used has no SNR or HFD.
    #[must_use]
    pub fn frame_sigma_px(result: &MultiStarFrameResult, mode: StarFindMode) -> Option<f64> {
        match result.outcome {
            TrackerOutcome::Found if result.refined => {
                let mut weights = 0.0;
                let mut variance = 0.0;
                for s in &result.stars {
                    if matches!(
                        s.status,
                        TrackedStarStatus::Primary | TrackedStarStatus::Used
                    ) && s.weight > 0.0
                        && s.weight.is_finite()
                    {
                        let sigma = Self::star_sigma_px(s.star.hfd, s.star.snr, mode)?;
                        weights += s.weight;
                        variance += s.weight * s.weight * sigma * sigma;
                    }
                }
                if weights > 0.0 {
                    Some(MAX_SIGMA_PX.min(variance.sqrt() / weights))
                } else {
                    Self::star_sigma_px(result.primary.hfd, result.primary.snr, mode)
                }
            }
            TrackerOutcome::Found => {
                Self::star_sigma_px(result.primary.hfd, result.primary.snr, mode)
            }
            TrackerOutcome::Estimated => {
                let mut n = 0;
                let mut variance = 0.0;
                for s in &result.stars {
                    if s.status == TrackedStarStatus::FallbackUsed {
                        let sigma = Self::star_sigma_px(s.star.hfd, s.star.snr, mode)?;
                        variance += sigma * sigma;
                        n += 1;
                    }
                }
                // the median of one or two estimates is their mean
                if n > 0 {
                    let factor = if n >= 3 { median_factor() } else { 1.0 };
                    Some(MAX_SIGMA_PX.min(factor * variance.sqrt() / f64::from(n)))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}
