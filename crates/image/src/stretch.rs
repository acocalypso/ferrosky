// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Midtones transfer function (MTF) auto-stretch as a 65 536-entry lookup table.

use crate::stats::Statistics;

/// Auto-stretch parameters (PixInsight-style STF).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StretchParams {
    /// Desired output median in `[0, 1]` (default 0.2).
    pub target_median: f64,
    /// Shadow clip in scaled-MADs from the median (default -2.8).
    pub shadow_clip_mad: f64,
    /// Use one stretch for all channels (otherwise per channel when rendering colour).
    pub linked: bool,
}

impl Default for StretchParams {
    fn default() -> Self {
        Self {
            target_median: 0.2,
            shadow_clip_mad: -2.8,
            linked: true,
        }
    }
}

/// Lookup table from a 16-bit input value to an 8-bit output value.
#[derive(Clone)]
pub struct StretchLut(Box<[u8; 65536]>);

impl StretchLut {
    /// The 65 536 table entries.
    #[must_use]
    pub fn as_array(&self) -> &[u8; 65536] {
        &self.0
    }

    /// Map one value.
    #[must_use]
    pub fn apply(&self, v: u16) -> u8 {
        self.0[usize::from(v)]
    }

    pub(crate) fn from_fn(f: impl Fn(usize) -> u8) -> Self {
        let v: Vec<u8> = (0..65536).map(f).collect();
        match v.into_boxed_slice().try_into() {
            Ok(b) => Self(b),
            Err(_) => unreachable!("length is 65536"),
        }
    }
}

impl std::fmt::Debug for StretchLut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StretchLut(..)")
    }
}

fn mtf(m: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let m = m.clamp(1e-6, 1.0 - 1e-6);
    (m - 1.0) * x / ((2.0 * m - 1.0) * x - m)
}

fn max_value(bit_depth: u8) -> f64 {
    f64::from((1u32 << bit_depth.clamp(1, 16)) - 1)
}

/// Identity (linear) mapping of `[0, 2^bit_depth)` to `[0, 255]`.
#[must_use]
pub fn linear_lut(bit_depth: u8) -> StretchLut {
    let maxv = max_value(bit_depth);
    StretchLut::from_fn(|i| ((i as f64 / maxv).min(1.0) * 255.0 + 0.5) as u8)
}

/// Build the auto-stretch LUT so the image median lands on `target_median`.
#[must_use]
pub fn stretch_lut(stats: &Statistics, p: StretchParams) -> StretchLut {
    let maxv = max_value(stats.bit_depth);
    let med = (stats.median / maxv).clamp(0.0, 1.0);
    let mad = stats.mad / maxv;
    let mut c0 = (med + p.shadow_clip_mad * 1.4826 * mad).clamp(0.0, 1.0);
    if med > 0.0 && c0 >= med {
        c0 = (med - 1.0 / maxv).max(0.0); // flat image: keep the median above the clip point
    }
    let xm = if c0 < 1.0 {
        (med - c0) / (1.0 - c0)
    } else {
        0.0
    };
    let t = p.target_median.clamp(1e-6, 1.0 - 1e-6);
    let m = mtf(t, xm);
    StretchLut::from_fn(|i| {
        let x = ((i as f64 / maxv).min(1.0) - c0) / (1.0 - c0).max(1e-12);
        (mtf(m, x) * 255.0 + 0.5) as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statistics;

    fn noisy() -> Vec<u16> {
        let mut s = 99u64;
        (0..400_000)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                1000 + ((s >> 40) % 200) as u16
            })
            .collect()
    }

    #[test]
    fn monotonic_and_median_hits_target() {
        let px = noisy();
        let st = statistics(&px, 800, 500, 16);
        for target in [0.1, 0.2, 0.4] {
            let lut = stretch_lut(
                &st,
                StretchParams {
                    target_median: target,
                    ..StretchParams::default()
                },
            );
            assert!(lut.as_array().windows(2).all(|w| w[0] <= w[1]));
            let got = i32::from(lut.apply(st.median as u16));
            let want = (target * 255.0) as i32;
            assert!((got - want).abs() <= 1, "{got} vs {want}");
        }
    }

    #[test]
    fn flat_image_does_not_panic() {
        let st = statistics(&[500; 100], 10, 10, 16);
        let lut = stretch_lut(&st, StretchParams::default());
        assert!(lut.as_array().windows(2).all(|w| w[0] <= w[1]));
        let st0 = statistics(&[0; 100], 10, 10, 16);
        let _ = stretch_lut(&st0, StretchParams::default());
    }

    #[test]
    fn linear_endpoints() {
        let l = linear_lut(12);
        assert_eq!(l.apply(0), 0);
        assert_eq!(l.apply(4095), 255);
    }
}
