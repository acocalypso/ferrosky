// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CameraCheck.cs

//! Camera check (settings finder): per exposure × gain evaluation, feasibility and the
//! recommendation (C# `CameraCheckAnalyzer`), and the frame capture of the check
//! (C# `CameraSweep`).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::drift_analyzer;
use super::models::CoachCameraResult;
use super::settings_map::round_digits;
use crate::core::clock::{Cancelled, Clock};
use crate::core::guide_frame::GuideFrame;
use crate::core::hardware::{CameraSource, CaptureRequest, GuideCameraError};
use crate::core::int_rect::IntRect;
use crate::imaging::frame_preprocessor::FramePreprocessor;
use crate::stars::star::{GuideStar, Star, StarFindResult};
use crate::stars::star_finder_options::StarFinderOptions;

/// Primary star measurement in one camera-check frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CameraFrameMeasurement {
    /// Seconds since the first frame.
    pub t: f64,
    /// The star was found.
    pub found: bool,
    /// X, px.
    pub x: f64,
    /// Y, px.
    pub y: f64,
    /// SNR.
    pub snr: f64,
    /// HFD, px.
    pub hfd: f64,
    /// The star saturated.
    pub saturated: bool,
}

impl CameraFrameMeasurement {
    /// C# positional constructor.
    #[must_use]
    pub const fn new(
        t: f64,
        found: bool,
        x: f64,
        y: f64,
        snr: f64,
        hfd: f64,
        saturated: bool,
    ) -> Self {
        Self {
            t,
            found,
            x,
            y,
            snr,
            hfd,
            saturated,
        }
    }
}

/// One exposure × gain combination to measure.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CameraCombination {
    /// Exposure, s.
    pub exposure_seconds: f64,
    /// Gain; `None` = camera default.
    pub gain: Option<i32>,
}

impl CameraCombination {
    /// C# positional constructor.
    #[must_use]
    pub const fn new(exposure_seconds: f64, gain: Option<i32>) -> Self {
        Self {
            exposure_seconds,
            gain,
        }
    }
}

/// Minimum SNR of a feasible combination.
pub const MIN_SNR: f64 = 15.0;

/// Candidates within this factor of the lowest jitter compete on star count, then exposure.
pub const JITTER_TOLERANCE: f64 = 1.10;

/// Reason: the star saturated.
pub const REASON_SATURATED: &str = "saturated";
/// Reason: SNR below [`MIN_SNR`].
pub const REASON_LOW_SNR: &str = "lowSnr";
/// Reason: no star.
pub const REASON_NO_STAR: &str = "noStar";

/// One-sided confidence a camera change needs, before the correction for picking the best of
/// several.
pub const CHANGE_CONFIDENCE: f64 = 0.95;

/// Evaluates the frames of one combination. `stars`: usable stars found by `AutoFind` on the
/// first frame (0 = none).
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "C# LINQ Average over counts")]
pub fn evaluate(
    c: CameraCombination,
    frames: &[CameraFrameMeasurement],
    stars: i32,
    pixel_scale: f64,
) -> CoachCameraResult {
    let found: Vec<CameraFrameMeasurement> = frames.iter().copied().filter(|f| f.found).collect();
    let saturated = found.iter().any(|f| f.saturated);
    let snr = if found.is_empty() {
        None
    } else {
        Some(average(found.iter().map(|f| f.snr)))
    };
    let hfd = if found.is_empty() {
        None
    } else {
        Some(average(found.iter().map(|f| f.hfd)))
    };
    let jitter = if found.len() >= 3 {
        Some(detrended_jitter(&found))
    } else {
        None
    };
    let reason = if stars == 0 || found.len() < 3 {
        Some(REASON_NO_STAR)
    } else if saturated {
        Some(REASON_SATURATED)
    } else if snr.is_some_and(|s| s < MIN_SNR) {
        Some(REASON_LOW_SNR)
    } else {
        None
    };
    let scale = if pixel_scale > 0.0 { pixel_scale } else { 1.0 };
    CoachCameraResult {
        exposure_seconds: c.exposure_seconds,
        gain: c.gain.unwrap_or(-1),
        frames: i32::try_from(frames.len()).unwrap_or(i32::MAX),
        snr: round(snr, 1),
        hfd: round(hfd, 2),
        stars,
        saturated,
        jitter_px: round(jitter, 3),
        jitter_arcsec: round(jitter.map(|j| j * scale), 3),
        feasible: reason.is_none(),
        reason: reason.map(str::to_owned),
    }
}

/// Recommended combination: lowest jitter among the feasible ones; within 10 % of it prefer more
/// stars, then the shorter exposure (then the lower gain, then the earlier combination). `None`
/// when none is feasible.
#[must_use]
pub fn select_recommended(results: &[CoachCameraResult]) -> Option<&CoachCameraResult> {
    let feasible: Vec<&CoachCameraResult> = results
        .iter()
        .filter(|r| r.feasible && r.jitter_arcsec.is_some())
        .collect();
    if feasible.is_empty() {
        return None;
    }

    let best = feasible
        .iter()
        .filter_map(|r| r.jitter_arcsec)
        .fold(f64::INFINITY, f64::min);
    let mut candidates: Vec<(usize, &CoachCameraResult)> = feasible
        .iter()
        .enumerate()
        .filter(|(_, r)| r.jitter_arcsec.unwrap_or(f64::NAN) <= best * JITTER_TOLERANCE + 1e-9)
        .map(|(i, r)| (i, *r))
        .collect();
    candidates.sort_by(|(ia, a), (ib, b)| {
        b.stars
            .cmp(&a.stars)
            .then_with(|| {
                a.exposure_seconds
                    .partial_cmp(&b.exposure_seconds)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| a.gain.cmp(&b.gain))
            .then_with(|| ia.cmp(ib))
    });
    candidates.first().map(|(_, r)| *r)
}

/// The recommendation replaces the current settings only when that is justified: the current
/// combination was not measured or is not feasible, it has fewer than 3 usable stars and the
/// recommendation at least 3, or the recommendation's jitter is significantly lower
/// ([`is_significantly_steadier`]). Otherwise the current combination stays. Returns the
/// combination to use, `None` when none is feasible. `current` is compared by reference (C#
/// `ReferenceEquals`).
#[must_use]
pub fn recommend<'a>(
    results: &'a [CoachCameraResult],
    current: Option<&'a CoachCameraResult>,
) -> Option<&'a CoachCameraResult> {
    let candidate = select_recommended(results);
    let (Some(candidate), Some(current)) = (candidate, current) else {
        return candidate;
    };
    if std::ptr::eq(candidate, current) || !current.feasible || current.jitter_px.is_none() {
        return Some(candidate);
    }

    if current.stars < 3 && candidate.stars >= 3 {
        return Some(candidate);
    }

    let count = results
        .iter()
        .filter(|r| r.feasible && r.jitter_px.is_some())
        .count();
    let alternatives = 1.max(i32::try_from(count).unwrap_or(i32::MAX) - 1);
    if is_significantly_steadier(candidate, current, alternatives) {
        Some(candidate)
    } else {
        Some(current)
    }
}

/// Whether `candidate`'s jitter is significantly lower than `current`'s:
/// ln(σ²cur/σ²cand) > z·√(2/νcur + 2/νcand), the normal approximation of the variance-ratio
/// test, with ν = 2·(frames − 2) and z the one-sided quantile of [`CHANGE_CONFIDENCE`],
/// Bonferroni-corrected for the `alternatives` the candidate was picked from.
#[must_use]
#[allow(clippy::neg_cmp_op_on_partial_ord, reason = "NaN-safe C# comparison")]
pub fn is_significantly_steadier(
    candidate: &CoachCameraResult,
    current: &CoachCameraResult,
    alternatives: i32,
) -> bool {
    let (Some(jc), Some(ju)) = (candidate.jitter_px, current.jitter_px) else {
        return false;
    };
    if !(ju > 0.0) {
        return false;
    }

    if !(jc > 0.0) {
        return true;
    }

    let nu_candidate = 2.0 * f64::from(1.max(candidate.frames - 2));
    let nu_current = 2.0 * f64::from(1.max(current.frames - 2));
    let z = upper_normal_quantile((1.0 - CHANGE_CONFIDENCE) / f64::from(1.max(alternatives)));
    (ju * ju / (jc * jc)).ln() > z * (2.0 / nu_current + 2.0 / nu_candidate).sqrt()
}

/// z with P(Z > z) = `p` (0 < p ≤ 0.5), Abramowitz & Stegun 26.2.23 (error < 4.5e-4).
#[must_use]
pub fn upper_normal_quantile(p: f64) -> f64 {
    let p = p.clamp(1e-12, 0.5);
    let t = (-2.0 * p.ln()).sqrt();
    t - (2.515_517 + 0.802_853 * t + 0.010_328 * t * t)
        / (1.0 + 1.432_788 * t + 0.189_269 * t * t + 0.001_308 * t * t * t)
}

/// Most common reason among infeasible combinations (for camera.noFeasible).
#[must_use]
pub fn dominant_reason(results: &[CoachCameraResult]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for r in results {
        if let Some(reason) = &r.reason {
            *counts.entry(reason.as_str()).or_default() += 1;
        }
    }

    // ordinal key order, count descending: the first maximum by count wins
    let mut best: Option<(&str, usize)> = None;
    for (k, c) in counts {
        if best.is_none_or(|(_, bc)| c > bc) {
            best = Some((k, c));
        }
    }

    best.map_or(REASON_NO_STAR, |(k, _)| k).to_owned()
}

/// Defocus: HFD above 4 px and above 5″. Both are required: undersampled guide scopes show about
/// 2 px ≈ 6″ even in perfect focus, finely sampled ones many pixels for a normal 3–4″ star.
#[must_use]
pub fn is_defocused(hfd_px: f64, pixel_scale: f64) -> bool {
    hfd_px > 4.0 && hfd_px * (if pixel_scale > 0.0 { pixel_scale } else { 1.0 }) > 5.0
}

/// Centroid noise estimate (arcsec, total of both axes) from HFD and SNR:
/// √2·HFD/(2.355·SNR)·scale.
#[must_use]
pub fn centroid_noise_arcsec(
    hfd_px: Option<f64>,
    snr: Option<f64>,
    pixel_scale: f64,
) -> Option<f64> {
    match (hfd_px, snr) {
        (Some(h), Some(s)) if s > 0.0 => Some(
            std::f64::consts::SQRT_2 * h / (2.355 * s)
                * (if pixel_scale > 0.0 { pixel_scale } else { 1.0 }),
        ),
        _ => None,
    }
}

/// √(σx² + σy²) of the positions after removing a linear drift in x and y (n − 2 degrees of
/// freedom).
#[must_use]
pub fn detrended_jitter(frames: &[CameraFrameMeasurement]) -> f64 {
    let t: Vec<f64> = frames.iter().map(|f| f.t).collect();
    let vx = residual_variance(&t, &frames.iter().map(|f| f.x).collect::<Vec<_>>());
    let vy = residual_variance(&t, &frames.iter().map(|f| f.y).collect::<Vec<_>>());
    (vx + vy).sqrt()
}

#[allow(clippy::cast_precision_loss, reason = "C# int to double")]
fn residual_variance(t: &[f64], v: &[f64]) -> f64 {
    let (slope, intercept) = drift_analyzer::linear_fit(t, v);
    let sse: f64 = t
        .iter()
        .enumerate()
        .map(|(i, x)| v[i] - (slope * x + intercept))
        .map(|r| r * r)
        .sum();
    let dof = 1.max(i64::try_from(t.len()).unwrap_or(i64::MAX) - 2);
    sse / dof as f64
}

fn round(v: Option<f64>, digits: i32) -> Option<f64> {
    v.filter(|d| d.is_finite()).map(|d| round_digits(d, digits))
}

#[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
fn average(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for v in values {
        sum += v;
        count += 1;
    }
    sum / count as f64
}

/// Hook called before each capture (C# `Func<CancellationToken, Task>`).
pub type BeforeCapture<'a> =
    dyn FnMut(&CancellationToken) -> BoxFuture<'static, Result<(), Cancelled>> + Send + 'a;

/// Callback per captured frame with the primary star when it was found (C#
/// `Action<GuideFrame, Star?>`).
pub type OnSweepFrame<'a> = dyn FnMut(&GuideFrame, Option<&Star>) + Send + 'a;

/// Captures the camera-check frames directly from the camera (the capture loop must be stopped),
/// preprocesses them like the loop and measures the primary star per exposure × gain combination
/// (C# `CameraSweep`, internal).
pub struct CameraSweep {
    camera: Arc<dyn CameraSource>,
    preprocess: Box<dyn FnMut(GuideFrame) -> GuideFrame + Send>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for CameraSweep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraSweep").finish_non_exhaustive()
    }
}

/// Result of [`CameraSweep::measure`]: the frame measurements and the usable star count.
pub type SweepMeasurement = (Vec<CameraFrameMeasurement>, i32);

impl CameraSweep {
    /// A sweep with its own preprocessor.
    #[must_use]
    pub fn new(
        camera: Arc<dyn CameraSource>,
        mut preprocessor: FramePreprocessor,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::with_preprocess(camera, Box::new(move |f| preprocessor.process(f)), clock)
    }

    /// A sweep that preprocesses with `preprocess` (e.g. the guider's shared preprocessor).
    #[must_use]
    pub fn with_preprocess(
        camera: Arc<dyn CameraSource>,
        preprocess: Box<dyn FnMut(GuideFrame) -> GuideFrame + Send>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            camera,
            preprocess,
            clock,
        }
    }

    /// Measures one combination. Returns the frame measurements and the usable star count.
    ///
    /// # Errors
    /// [`GuideCameraError::Cancelled`] when `ct` is cancelled; the camera error after the third
    /// failed capture.
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub async fn measure(
        &mut self,
        c: CameraCombination,
        frames: i32,
        binning: i32,
        offset: Option<i32>,
        finder: &StarFinderOptions,
        max_stars: i32,
        mut on_frame: Option<&mut OnSweepFrame<'_>>,
        ct: &CancellationToken,
        mut before_capture: Option<&mut BeforeCapture<'_>>,
    ) -> Result<SweepMeasurement, GuideCameraError> {
        let mut result = Vec::with_capacity(usize::try_from(frames).unwrap_or(0));
        let mut stars = 0;
        let mut primary: Option<Star> = None;
        let t0 = self.clock.now_seconds();
        let mut failures = 0;
        let mut i = 0;
        while i < frames {
            if ct.is_cancelled() {
                return Err(GuideCameraError::Cancelled);
            }

            if let Some(before) = before_capture.as_mut() {
                before(ct)
                    .await
                    .map_err(|Cancelled| GuideCameraError::Cancelled)?;
            }

            let t = self.clock.now_seconds() - t0;
            let req = CaptureRequest {
                exposure_ms: c.exposure_seconds * 1000.0,
                binning,
                subframe: IntRect::EMPTY,
                gain: c.gain,
                offset,
            };
            let raw = match self.camera.capture(req, ct).await {
                Ok(raw) => raw,
                Err(_) if ct.is_cancelled() => return Err(GuideCameraError::Cancelled),
                Err(e) => {
                    failures += 1;
                    if failures <= 2 {
                        continue;
                    }
                    return Err(e);
                }
            };

            let frame = (self.preprocess)(raw);
            if i == 0 || primary.is_none() {
                let found = GuideStar::auto_find(
                    &frame,
                    0,
                    finder.search_region,
                    IntRect::EMPTY,
                    max_stars,
                    finder,
                    None,
                );
                stars = i32::try_from(found.iter().filter(|s| s.snr >= finder.min_snr).count())
                    .unwrap_or(i32::MAX);
                if let Some(first) = found.first() {
                    let mut s = Star::new();
                    s.position = first.position;
                    primary = Some(s);
                }
            }

            let mut ok = false;
            if let Some(p) = primary.as_mut() {
                #[allow(clippy::cast_possible_truncation, reason = "C# (int)X")]
                let (bx, by) = (p.x() as i32, p.y() as i32);
                ok = p.find(
                    &frame,
                    finder.search_region,
                    bx,
                    by,
                    finder.find_mode,
                    finder.min_hfd,
                    finder.max_hfd,
                    finder.saturation_adu,
                );
            }

            let star = primary.as_ref().filter(|_| ok);
            let max_adu = self.camera.max_adu();
            result.push(match star {
                Some(p) => {
                    let saturated = p.last_find_result == StarFindResult::Saturated
                        || (max_adu > 0 && p.peak_value >= max_adu);
                    CameraFrameMeasurement::new(t, true, p.x(), p.y(), p.snr, p.hfd, saturated)
                }
                None => CameraFrameMeasurement::new(t, false, 0.0, 0.0, 0.0, 0.0, false),
            });
            if let Some(cb) = on_frame.as_mut() {
                cb(&frame, star);
            }

            i += 1;
        }

        Ok((result, stars))
    }
}
