// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Incremental frame combination: a running mean, optionally with Welford variance and kappa-sigma
//! rejection, per sample.

use crate::register::Similarity;
use rayon::prelude::*;

/// How frames are combined.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Combine {
    /// Running mean.
    Mean,
    /// Running mean that skips samples further than `kappa` standard deviations from it.
    KappaSigma {
        /// Rejection threshold in standard deviations.
        kappa: f32,
    },
}

/// Samples needed before a standard deviation is trusted for rejection.
const MIN_SAMPLES: u16 = 4;
/// Smallest standard deviation used for rejection, in input units.
const SIGMA_FLOOR: f32 = 1.0;

/// The running stack: per sample a mean, a count and (for kappa-sigma) the Welford `M2`.
///
/// Samples are interleaved channels of `width x height` pixels.
#[derive(Debug)]
pub struct Accumulator {
    width: usize,
    height: usize,
    channels: usize,
    combine: Combine,
    mean: Vec<f32>,
    count: Vec<u16>,
    m2: Vec<f32>,
    frames: u32,
    rejected_samples: u64,
}

impl Accumulator {
    /// Bytes an accumulator of this geometry holds.
    #[must_use]
    pub fn bytes_for(width: usize, height: usize, channels: usize, combine: Combine) -> usize {
        let samples = width * height * channels;
        samples
            * (4 + 2
                + if matches!(combine, Combine::Mean) {
                    0
                } else {
                    4
                })
    }

    /// Allocate an empty stack.
    #[must_use]
    pub fn new(width: usize, height: usize, channels: usize, combine: Combine) -> Self {
        let samples = width * height * channels;
        Self {
            width,
            height,
            channels,
            combine,
            mean: vec![0.0; samples],
            count: vec![0; samples],
            m2: if matches!(combine, Combine::Mean) {
                Vec::new()
            } else {
                vec![0.0; samples]
            },
            frames: 0,
            rejected_samples: 0,
        }
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Interleaved channels per pixel.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Frames added so far.
    #[must_use]
    pub fn frames(&self) -> u32 {
        self.frames
    }

    /// Samples that kappa-sigma rejection skipped.
    #[must_use]
    pub fn rejected_samples(&self) -> u64 {
        self.rejected_samples
    }

    /// Bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        Self::bytes_for(self.width, self.height, self.channels, self.combine)
    }

    /// The running mean of every sample.
    #[must_use]
    pub fn mean(&self) -> &[f32] {
        &self.mean
    }

    /// Frames contributing to each sample.
    #[must_use]
    pub fn counts(&self) -> &[u16] {
        &self.count
    }

    /// Add `src` (same geometry, `f32` samples) mapped onto the stack by `transform`, which maps
    /// source coordinates to stack coordinates. Pixels the frame does not cover keep their
    /// value.
    ///
    /// # Panics
    /// When `src` does not hold `width * height * channels` samples.
    pub fn add(&mut self, src: &[f32], transform: &Similarity) {
        let row_len = self.width * self.channels;
        assert_eq!(src.len(), row_len * self.height, "source geometry");
        let inverse = transform.inverse();
        let geometry = Geometry {
            width: self.width,
            height: self.height,
            channels: self.channels,
        };
        let rejected: u64 = match self.combine {
            Combine::Mean => self
                .mean
                .par_chunks_mut(row_len)
                .zip(self.count.par_chunks_mut(row_len))
                .enumerate()
                .map(|(y, (mean, count))| {
                    add_row(&geometry, src, &inverse, y, mean, count, None, 0.0)
                })
                .sum(),
            Combine::KappaSigma { kappa } => self
                .mean
                .par_chunks_mut(row_len)
                .zip(self.count.par_chunks_mut(row_len))
                .zip(self.m2.par_chunks_mut(row_len))
                .enumerate()
                .map(|(y, ((mean, count), m2))| {
                    add_row(&geometry, src, &inverse, y, mean, count, Some(m2), kappa)
                })
                .sum(),
        };
        self.rejected_samples += rejected;
        self.frames += 1;
    }

    /// The stack as `u16` samples (rounded, clamped to `0..=65535`) written into `out`.
    pub fn to_u16(&self, out: &mut Vec<u16>) {
        out.clear();
        out.extend(
            self.mean
                .iter()
                .map(|&v| v.round().clamp(0.0, 65535.0) as u16),
        );
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    width: usize,
    height: usize,
    channels: usize,
}

fn add_row(
    g: &Geometry,
    src: &[f32],
    inverse: &Similarity,
    y: usize,
    mean: &mut [f32],
    count: &mut [u16],
    mut m2: Option<&mut [f32]>,
    kappa: f32,
) -> u64 {
    let (w, h, ch) = (g.width, g.height, g.channels);
    let max_x = (w - 1) as f64;
    let max_y = (h - 1) as f64;
    let yf = y as f64;
    let mut rejected = 0u64;
    for x in 0..w {
        let xf = x as f64;
        let sx = inverse.a * xf - inverse.b * yf + inverse.tx;
        let sy = inverse.b * xf + inverse.a * yf + inverse.ty;
        if !(0.0..=max_x).contains(&sx) || !(0.0..=max_y).contains(&sy) {
            continue;
        }
        let (x0, y0) = (sx as usize, sy as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = ((sx - x0 as f64) as f32, (sy - y0 as f64) as f32);
        let (w00, w10) = ((1.0 - fx) * (1.0 - fy), fx * (1.0 - fy));
        let (w01, w11) = ((1.0 - fx) * fy, fx * fy);
        for c in 0..ch {
            let v = src[(y0 * w + x0) * ch + c] * w00
                + src[(y0 * w + x1) * ch + c] * w10
                + src[(y1 * w + x0) * ch + c] * w01
                + src[(y1 * w + x1) * ch + c] * w11;
            let i = x * ch + c;
            let n = count[i];
            if n == 0 {
                mean[i] = v;
                count[i] = 1;
                continue;
            }
            if n == u16::MAX {
                continue;
            }
            let delta = v - mean[i];
            if let Some(m2) = m2.as_deref_mut() {
                if n >= MIN_SAMPLES {
                    let sigma = (m2[i] / f32::from(n - 1)).sqrt().max(SIGMA_FLOOR);
                    if delta.abs() > kappa * sigma {
                        rejected += 1;
                        continue;
                    }
                }
                mean[i] += delta / f32::from(n + 1);
                m2[i] += delta * (v - mean[i]);
            } else {
                mean[i] += delta / f32::from(n + 1);
            }
            count[i] = n + 1;
        }
    }
    rejected
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic standard normal values (Box-Muller over an LCG).
    pub(crate) struct Gauss(u64);
    impl Gauss {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed)
        }
        fn uniform(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }
        pub(crate) fn next(&mut self) -> f32 {
            let (u, v) = (self.uniform(), self.uniform());
            ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()) as f32
        }
    }

    fn stdev(values: &[f32]) -> f64 {
        let n = values.len() as f64;
        let mean = values.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
        (values
            .iter()
            .map(|&v| (f64::from(v) - mean).powi(2))
            .sum::<f64>()
            / n)
            .sqrt()
    }

    fn noisy(rng: &mut Gauss, samples: usize, level: f32, sigma: f32) -> Vec<f32> {
        (0..samples).map(|_| level + sigma * rng.next()).collect()
    }

    #[test]
    fn snr_improves_with_the_square_root_of_the_frame_count() {
        let (w, h) = (96, 64);
        for n in [4u32, 16, 36] {
            let mut rng = Gauss::new(u64::from(n));
            let mut acc = Accumulator::new(w, h, 1, Combine::Mean);
            for _ in 0..n {
                acc.add(&noisy(&mut rng, w * h, 1000.0, 20.0), &Similarity::IDENTITY);
            }
            let expected = 20.0 / f64::from(n).sqrt();
            let got = stdev(acc.mean());
            assert!(
                (got / expected - 1.0).abs() < 0.10,
                "n={n}: noise {got:.3} vs {expected:.3}"
            );
            assert_eq!(acc.frames(), n);
        }
    }

    #[test]
    fn kappa_sigma_rejects_outliers_and_keeps_the_mean_clean() {
        let (w, h) = (32, 32);
        let mut rng = Gauss::new(5);
        let mut acc = Accumulator::new(w, h, 1, Combine::KappaSigma { kappa: 3.0 });
        for frame in 0..20 {
            let mut data = noisy(&mut rng, w * h, 500.0, 5.0);
            if frame == 12 {
                data[100] = 60_000.0; // a satellite trail pixel
            }
            acc.add(&data, &Similarity::IDENTITY);
        }
        assert!(acc.rejected_samples() >= 1);
        assert!((acc.mean()[100] - 500.0).abs() < 5.0, "{}", acc.mean()[100]);
        let mut plain = Accumulator::new(w, h, 1, Combine::Mean);
        let mut rng = Gauss::new(5);
        for frame in 0..20 {
            let mut data = noisy(&mut rng, w * h, 500.0, 5.0);
            if frame == 12 {
                data[100] = 60_000.0;
            }
            plain.add(&data, &Similarity::IDENTITY);
        }
        assert!(plain.mean()[100] > 3000.0);
    }

    #[test]
    fn shifted_frames_cover_only_their_overlap() {
        let (w, h) = (16, 16);
        let mut acc = Accumulator::new(w, h, 1, Combine::Mean);
        let ones = vec![100.0f32; w * h];
        acc.add(&ones, &Similarity::IDENTITY);
        let shift = Similarity {
            a: 1.0,
            b: 0.0,
            tx: 4.0,
            ty: 0.0,
        };
        acc.add(&ones, &shift);
        assert_eq!(acc.counts()[2], 1, "uncovered left strip");
        assert_eq!(acc.counts()[8 * 16 + 8], 2, "overlap");
        assert!((acc.mean()[8 * 16 + 8] - 100.0).abs() < 1e-3);
    }

    #[test]
    fn colour_samples_stay_in_their_channel() {
        let (w, h) = (8, 8);
        let mut acc = Accumulator::new(w, h, 3, Combine::Mean);
        let data: Vec<f32> = (0..w * h * 3).map(|i| [10.0, 20.0, 30.0][i % 3]).collect();
        acc.add(&data, &Similarity::IDENTITY);
        acc.add(&data, &Similarity::IDENTITY);
        let mut out = Vec::new();
        acc.to_u16(&mut out);
        assert!(out.chunks(3).all(|p| p == [10, 20, 30]));
    }
}
