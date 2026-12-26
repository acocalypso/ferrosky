// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/ReversalGate.cs

//! Accumulate evidence that a declination offset warrants taking up the gear's play.
//!
//! A one-sided cumulative sum (CUSUM) for each direction measures the standardized offset.
//! The rolling noise estimate uses open-loop changes so expected corrections are not mistaken
//! for seeing. A two-frame estimate separates seeing from actual motion (wander).

/// Declination reversal gate with a running noise estimate.
#[derive(Clone, Debug)]
pub struct ReversalGate {
    allowance: f64,
    threshold: f64,
    last_offset: Option<f64>,
    noise_variance: f64,
    noise_frames: u64,
    sum_south: f64,
    sum_north: f64,
    last_z: f64,
    last_change: Option<f64>,
    two_frame_variance: f64,
    two_frame_count: u64,
}

impl Default for ReversalGate {
    fn default() -> Self {
        Self::with_parameters(Self::DEFAULT_ALLOWANCE, Self::DEFAULT_THRESHOLD)
    }
}

impl ReversalGate {
    /// Default CUSUM allowance in noise standard deviations per frame.
    pub const DEFAULT_ALLOWANCE: f64 = 0.5;
    /// Default CUSUM threshold in noise standard deviations.
    pub const DEFAULT_THRESHOLD: f64 = 7.0;
    /// An offset this many standard deviations away reverses immediately.
    pub const IMMEDIATE_SIGMAS: f64 = 4.0;
    /// Weight of a new frame in the noise estimate.
    pub const NOISE_WEIGHT: f64 = 0.05;
    /// Clip residual changes at this many standard deviations when estimating noise.
    pub const CLIP_SIGMAS: f64 = 4.0;
    /// An expected correction above this many standard deviations excludes the frame pair.
    pub const UNCERTAIN_CORRECTION_SIGMAS: f64 = 4.0;
    /// An offset above this many standard deviations excludes the frame pair.
    pub const LARGE_OFFSET_SIGMAS: f64 = 12.0;
    /// Share of estimated wander counted as noise by the gate.
    pub const WANDER_SHARE: f64 = 0.1;
    /// Frame pairs needed before the noise estimate can govern reversals.
    pub const WARMUP_FRAMES: u64 = 5;
    /// Floor for the noise standard deviation, in pixels.
    pub const MIN_NOISE_PX: f64 = 0.02;

    /// New gate with the default allowance and threshold.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// New gate with the requested per-frame allowance and decision threshold.
    ///
    /// The threshold must be nonnegative and finite.
    #[must_use]
    pub const fn with_parameters(allowance: f64, threshold: f64) -> Self {
        Self {
            allowance,
            threshold,
            last_offset: None,
            noise_variance: 0.0,
            noise_frames: 0,
            sum_south: 0.0,
            sum_north: 0.0,
            last_z: 0.0,
            last_change: None,
            two_frame_variance: 0.0,
            two_frame_count: 0,
        }
    }

    /// Frame-to-frame noise in pixels, or zero until the first frame pair.
    #[must_use]
    pub fn noise_sigma_px(&self) -> f64 {
        if self.noise_frames == 0 {
            0.0
        } else {
            self.noise_variance.sqrt().max(Self::MIN_NOISE_PX)
        }
    }

    /// White noise variance in pixels squared and random-walk variance per frame.
    ///
    /// The open-loop variances over one and two frames are respectively
    /// `2 * white + wander` and `2 * white + 2 * wander`.
    #[must_use]
    pub fn noise_components(&self) -> (f64, f64) {
        let min_variance = Self::MIN_NOISE_PX * Self::MIN_NOISE_PX;
        if self.noise_frames == 0 {
            return (0.0, 0.0);
        }
        if self.two_frame_count == 0 {
            return (self.noise_variance.max(min_variance), 0.0);
        }

        let wander = (2.0 * (self.two_frame_variance - self.noise_variance)).max(0.0);
        let white = (2.0 * self.noise_variance - self.two_frame_variance).max(min_variance);
        (white, wander)
    }

    /// Whether enough frame pairs have been observed for the gate to use the noise estimate.
    #[must_use]
    pub const fn is_warm(&self) -> bool {
        self.noise_frames >= Self::WARMUP_FRAMES
    }

    /// CUSUM evidence for a southward correction of a positive offset.
    #[must_use]
    pub const fn south_evidence(&self) -> f64 {
        self.sum_south
    }

    /// CUSUM evidence for a northward correction of a negative offset.
    #[must_use]
    pub const fn north_evidence(&self) -> f64 {
        self.sum_north
    }

    /// Observe the raw Dec offset and the amount the previous pulses should have corrected.
    ///
    /// Both quantities are in mount pixels. Positive offsets are corrected by south pulses.
    pub fn observe(&mut self, offset_px: f64, expected_correction_px: f64) {
        if !offset_px.is_finite() {
            return;
        }

        let sigma = self.noise_sigma_px().max(Self::MIN_NOISE_PX);
        let large_offset_limit = Self::LARGE_OFFSET_SIGMAS * sigma;
        let large_offset = offset_px.abs() > large_offset_limit
            || self
                .last_offset
                .is_some_and(|previous| previous.abs() > large_offset_limit);
        if self.noise_frames > 0
            && (expected_correction_px.abs() > Self::UNCERTAIN_CORRECTION_SIGMAS * sigma
                || large_offset)
        {
            // Exclude any two-frame change that would span this observation.
            self.last_change = None;
        } else if let Some(previous) = self.last_offset
            && expected_correction_px.is_finite()
        {
            self.update_noise(offset_px - previous + expected_correction_px);
        }
        self.last_offset = Some(offset_px);
        if !self.is_warm() {
            return;
        }

        let sigma = self.noise_sigma_px();
        let variance = sigma * sigma - (0.5 - Self::WANDER_SHARE) * self.noise_components().1;
        self.last_z = offset_px / variance.max(Self::MIN_NOISE_PX * Self::MIN_NOISE_PX).sqrt();
        // Capping the sums keeps large, transient offsets from carrying evidence through a dither.
        self.sum_south = (self.sum_south + self.last_z - self.allowance).clamp(0.0, self.threshold);
        self.sum_north = (self.sum_north - self.last_z - self.allowance).clamp(0.0, self.threshold);
    }

    fn update_noise(&mut self, change: f64) {
        let min_variance = Self::MIN_NOISE_PX * Self::MIN_NOISE_PX;
        let variance = 0.5 * change * change;
        self.noise_variance = if self.noise_frames == 0 {
            variance
        } else {
            let clip =
                Self::CLIP_SIGMAS * Self::CLIP_SIGMAS * self.noise_variance.max(min_variance);
            (1.0 - Self::NOISE_WEIGHT) * self.noise_variance
                + Self::NOISE_WEIGHT * variance.min(clip)
        };
        self.noise_frames += 1;

        if let Some(previous) = self.last_change {
            let two = change + previous;
            let variance = 0.5 * two * two;
            let clip = Self::CLIP_SIGMAS
                * Self::CLIP_SIGMAS
                * self.two_frame_variance.max(2.0 * min_variance);
            self.two_frame_variance = if self.two_frame_count == 0 {
                variance
            } else {
                (1.0 - Self::NOISE_WEIGHT) * self.two_frame_variance
                    + Self::NOISE_WEIGHT * variance.min(clip)
            };
            self.two_frame_count += 1;
        }
        self.last_change = Some(change);
    }

    /// Whether the last offset justifies a reversal towards the given sign (+1 south, −1 north).
    #[must_use]
    pub fn allows(&self, sign: i32) -> bool {
        if !self.is_warm() || sign == 0 || f64::from(sign) * self.last_z >= Self::IMMEDIATE_SIGMAS {
            return true;
        }
        (if sign > 0 {
            self.sum_south
        } else {
            self.sum_north
        }) >= self.threshold
    }

    /// Clear directional evidence after a gear or lock change and retain the noise estimate.
    pub fn reset_evidence(&mut self) {
        self.sum_south = 0.0;
        self.sum_north = 0.0;
        self.last_z = 0.0;
        self.last_offset = None;
        self.last_change = None;
    }
}
