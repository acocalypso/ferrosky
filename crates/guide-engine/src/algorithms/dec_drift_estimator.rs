// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/DecDriftEstimator.cs

//! Open-loop Dec drift from measured offsets and applied corrections, with segmented fits
//! and learned backlash and wander.

use std::ops::Range;

use crate::core::clock::Time;

const BACKLASH: [f64; 12] = [
    0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 11.0, 16.0, 22.0,
];
type Candidates = [f64; BACKLASH.len()];

const HUBER_K: f64 = 2.0;
const ITERATIONS: usize = 3;
const MAD_TO_SIGMA: f64 = 1.4826;
const WANDER_CLIP_SIGMAS: f64 = 4.0;
const MIN_NOISE_FRAMES: usize = 5;
const JUMP_NOISE_FRAMES: usize = 30;
const MIN_NOISE_STEPS: usize = 5;
const MAX_STACK_SEGMENTS: usize = 64;
const BACKLASH_SWITCH_MARGIN: f64 = 0.9;

/// Open-loop declination drift and its measurement uncertainty.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriftEstimate {
    /// Drift in mount pixels per second. South pulses correct a positive value.
    pub px_per_sec: f64,
    /// Standard error in mount pixels per second.
    pub sigma_px_per_sec: f64,
    /// Sum of the measured durations across all fitted segments.
    pub span_sec: f64,
    /// Guide frames included in the fit.
    pub samples: usize,
    /// Estimated single-frame measurement noise in pixels.
    pub noise_px: f64,
}

impl DriftEstimate {
    /// Absolute drift in standard errors.
    #[must_use]
    pub fn sigmas(self) -> f64 {
        if self.sigma_px_per_sec > 0.0 {
            self.px_per_sec.abs() / self.sigma_px_per_sec
        } else if self.px_per_sec != 0.0 {
            f64::INFINITY
        } else {
            0.0
        }
    }
}

/// Fits the Dec drift that the mount would have shown with guiding turned off.
///
/// Samples retain reconstructed open-loop positions for each possible dead band. The
/// segment-wise robust fit estimates one shared slope and a separate intercept per segment.
#[derive(Debug)]
pub struct DecDriftEstimator {
    samples: Vec<Sample>,
    open_loop: Candidates,
    play: Candidates,
    frame_changes: Candidates,
    slope_changes: Candidates,
    backlash: usize,
    segment: usize,
    new_segment: bool,
    epoch: Option<Time>,
    wander_walk: f64,
    wander_noise: f64,
    wander_seconds: f64,
    noise_noise: f64,
    noise_frames: usize,
    last_correction_sign: i8,
    take_up_sign: i8,
    take_up_since: Option<f64>,
    guard_reversals: bool,
    doubt_backlash: bool,
    jumps: usize,
}

impl Default for DecDriftEstimator {
    fn default() -> Self {
        Self {
            samples: Vec::new(),
            open_loop: [0.0; BACKLASH.len()],
            play: [0.0; BACKLASH.len()],
            frame_changes: [0.0; BACKLASH.len()],
            slope_changes: [0.0; BACKLASH.len()],
            backlash: 0,
            segment: 0,
            new_segment: true,
            epoch: None,
            wander_walk: 0.0,
            wander_noise: 0.0,
            wander_seconds: 0.0,
            noise_noise: 0.0,
            noise_frames: 0,
            last_correction_sign: 0,
            take_up_sign: 0,
            take_up_since: None,
            guard_reversals: false,
            doubt_backlash: false,
            jumps: 0,
        }
    }
}

#[derive(Debug)]
struct Sample {
    t: f64,
    positions: Candidates,
    segment: usize,
}

struct SlopeChange {
    squared: f64,
    walk: f64,
    noise: f64,
}

impl DecDriftEstimator {
    /// Nominal duration of the fit window in seconds.
    pub const WINDOW_SEC: f64 = 300.0;
    /// Minimum number of median frame intervals covered by the window.
    pub const WINDOW_FRAMES: usize = 25;
    /// Minimum summed segment duration needed for an estimate, in seconds.
    pub const MIN_SPAN_SEC: f64 = 120.0;
    /// Minimum number of guide frames needed for an estimate.
    pub const MIN_SAMPLES: usize = 20;
    /// Delay between slope samples used to learn mount wander, in seconds.
    pub const WANDER_LAG_SEC: f64 = 60.0;
    /// Exponential memory of the learned wander in seconds.
    pub const WANDER_MEMORY_SEC: f64 = 1800.0;
    /// Prior wander is one measurement sigma per this many seconds.
    pub const PRIOR_WANDER_SEC: f64 = 60.0;
    /// Prior weight in independent lagged wander measurements.
    pub const PRIOR_WANDER_WEIGHT: f64 = 3.0;
    /// Maximum wait for the mount to follow a reversed Dec correction.
    pub const TAKE_UP_TIMEOUT_SEC: f64 = 120.0;
    /// Dead-band candidates in mount pixels.
    pub const BACKLASH_CANDIDATES_PX: [f64; BACKLASH.len()] = BACKLASH;
    /// Frame-to-frame significance threshold for a discontinuous jump.
    pub const JUMP_SIGMAS: f64 = 5.0;
    /// Maximum relative roughness of a selected dead band versus no dead band.
    pub const BACKLASH_EVIDENCE: f64 = 0.5;
    /// Required ratio of the largest dead band's roughness to the minimum's.
    pub const BACKLASH_MINIMUM_DEPTH: f64 = 1.2;

    /// Exclude frames while a reversed correction is taking up backlash.
    pub const fn set_guard_reversals(&mut self, enabled: bool) {
        self.guard_reversals = enabled;
    }

    /// Include drift changes from any smoother dead band in the uncertainty.
    pub const fn set_doubt_backlash(&mut self, enabled: bool) {
        self.doubt_backlash = enabled;
    }

    /// Whether reversed motion is still taking up backlash.
    #[must_use]
    pub const fn taking_up_backlash(&self) -> bool {
        self.take_up_sign != 0
    }

    /// Current estimated dead band, in mount pixels.
    #[must_use]
    pub const fn backlash_px(&self) -> f64 {
        BACKLASH[self.backlash]
    }

    /// Frames retained in the current fit window.
    #[must_use]
    pub fn count(&self) -> usize {
        self.samples.len()
    }

    /// Current fit window in seconds, extended for long exposures.
    #[must_use]
    pub fn window_length_sec(&self) -> f64 {
        Self::WINDOW_SEC.max(Self::WINDOW_FRAMES as f64 * self.median_interval_sec())
    }

    /// Discontinuities detected since the last reset.
    #[must_use]
    pub const fn jumps(&self) -> usize {
        self.jumps
    }

    /// Discard the fit and learned coefficients while preserving the selected mode.
    pub fn reset(&mut self) {
        self.samples.clear();
        *self = Self {
            samples: std::mem::take(&mut self.samples),
            guard_reversals: self.guard_reversals,
            doubt_backlash: self.doubt_backlash,
            ..Self::default()
        };
    }

    /// Estimate the mount random-walk variance per second, with a frame-noise prior.
    #[must_use]
    pub fn wander_rate(&self, noise_variance: f64) -> f64 {
        let noise = if self.noise_noise > 0.0 {
            self.frame_changes[self.backlash] / self.noise_noise
        } else {
            noise_variance
        };
        let prior = noise / Self::PRIOR_WANDER_SEC;
        let measured = if self.wander_walk > 0.0 {
            ((self.slope_changes[self.backlash] - noise * self.wander_noise) / self.wander_walk)
                .max(0.0)
        } else {
            0.0
        };
        let weight = self.wander_seconds / (2.0 * Self::WANDER_LAG_SEC);
        (Self::PRIOR_WANDER_WEIGHT * prior + weight * measured)
            / (Self::PRIOR_WANDER_WEIGHT + weight)
    }

    /// Account for a correction reducing a positive offset by the given mount pixels.
    pub fn correction_applied(&mut self, px: f64) {
        if !px.is_finite() {
            return;
        }
        for ((play, open), dead_band) in self.play.iter_mut().zip(&mut self.open_loop).zip(BACKLASH)
        {
            let half = dead_band / 2.0;
            let next = (*play + px).clamp(-half, half);
            *open += px - (next - *play);
            *play = next;
        }
        if px == 0.0 {
            return;
        }
        let sign = if px > 0.0 { 1 } else { -1 };
        if self.guard_reversals
            && self.last_correction_sign != 0
            && sign != self.last_correction_sign
        {
            self.take_up_sign = sign;
            self.take_up_since = None;
        }
        self.last_correction_sign = sign;
    }

    /// Begin a new offset segment at the next frame while retaining the drift history.
    pub const fn break_segment(&mut self) {
        self.new_segment = true;
    }

    /// Record a measured Dec offset in mount pixels before sending that frame's correction.
    pub fn add(&mut self, at: Time, offset_px: f64) {
        if !offset_px.is_finite() {
            return;
        }
        let epoch = *self.epoch.get_or_insert(at);
        let t = at.duration_since(epoch).as_secs_f64();
        if self.samples.last().is_some_and(|sample| t <= sample.t) {
            self.new_segment = true;
            self.samples.clear();
        }
        if self.take_up_sign != 0 {
            let since = *self.take_up_since.get_or_insert(t);
            let followed = if self.take_up_sign > 0 {
                offset_px <= 0.0
            } else {
                offset_px >= 0.0
            };
            if !followed && t - since < Self::TAKE_UP_TIMEOUT_SEC {
                return;
            }
            self.take_up_sign = 0;
            self.take_up_since = None;
            self.new_segment = true;
        }

        let dt = self.samples.last().map_or(0.0, |sample| t - sample.t);
        let positions = self.open_loop.map(|motion| offset_px + motion);
        if !self.new_segment
            && self
                .samples
                .last()
                .is_some_and(|sample| self.is_jump(&positions, &sample.positions))
        {
            self.new_segment = true;
            self.jumps += 1;
        }
        if self.new_segment {
            self.segment += 1;
            self.new_segment = false;
        }
        self.samples.push(Sample {
            t,
            positions,
            segment: self.segment,
        });
        self.learn_wander(dt);
        let cutoff = t - self.window_length_sec();
        let old = self.samples.partition_point(|sample| sample.t < cutoff);
        self.samples.drain(..old);
    }

    /// The segmented slope, when there are enough frames and time coverage.
    #[must_use]
    pub fn estimate(&self) -> Option<DriftEstimate> {
        let n = self.samples.len();
        if n < Self::MIN_SAMPLES {
            return None;
        }
        let segments = self.segments();
        let span = segments.iter().map(|range| self.span(range)).sum();
        if span < Self::MIN_SPAN_SEC {
            return None;
        }
        let mut residuals = vec![0.0; n];
        let slope = self.robust_slope(self.backlash, &segments, &mut residuals);
        if !slope.is_finite() {
            return None;
        }
        let (mut variance, noise) = self.slope_variance(&segments, &residuals)?;
        let doubt = if self.doubt_backlash {
            self.smoothest_backlash()
        } else {
            self.preferred_backlash()
        };
        if doubt != self.backlash {
            let other = self.robust_slope(doubt, &segments, &mut residuals);
            if other.is_finite() {
                variance += (other - slope) * (other - slope);
            }
        }
        let sigma = variance.sqrt();
        sigma.is_finite().then_some(DriftEstimate {
            px_per_sec: slope,
            sigma_px_per_sec: sigma,
            span_sec: span,
            samples: n,
            noise_px: noise,
        })
    }

    fn span(&self, range: &Range<usize>) -> f64 {
        self.samples[range.end - 1].t - self.samples[range.start].t
    }

    fn segments(&self) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        let mut start = 0;
        for i in 1..=self.samples.len() {
            if i == self.samples.len() || self.samples[i].segment != self.samples[start].segment {
                ranges.push(start..i);
                start = i;
            }
        }
        ranges
    }

    fn robust_slope(&self, band: usize, segments: &[Range<usize>], residuals: &mut [f64]) -> f64 {
        let mut weights = vec![1.0; self.samples.len()];
        let mut abs = vec![0.0; self.samples.len()];
        let mut scratch = abs.clone();
        let mut slope = self.fit(band, segments, &weights, residuals);
        for _ in 0..ITERATIONS {
            if !slope.is_finite() {
                break;
            }
            for (abs, residual) in abs.iter_mut().zip(residuals.iter()) {
                *abs = residual.abs();
            }
            scratch.copy_from_slice(&abs);
            let cut = HUBER_K * MAD_TO_SIGMA * median(&mut scratch);
            if cut <= 0.0 {
                break;
            }
            for (weight, abs) in weights.iter_mut().zip(&abs) {
                *weight = if *abs <= cut { 1.0 } else { cut / *abs };
            }
            slope = self.fit(band, segments, &weights, residuals);
        }
        slope
    }

    fn fit(
        &self,
        band: usize,
        segments: &[Range<usize>],
        weights: &[f64],
        residuals: &mut [f64],
    ) -> f64 {
        let mut stack = [(0.0, 0.0); MAX_STACK_SEGMENTS];
        let mut heap;
        let means = if segments.len() <= MAX_STACK_SEGMENTS {
            &mut stack[..segments.len()]
        } else {
            heap = vec![(0.0, 0.0); segments.len()];
            &mut heap[..]
        };
        let mut sxx = 0.0;
        let mut sxy = 0.0;
        for (range, mean) in segments.iter().zip(means.iter_mut()) {
            let samples = &self.samples[range.clone()];
            let weights = &weights[range.clone()];
            let mut sw = 0.0;
            let mut st = 0.0;
            let mut sp = 0.0;
            for (sample, w) in samples.iter().zip(weights) {
                sw += w;
                st += w * sample.t;
                sp += w * sample.positions[band];
            }
            *mean = (st / sw, sp / sw);
            for (sample, w) in samples.iter().zip(weights) {
                let x = sample.t - mean.0;
                sxx += w * x * x;
                sxy += w * x * (sample.positions[band] - mean.1);
            }
        }
        if sxx <= 0.0 {
            return f64::NAN;
        }
        let slope = sxy / sxx;
        for (range, (mean_t, mean_p)) in segments.iter().zip(means) {
            for (sample, residual) in self.samples[range.clone()]
                .iter()
                .zip(&mut residuals[range.clone()])
            {
                *residual = sample.positions[band] - *mean_p - slope * (sample.t - *mean_t);
            }
        }
        slope
    }

    fn slope_variance(&self, segments: &[Range<usize>], residuals: &[f64]) -> Option<(f64, f64)> {
        let mut steps = Vec::with_capacity(self.samples.len());
        for range in segments {
            steps.extend(
                residuals[range.clone()]
                    .windows(2)
                    .map(|pair| (pair[1] - pair[0]).abs()),
            );
        }
        if steps.len() < MIN_NOISE_STEPS {
            return None;
        }
        let noise = MAD_TO_SIGMA * median(&mut steps);
        let noise_variance = noise * noise / 2.0;
        let segment_sxx: Vec<_> = segments
            .iter()
            .map(|range| {
                let samples = &self.samples[range.clone()];
                let mean =
                    samples.iter().map(|sample| sample.t).sum::<f64>() / samples.len() as f64;
                samples
                    .iter()
                    .map(|sample| {
                        let x = sample.t - mean;
                        x * x
                    })
                    .sum::<f64>()
            })
            .collect();
        let sxx: f64 = segment_sxx.iter().sum();
        if sxx <= 0.0 {
            return None;
        }
        let walk_rate = self.wander_rate(noise_variance);
        let mut walk_term = 0.0;
        for (range, segment_sxx) in segments.iter().zip(segment_sxx) {
            let t = self.span(range);
            if t > 0.0 {
                let share = segment_sxx / sxx;
                walk_term += share * share * 1.2 * walk_rate / t;
            }
        }
        Some((noise_variance / sxx + walk_term, noise_variance.sqrt()))
    }

    fn learn_wander(&mut self, dt: f64) {
        let decay = if dt > 0.0 {
            (-dt / Self::WANDER_MEMORY_SEC).exp()
        } else {
            1.0
        };
        for (frame, slope) in self.frame_changes.iter_mut().zip(&mut self.slope_changes) {
            *frame *= decay;
            *slope *= decay;
        }
        self.wander_walk *= decay;
        self.wander_noise *= decay;
        self.wander_seconds *= decay;
        self.noise_noise *= decay;

        let i = self.samples.len() - 1;
        let noise = if self.noise_frames >= MIN_NOISE_FRAMES && self.noise_noise > 0.0 {
            self.frame_changes[self.backlash] / self.noise_noise
        } else {
            f64::NAN
        };
        if i >= 2 && self.samples[i - 2].segment == self.samples[i].segment {
            for b in 0..BACKLASH.len() {
                if let Some(frame) = self.slope_change(i, i - 1, i - 2, b) {
                    self.frame_changes[b] += clip(frame.squared, noise * frame.noise);
                    if b == 0 {
                        self.noise_noise += frame.noise;
                    }
                }
            }
            self.noise_frames += 1;
        }

        let Some(j) = self.latest_at_or_before(self.samples[i].t - Self::WANDER_LAG_SEC, i) else {
            return;
        };
        let Some(k) = self.latest_at_or_before(self.samples[j].t - Self::WANDER_LAG_SEC, j) else {
            return;
        };
        if self.samples[k].segment != self.samples[i].segment
            || self.samples[i].t - self.samples[j].t > 1.5 * Self::WANDER_LAG_SEC
            || self.samples[j].t - self.samples[k].t > 1.5 * Self::WANDER_LAG_SEC
        {
            return;
        }
        let rate = if noise.is_nan() {
            f64::NAN
        } else {
            self.wander_rate(noise)
        };
        for b in 0..BACKLASH.len() {
            if let Some(lagged) = self.slope_change(i, j, k, b) {
                self.slope_changes[b] +=
                    clip(lagged.squared, rate * lagged.walk + noise * lagged.noise);
                if b == 0 {
                    self.wander_walk += lagged.walk;
                    self.wander_noise += lagged.noise;
                    self.wander_seconds += dt;
                }
            }
        }
        self.select_backlash();
    }

    fn smoothest_backlash(&self) -> usize {
        let mut best = 0;
        for b in 1..self.slope_changes.len() {
            if self.slope_changes[b] < self.slope_changes[best] {
                best = b;
            }
        }
        best
    }

    fn preferred_backlash(&self) -> usize {
        let best = self.smoothest_backlash();
        if best > 0
            && self.slope_changes[BACKLASH.len() - 1]
                >= Self::BACKLASH_MINIMUM_DEPTH * self.slope_changes[best]
        {
            best
        } else {
            0
        }
    }

    fn select_backlash(&mut self) {
        let preferred = self.preferred_backlash();
        let next = if preferred > 0
            && self.slope_changes[preferred] < Self::BACKLASH_EVIDENCE * self.slope_changes[0]
        {
            preferred
        } else {
            0
        };
        if next != self.backlash
            && (next == 0
                || self.backlash == 0
                || self.slope_changes[next]
                    < BACKLASH_SWITCH_MARGIN * self.slope_changes[self.backlash])
        {
            self.backlash = next;
        }
    }

    fn is_jump(&self, positions: &Candidates, previous: &Candidates) -> bool {
        if self.noise_frames < JUMP_NOISE_FRAMES {
            return false;
        }
        let limit =
            Self::JUMP_SIGMAS * (2.0 * self.frame_changes[self.backlash] / self.noise_noise).sqrt();
        !positions
            .iter()
            .zip(previous)
            .any(|(current, previous)| (current - previous).abs() <= limit)
    }

    fn slope_change(&self, i: usize, j: usize, k: usize, band: usize) -> Option<SlopeChange> {
        let [i, j, k] = [i, j, k].map(|index| &self.samples[index]);
        let t1 = i.t - j.t;
        let t2 = j.t - k.t;
        if t1 <= 0.0 || t2 <= 0.0 {
            return None;
        }
        let change = (i.positions[band] - j.positions[band]) / t1
            - (j.positions[band] - k.positions[band]) / t2;
        let a = 1.0 / t1;
        let c = 1.0 / t2;
        Some(SlopeChange {
            squared: change * change,
            walk: a + c,
            noise: a * a + (a + c) * (a + c) + c * c,
        })
    }

    fn median_interval_sec(&self) -> f64 {
        let mut intervals: Vec<_> = self
            .samples
            .windows(2)
            .map(|pair| pair[1].t - pair[0].t)
            .collect();
        median(&mut intervals)
    }

    fn latest_at_or_before(&self, t: f64, before: usize) -> Option<usize> {
        self.samples[..before]
            .partition_point(|sample| sample.t <= t)
            .checked_sub(1)
    }
}

fn clip(squared: f64, expected: f64) -> f64 {
    if expected.is_finite() && expected > 0.0 {
        squared.min(WANDER_CLIP_SIGMAS * WANDER_CLIP_SIGMAS * expected)
    } else {
        squared
    }
}

#[allow(
    clippy::manual_midpoint,
    reason = "bit-exact port of the C# expression 0.5 * (a + b)"
)]
fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_unstable_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        0.5 * (values[middle - 1] + values[middle])
    } else {
        values[middle]
    }
}
