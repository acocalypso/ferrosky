// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Histogram and automatic stretch computed from raw sensor samples.

/// Number of histogram bins shown by the viewer.
pub(super) const BINS: usize = 128;

/// Black point, white point and gamma for the GPU stretch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AutoStretch {
    pub(super) black: f32,
    pub(super) white: f32,
    pub(super) gamma: f32,
}

/// Count samples into `BINS` equal-width bins covering `0..2^bit_depth`.
pub(super) fn histogram(data: &[u16], bit_depth: u8) -> Vec<u32> {
    let top = f64::from((1_u32 << bit_depth.clamp(1, 16)) - 1) + 1.0;
    let mut bins = vec![0_u32; BINS];
    for &sample in data {
        // Non-negative by construction (u16 sample over a positive range).
        #[allow(clippy::cast_sign_loss)]
        let index = (f64::from(sample) / top * BINS as f64) as usize;
        bins[index.min(BINS - 1)] += 1;
    }
    bins
}

/// Midtone-style auto stretch: black at median minus 2.8 scaled MAD, the median mapped to a
/// background level of 0.25 and white at the 99.95th percentile. Samples are strided so the
/// cost stays bounded for large sensors.
pub(super) fn auto_stretch(data: &[u16], bit_depth: u8) -> AutoStretch {
    let max = f32::from(u16::MAX).min(((1_u32 << bit_depth.clamp(1, 16)) - 1) as f32);
    if data.is_empty() {
        return AutoStretch {
            black: 0.0,
            white: max,
            gamma: 1.0,
        };
    }
    let stride = (data.len() / 200_000).max(1);
    let mut sample: Vec<u16> = data.iter().step_by(stride).copied().collect();
    sample.sort_unstable();
    let median = f32::from(sample[sample.len() / 2]);
    let mut deviations: Vec<u16> = sample
        .iter()
        // `abs()` of a difference of two u16 values is non-negative and below 65536.
        .map(|&v| {
            #[allow(clippy::cast_sign_loss)]
            let dev = (f32::from(v) - median).abs() as u16;
            dev
        })
        .collect();
    deviations.sort_unstable();
    let mad = f32::from(deviations[deviations.len() / 2]) * 1.4826;
    let black = (median - 2.8 * mad).clamp(0.0, max - 1.0);
    let percentile = sample[(sample.len() - 1) * 9995 / 10_000];
    let white = f32::from(percentile).clamp(black + 1.0, max);
    let normalised = ((median - black) / (white - black)).clamp(1.0e-4, 0.99);
    let gamma = (normalised.ln() / 0.25_f32.ln()).clamp(0.1, 5.0);
    AutoStretch {
        black,
        white,
        gamma,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_counts_every_sample() {
        let data: Vec<u16> = (0..1000u16).map(|i| i * 65).collect();
        let bins = histogram(&data, 16);
        assert_eq!(bins.iter().sum::<u32>(), 1000);
        assert_eq!(bins.len(), BINS);
    }

    #[test]
    fn auto_stretch_brightens_a_dim_background() {
        let mut data = vec![1000_u16; 10_000];
        for (i, v) in data.iter_mut().enumerate() {
            *v += (i % 20) as u16;
        }
        // 1 % bright stars so the 99.95th percentile (white point) sits far above the
        // background, as in a real light frame.
        for v in data.iter_mut().step_by(100) {
            *v = 30_000;
        }
        let s = auto_stretch(&data, 16);
        assert!(s.black < 1000.0 && s.black >= 0.0);
        assert!(s.white > 1000.0);
        // gamma above one lifts the median.
        assert!(s.gamma > 1.0, "{s:?}");
    }

    #[test]
    fn auto_stretch_handles_empty_and_flat_data() {
        assert!(auto_stretch(&[], 16).white > 0.0);
        let s = auto_stretch(&[500; 100], 12);
        assert!(s.white > s.black);
    }
}
