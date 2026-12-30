// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Histogram statistics (65 536 bins, parallel, single pass over the pixels).

use rayon::prelude::*;
use std::sync::Arc;

/// Number of histogram bins (one per `u16` value).
pub const BINS: usize = 65536;

/// Image statistics. Mean/stdev (population) are exact; median and MAD come from the histogram.
#[derive(Clone, Debug)]
pub struct Statistics {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Significant bits per pixel.
    pub bit_depth: u8,
    /// Mean pixel value.
    pub mean: f64,
    /// Population standard deviation.
    pub stdev: f64,
    /// Median (average of the two middle values for an even count).
    pub median: f64,
    /// Unscaled median absolute deviation, `median(|x - median|)`.
    pub mad: f64,
    /// Minimum value.
    pub min: u16,
    /// Maximum value.
    pub max: u16,
    /// Number of pixels equal to `min`.
    pub min_count: u64,
    /// Number of pixels equal to `max`.
    pub max_count: u64,
    /// Exact histogram.
    pub histogram: Histogram,
}

/// Exact counts of all 65 536 values, packed: every image of a session keeps its statistics, and
/// the plain table takes 256 KiB. Few values occur in most frames.
///
/// Each count is a variable-length number (seven bits per byte, low bits first). A zero is
/// followed by the length of the run of zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Histogram(Arc<[u8]>);

impl Histogram {
    fn pack(counts: &[u32; BINS]) -> Self {
        fn put(out: &mut Vec<u8>, mut value: u32) {
            while value >= 0x80 {
                out.push(value as u8 | 0x80);
                value >>= 7;
            }
            out.push(value as u8);
        }
        let mut out = Vec::new();
        for run in counts.chunk_by(|a, b| *a == 0 && *b == 0) {
            put(&mut out, run[0]);
            if run[0] == 0 {
                put(&mut out, run.len() as u32);
            }
        }
        Self(out.into())
    }

    /// The values that occur, in ascending order, with their number of pixels.
    pub fn counts(&self) -> impl Iterator<Item = (u16, u32)> + '_ {
        let mut bytes = self.0.iter();
        let mut take = move || {
            let (mut value, mut shift) = (0u32, 0);
            loop {
                let byte = *bytes.next()?;
                value |= u32::from(byte & 0x7f) << shift;
                if byte < 0x80 {
                    return Some(value);
                }
                shift += 7;
            }
        };
        let mut next = 0u32;
        std::iter::from_fn(move || {
            loop {
                let count = take()?;
                if count == 0 {
                    next += take()?;
                } else {
                    next += 1;
                    return Some(((next - 1) as u16, count));
                }
            }
        })
    }

    /// Size in memory in bytes.
    #[must_use]
    pub fn packed_bytes(&self) -> usize {
        self.0.len()
    }
}

pub(crate) fn zero_hist() -> Box<[u32; BINS]> {
    match vec![0u32; BINS].into_boxed_slice().try_into() {
        Ok(b) => b,
        Err(_) => unreachable!("length is BINS"),
    }
}

/// Parallel histogram of `pixels`.
pub(crate) fn histogram(pixels: &[u16]) -> Box<[u32; BINS]> {
    let chunk = pixels
        .len()
        .div_ceil(rayon::current_num_threads())
        .max(1 << 18);
    pixels
        .par_chunks(chunk)
        .fold(zero_hist, |mut h, c| {
            for &p in c {
                h[usize::from(p)] += 1;
            }
            h
        })
        .reduce(zero_hist, |mut a, b| {
            for (x, y) in a.iter_mut().zip(b.iter()) {
                *x += *y;
            }
            a
        })
}

/// Lower and upper middle element (0-based ranks `(n-1)/2` and `n/2`) of sorted `(key, count)` pairs.
fn middle_pair(items: impl Iterator<Item = (u64, u64)>, n: u64) -> (u64, u64) {
    let lo_rank = (n - 1) / 2;
    let hi_rank = n / 2;
    let (mut lo, mut hi) = (0, 0);
    let mut seen = 0u64;
    let mut have_lo = false;
    for (key, count) in items {
        if count == 0 {
            continue;
        }
        seen += count;
        if !have_lo && seen > lo_rank {
            lo = key;
            have_lo = true;
        }
        if seen > hi_rank {
            hi = key;
            break;
        }
    }
    (lo, hi)
}

/// Build [`Statistics`] from a histogram.
pub(crate) fn from_histogram(
    hist: &[u32; BINS],
    width: u32,
    height: u32,
    bit_depth: u8,
) -> Statistics {
    let n: u64 = hist.iter().map(|&c| u64::from(c)).sum();
    let mut s = Statistics {
        width,
        height,
        bit_depth,
        mean: 0.0,
        stdev: 0.0,
        median: 0.0,
        mad: 0.0,
        min: 0,
        max: 0,
        min_count: 0,
        max_count: 0,
        histogram: Histogram::pack(hist),
    };
    if n == 0 {
        return s;
    }
    let h = hist;
    let sum: u64 = h
        .iter()
        .enumerate()
        .map(|(v, &c)| v as u64 * u64::from(c))
        .sum();
    let mean = sum as f64 / n as f64;
    let var = h
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c != 0)
        .map(|(v, &c)| {
            let d = v as f64 - mean;
            d * d * f64::from(c)
        })
        .sum::<f64>()
        / n as f64;
    let min = h.iter().position(|&c| c != 0).unwrap_or(0);
    let max = h.iter().rposition(|&c| c != 0).unwrap_or(0);
    let (lo, hi) = middle_pair(
        h.iter().enumerate().map(|(v, &c)| (v as u64, u64::from(c))),
        n,
    );
    let m2 = lo + hi; // twice the median, exact
    let mut dev: Vec<(u64, u64)> = h
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c != 0)
        .map(|(v, &c)| ((2 * v as u64).abs_diff(m2), u64::from(c)))
        .collect();
    dev.sort_unstable_by_key(|d| d.0);
    let (dlo, dhi) = middle_pair(dev.into_iter(), n);
    let (min_count, max_count) = (u64::from(h[min]), u64::from(h[max]));
    s.mean = mean;
    s.stdev = var.sqrt();
    s.median = m2 as f64 / 2.0;
    s.mad = (dlo + dhi) as f64 / 4.0;
    s.min = min as u16;
    s.max = max as u16;
    s.min_count = min_count;
    s.max_count = max_count;
    s
}

/// Compute statistics for a frame. `pixels.len()` is the pixel count used.
#[must_use]
pub fn statistics(pixels: &[u16], width: u32, height: u32, bit_depth: u8) -> Statistics {
    from_histogram(&histogram(pixels), width, height, bit_depth)
}

/// Re-bin the histogram into `bins` equal bins over `[0, 2^bit_depth)` (for `/stats?bins=`).
#[must_use]
pub fn histogram_bins(stats: &Statistics, bins: u32) -> Vec<u64> {
    let bins = bins.max(1) as usize;
    let range = 1u64 << stats.bit_depth.clamp(1, 16);
    let mut out = vec![0u64; bins];
    for (v, c) in stats.histogram.counts() {
        let b = ((u64::from(v) * bins as u64) / range).min(bins as u64 - 1);
        out[b as usize] += u64::from(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(n: usize, modulo: u32) -> Vec<u16> {
        let mut s = 12345u64;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((s >> 33) as u32 % modulo) as u16
            })
            .collect()
    }

    fn naive_median(v: &[f64]) -> f64 {
        let mut s = v.to_vec();
        s.sort_by(f64::total_cmp);
        let n = s.len();
        (s[(n - 1) / 2] + s[n / 2]) / 2.0
    }

    fn check(px: &[u16]) {
        let st = statistics(px, px.len() as u32, 1, 16);
        let f: Vec<f64> = px.iter().map(|&x| f64::from(x)).collect();
        let n = f.len() as f64;
        let mean = f.iter().sum::<f64>() / n;
        let sd = (f.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
        let med = naive_median(&f);
        let dev: Vec<f64> = f.iter().map(|x| (x - med).abs()).collect();
        let mad = naive_median(&dev);
        assert!((st.mean - mean).abs() < 1e-9);
        assert!((st.stdev - sd).abs() < 1e-9, "{} {}", st.stdev, sd);
        assert_eq!(st.median, med);
        assert_eq!(st.mad, mad);
        let mn = *px.iter().min().unwrap();
        let mx = *px.iter().max().unwrap();
        assert_eq!((st.min, st.max), (mn, mx));
        assert_eq!(st.min_count, px.iter().filter(|&&x| x == mn).count() as u64);
        assert_eq!(st.max_count, px.iter().filter(|&&x| x == mx).count() as u64);
    }

    #[test]
    fn matches_naive_reference() {
        check(&lcg(1_000_001, 65536)); // odd count
        check(&lcg(600_000, 4096)); // even count, many ties
        check(&[5, 5, 5, 5]);
        check(&[1, 2, 3, 4]);
        check(&[7]);
    }

    #[test]
    fn mad_is_unscaled() {
        let st = statistics(&[1, 2, 3, 4, 100], 5, 1, 16);
        assert_eq!(st.median, 3.0);
        assert_eq!(st.mad, 1.0); // |x-3| = 2,1,0,1,97 -> median 1
    }

    #[test]
    fn rebin_sums_to_count() {
        let px = lcg(100_000, 4096);
        let st = statistics(&px, 100_000, 1, 12);
        let b = histogram_bins(&st, 256);
        assert_eq!(b.len(), 256);
        assert_eq!(b.iter().sum::<u64>(), 100_000);
    }

    #[test]
    fn packed_histogram_is_exact_and_small() {
        let mut sparse = vec![0u16; 70_000];
        sparse.extend([1, 1, 3, 40_000, 65_535]);
        // A 12-bit camera scaled to 16 bits, and the worst case with every value.
        let camera: Vec<u16> = lcg(500_000, 4096).iter().map(|v| v * 16).collect();
        let all = lcg(1_000_001, 65536);
        for (pixels, most) in [(&sparse, 40), (&camera, 16_000), (&all, 80_000)] {
            let packed = statistics(pixels, pixels.len() as u32, 1, 16).histogram;
            let mut plain = histogram(pixels);
            for (value, count) in packed.counts() {
                assert_eq!(std::mem::take(&mut plain[usize::from(value)]), count);
            }
            assert!(plain.iter().all(|&count| count == 0));
            assert!(packed.packed_bytes() <= most, "{}", packed.packed_bytes());
        }
    }

    #[test]
    fn empty_is_zeroed() {
        let st = statistics(&[], 0, 0, 16);
        assert_eq!(st.median, 0.0);
    }
}
