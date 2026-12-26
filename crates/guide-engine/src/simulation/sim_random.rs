// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimRandom.cs

//! Random numbers of the simulator, ported bit-exact: [`SimRng`] (xoshiro256** seeded by
//! `SplitMix64`), counter-based [`hash`] deviates, [`PoissonTable`] and [`gaussian_table`].
//!
//! The seeded .NET `System.Random` used by the dither planner, the star-field renderer and several
//! tests is [`DotnetRandom`] (ported from dotnet/runtime, MIT; see `dotnet_random.rs`).

use std::sync::OnceLock;

pub use super::dotnet_random::DotnetRandom;

/// `1.0 / 2^53`: scales the top 53 bits of a `u64` to `[0, 1)`.
const INV_2_53: f64 = 1.0 / (1u64 << 53) as f64;

/// Small, fast, seedable PRNG (xoshiro256**) with a stable algorithm so simulator output is
/// identical across platforms.
#[derive(Debug, Clone)]
pub struct SimRng {
    s0: u64,
    s1: u64,
    s2: u64,
    s3: u64,
    spare_gaussian: f64,
    has_spare: bool,
}

impl SimRng {
    /// Seeds the state with four `SplitMix64` outputs of `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut x = seed;
        let s0 = split_mix(&mut x);
        let s1 = split_mix(&mut x);
        let s2 = split_mix(&mut x);
        let s3 = split_mix(&mut x);
        Self {
            s0,
            s1,
            s2,
            s3,
            spare_gaussian: 0.0,
            has_spare: false,
        }
    }

    /// Seeds from several keys combined by [`hash::combine`] (C# `SimRng(params ulong[] keys)`).
    #[must_use]
    pub fn from_keys(keys: &[u64]) -> Self {
        Self::new(hash::combine(keys))
    }

    /// Next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        let result = self.s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s1 << 17;
        self.s2 ^= self.s0;
        self.s3 ^= self.s1;
        self.s1 ^= self.s2;
        self.s0 ^= self.s3;
        self.s2 ^= t;
        self.s3 = self.s3.rotate_left(45);
        result
    }

    /// Uniform in `[0, 1)`.
    pub fn next_double(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * INV_2_53
    }

    /// Uniform in `(0, 1]`.
    pub fn next_double_non_zero(&mut self) -> f64 {
        ((self.next_u64() >> 11) + 1) as f64 * INV_2_53
    }

    /// Uniform in `[min, max)`.
    pub fn uniform(&mut self, min: f64, max: f64) -> f64 {
        min + (max - min) * self.next_double()
    }

    /// Standard normal deviate (Marsaglia polar method).
    pub fn next_gaussian(&mut self) -> f64 {
        if self.has_spare {
            self.has_spare = false;
            return self.spare_gaussian;
        }
        let (u, v, s) = loop {
            let u = 2.0 * self.next_double() - 1.0;
            let v = 2.0 * self.next_double() - 1.0;
            let s = u * u + v * v;
            if !(s >= 1.0 || s == 0.0) {
                break (u, v, s);
            }
        };
        let f = (-2.0 * s.ln() / s).sqrt();
        self.spare_gaussian = v * f;
        self.has_spare = true;
        u * f
    }

    /// Exponential deviate with the given mean.
    pub fn next_exponential(&mut self, mean: f64) -> f64 {
        -mean * self.next_double_non_zero().ln()
    }

    /// Poisson deviate; exact (Knuth) for small means, normal approximation from 30 up.
    pub fn next_poisson(&mut self, mean: f64) -> i32 {
        if mean <= 0.0 {
            return 0;
        }
        if mean >= 30.0 {
            // C# `Math.Max(0, (int)Math.Round(...))`: ties to even, saturating conversion.
            return ((mean + mean.sqrt() * self.next_gaussian()).round_ties_even() as i32).max(0);
        }
        let l = (-mean).exp();
        let mut p = 1.0;
        let mut k = 0;
        loop {
            k += 1;
            p *= self.next_double();
            if p <= l {
                break;
            }
        }
        k - 1
    }
}

fn split_mix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Counter-based hashing so random values can be looked up by (seed, stream, index) without
/// storing sequences (C# `Hash`).
pub mod hash {
    use super::INV_2_53;

    const SEED: u64 = 0x243F_6A88_85A3_08D3;

    /// `SplitMix64` finaliser of `z + golden ratio`.
    #[must_use]
    pub fn mix(z: u64) -> u64 {
        let mut z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Combines any number of keys (C# `Combine(params ulong[])`).
    #[must_use]
    pub fn combine(keys: &[u64]) -> u64 {
        let mut h = SEED;
        for &k in keys {
            h = mix(h ^ mix(k));
        }
        h
    }

    /// Combines three keys (C# `Combine(ulong, ulong, ulong)`; equal to [`combine`] of the three).
    #[must_use]
    pub fn combine3(a: u64, b: u64, c: u64) -> u64 {
        mix(mix(mix(SEED ^ mix(a)) ^ mix(b)) ^ mix(c))
    }

    /// Standard normal deviate addressed by key (Box-Muller on two hashed uniforms).
    #[must_use]
    pub fn gaussian(a: u64, b: u64, c: u64) -> f64 {
        let h1 = combine3(a, b, c);
        let h2 = mix(h1 ^ 0xD1B5_4A32_D192_ED03);
        let u1 = ((h1 >> 11) + 1) as f64 * INV_2_53;
        let u2 = (h2 >> 11) as f64 * INV_2_53;
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

/// `mean` outside `0 < mean < 700` (C# `ArgumentOutOfRangeException`).
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("mean {0} outside 0 < mean < 700 (e^-mean must not underflow)")]
pub struct PoissonMeanOutOfRange(pub f64);

/// Poisson deviates of one fixed mean by inversion of the cumulative distribution, for the sky
/// background of a frame.
///
/// Exact to double precision: the table sums the probabilities until the terms fall below 1e-17,
/// and what is left (the tail and the rounding, of order 1e-16) goes to its last value. O(1) per
/// deviate through a guide table (Chen and Asau 1974), where [`SimRng::next_poisson`] costs
/// O(mean).
#[derive(Debug, Clone)]
pub struct PoissonTable {
    mean: f64,
    cdf: Vec<f64>,
    guide: Vec<usize>,
}

impl PoissonTable {
    const GUIDE_BITS: u32 = 8;

    /// Builds the table for `0 < mean < 700`.
    pub fn new(mean: f64) -> Result<Self, PoissonMeanOutOfRange> {
        if !(mean > 0.0 && mean < 700.0) {
            return Err(PoissonMeanOutOfRange(mean));
        }
        let mut list = Vec::new();
        let mut p = (-mean).exp();
        let mut sum = p;
        list.push(sum);
        let mut k = 1i32;
        while f64::from(k) <= mean || p >= 1e-17 {
            p *= mean / f64::from(k);
            sum += p;
            list.push(sum);
            k += 1;
        }
        if let Some(last) = list.last_mut() {
            *last = 1.0;
        }
        let n = 1usize << Self::GUIDE_BITS;
        let mut guide = vec![0usize; n];
        let mut j = 0usize;
        for (i, g) in guide.iter_mut().enumerate() {
            let u = i as f64 / n as f64;
            while list[j] <= u {
                j += 1;
            }
            *g = j;
        }
        Ok(Self {
            mean,
            cdf: list,
            guide,
        })
    }

    /// The mean.
    #[must_use]
    pub fn mean(&self) -> f64 {
        self.mean
    }

    /// The largest value a deviate can take.
    #[must_use]
    pub fn max_value(&self) -> i32 {
        i32::try_from(self.cdf.len() - 1).unwrap_or(i32::MAX)
    }

    /// A deviate from 64 random bits (the top 53 form the uniform that is inverted).
    #[must_use]
    pub fn sample(&self, bits: u64) -> i32 {
        let u = (bits >> 11) as f64 * INV_2_53;
        #[allow(clippy::cast_possible_truncation, reason = "top 8 bits")]
        let mut k = self.guide[(bits >> (64 - Self::GUIDE_BITS)) as usize];
        while self.cdf[k] <= u {
            k += 1;
        }
        i32::try_from(k).unwrap_or(i32::MAX)
    }
}

/// Number of entries of [`gaussian_table`].
pub const GAUSSIAN_TABLE_SIZE: usize = 1 << 16;

/// Pre-computed table of standard normal deviates used for the per-pixel noise field (C#
/// `GaussianTable.Values`).
///
/// Indexing it with independent uniform 16-bit indices yields i.i.d. samples of a 65536-point
/// empirical normal distribution (exact mean 0, variance 1), which is statistically adequate for
/// sensor noise and much faster than generating a fresh deviate per pixel.
#[must_use]
pub fn gaussian_table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(build_gaussian_table)
}

fn build_gaussian_table() -> Vec<f32> {
    let mut rng = SimRng::new(0x5EED_6A55);
    let mut v = vec![0.0f64; GAUSSIAN_TABLE_SIZE];
    let mut sum = 0.0;
    for x in &mut v {
        *x = rng.next_gaussian();
        sum += *x;
    }
    let size = GAUSSIAN_TABLE_SIZE as f64;
    let mean = sum / size;
    let mut ss = 0.0;
    for x in &mut v {
        *x -= mean;
        ss += *x * *x;
    }
    let scale = 1.0 / (ss / size).sqrt();
    v.iter().map(|x| (x * scale) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference values printed by the C# SimRandom.cs (compiled with .NET 8), see the T48 report.

    #[test]
    fn xoshiro_matches_csharp() {
        let mut s = SimRng::new(42);
        let got: Vec<u64> = (0..5).map(|_| s.next_u64()).collect();
        assert_eq!(
            got,
            [
                1_546_998_764_402_558_742,
                6_990_951_692_964_543_102,
                12_544_586_762_248_559_009,
                17_057_574_109_182_124_193,
                18_295_552_978_065_317_476
            ]
        );
        let mut s = SimRng::new(42);
        let d: Vec<f64> = (0..3).map(|_| s.next_double()).collect();
        assert_eq!(
            d,
            [
                0.083_862_971_059_882_16,
                0.378_980_250_662_668_6,
                0.680_043_411_028_139_4
            ]
        );
        let mut s = SimRng::from_keys(&[1, 2, 3]);
        assert_eq!(s.next_u64(), 11_467_411_546_100_282_742);
        assert_eq!(s.next_u64(), 10_861_896_611_855_839_285);
    }

    #[test]
    fn gaussian_poisson_exponential_match_csharp() {
        let mut s = SimRng::new(42);
        let g: Vec<f64> = (0..4).map(|_| s.next_gaussian()).collect();
        assert_eq!(
            g,
            [
                -0.726_219_138_244_785_7,
                -0.211_196_918_231_959_85,
                0.221_622_701_503_593_3,
                0.522_771_687_756_014_6
            ]
        );
        let mut s = SimRng::new(42);
        let p: Vec<i32> = (0..5).map(|_| s.next_poisson(4.5)).collect();
        assert_eq!(p, [6, 9, 4, 6, 8]);
        let p: Vec<i32> = (0..3).map(|_| s.next_poisson(100.0)).collect();
        assert_eq!(p, [100, 105, 103]);
        let e: Vec<f64> = (0..2).map(|_| s.next_exponential(2.0)).collect();
        assert_eq!(e, [0.437_370_063_921_435_35, 0.401_304_843_693_436_9]);
        assert_eq!(s.next_poisson(0.0), 0);
    }

    #[test]
    fn hash_matches_csharp() {
        assert_eq!(hash::combine3(1, 2, 3), 16_299_856_255_350_999_488);
        assert_eq!(hash::combine(&[1, 2, 3]), 16_299_856_255_350_999_488);
        assert_eq!(hash::combine(&[7]), 15_625_679_138_425_810_868);
        assert_eq!(hash::mix(0), 16_294_208_416_658_607_535);
        assert_eq!(hash::gaussian(1, 2, 3), 0.363_472_695_111_201_95);
        assert_eq!(hash::gaussian(9, 8, 7), -2.017_579_506_096_716_5);
    }

    #[test]
    fn poisson_table_matches_csharp() {
        let t = PoissonTable::new(12.5).unwrap();
        assert_eq!(t.max_value(), 54);
        let s: Vec<i32> = [
            0u64,
            1 << 63,
            u64::MAX,
            0x1234_5678_9ABC_DEF0,
            0xFEDC_BA98_7654_3210,
        ]
        .iter()
        .map(|&b| t.sample(b))
        .collect();
        assert_eq!(s, [0, 12, 50, 8, 23]);
        assert!(PoissonTable::new(0.0).is_err());
        assert!(PoissonTable::new(700.0).is_err());
        assert!(PoissonTable::new(f64::NAN).is_err());
    }

    #[test]
    fn gaussian_table_matches_csharp() {
        let t = gaussian_table();
        assert_eq!(t.len(), GAUSSIAN_TABLE_SIZE);
        assert_eq!(
            &t[..4],
            &[0.838_602_2_f32, -0.886_462_2, 0.586_814_1, -0.130_669_58]
        );
        assert_eq!(t[65535], 0.748_528_84_f32);
    }
}
