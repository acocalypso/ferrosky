// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) .NET Foundation and Contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: dotnet-runtime@v8.0.0 src/libraries/System.Private.CoreLib/src/System/Random.Net5CompatImpl.cs
// Ported-From: dotnet-runtime@v8.0.0 src/libraries/System.Private.CoreLib/src/System/Random.cs

//! Seeded .NET `System.Random` (`Net5CompatSeedImpl`, Knuth's subtractive generator), ported
//! bit-exact so that the dither planner, the star-field renderer, the kinematic test mount and the
//! calibration tests reproduce the C# sequences. Only the seeded behaviour is faithful; the
//! unseeded constructor of .NET uses xoshiro and is not reproducible anyway, so
//! [`DotnetRandom::from_entropy`] seeds this generator from the system clock instead.

use std::sync::atomic::{AtomicU64, Ordering};

/// Knuth's `MSEED` (`Net5CompatSeedImpl.CompatPrng`).
const MSEED: i32 = 161_803_398;

/// Seeded .NET `System.Random` (`new Random(seed)`).
#[derive(Debug, Clone)]
pub struct DotnetRandom {
    seed_array: [i32; 56],
    inext: usize,
    inextp: usize,
}

impl DotnetRandom {
    /// `new Random(seed)`.
    #[must_use]
    pub fn new(seed: i32) -> Self {
        let mut seed_array = [0i32; 56];
        let subtraction = if seed == i32::MIN {
            i32::MAX
        } else {
            seed.abs()
        };
        let mut mj = MSEED - subtraction;
        seed_array[55] = mj;
        let mut mk = 1i32;
        let mut ii = 0usize;
        for _ in 1..55 {
            ii += 21;
            if ii >= 55 {
                ii -= 55;
            }
            seed_array[ii] = mk;
            mk = mj - mk;
            if mk < 0 {
                mk += i32::MAX;
            }
            mj = seed_array[ii];
        }
        for _ in 1..5 {
            for i in 1..56 {
                let mut n = i + 30;
                if n >= 55 {
                    n -= 55;
                }
                seed_array[i] = seed_array[i].wrapping_sub(seed_array[1 + n]);
                if seed_array[i] < 0 {
                    seed_array[i] += i32::MAX;
                }
            }
        }
        Self {
            seed_array,
            inext: 0,
            inextp: 21,
        }
    }

    /// A generator seeded from the system clock and a process-wide counter (stands in for the
    /// unseeded `new Random()`).
    #[must_use]
    pub fn from_entropy() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mixed = super::sim_random::hash::combine(&[
            nanos as u64,
            (nanos >> 64) as u64,
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ]);
        #[allow(clippy::cast_possible_wrap, reason = "any 32 bits make a seed")]
        Self::new((mixed >> 32) as i32)
    }

    /// `InternalSample`: the next value in `[0, i32::MAX)`.
    fn internal_sample(&mut self) -> i32 {
        let mut loc_inext = self.inext + 1;
        if loc_inext >= 56 {
            loc_inext = 1;
        }
        let mut loc_inextp = self.inextp + 1;
        if loc_inextp >= 56 {
            loc_inextp = 1;
        }
        let mut ret = self.seed_array[loc_inext].wrapping_sub(self.seed_array[loc_inextp]);
        if ret == i32::MAX {
            ret -= 1;
        }
        if ret < 0 {
            ret += i32::MAX;
        }
        self.seed_array[loc_inext] = ret;
        self.inext = loc_inext;
        self.inextp = loc_inextp;
        ret
    }

    /// `Sample`: uniform in `[0, 1)`.
    fn sample(&mut self) -> f64 {
        f64::from(self.internal_sample()) * (1.0 / f64::from(i32::MAX))
    }

    /// `GetSampleForLargeRange`.
    fn sample_for_large_range(&mut self) -> f64 {
        let mut result = self.internal_sample();
        let negative = self.internal_sample() % 2 == 0;
        if negative {
            result = -result;
        }
        let mut d = f64::from(result);
        d += f64::from(i32::MAX - 1);
        d /= 2.0 * f64::from(i32::MAX) - 1.0;
        d
    }

    /// `Next()`: a non-negative value below `i32::MAX`.
    #[allow(
        clippy::should_implement_trait,
        reason = "the .NET method name `Random.Next()`"
    )]
    pub fn next(&mut self) -> i32 {
        self.internal_sample()
    }

    /// `Next(maxValue)`: a value in `[0, max_value)`; 0 for `max_value == 0`.
    ///
    /// # Panics
    /// When `max_value` is negative (.NET `ArgumentOutOfRangeException`).
    pub fn next_max(&mut self, max_value: i32) -> i32 {
        assert!(max_value >= 0, "max_value {max_value} must be non-negative");
        (self.sample() * f64::from(max_value)) as i32
    }

    /// `Next(minValue, maxValue)`: a value in `[min_value, max_value)`; `min_value` when equal.
    ///
    /// # Panics
    /// When `min_value > max_value` (.NET `ArgumentOutOfRangeException`).
    pub fn next_range(&mut self, min_value: i32, max_value: i32) -> i32 {
        assert!(
            min_value <= max_value,
            "min_value {min_value} > max_value {max_value}"
        );
        let range = i64::from(max_value) - i64::from(min_value);
        if range <= i64::from(i32::MAX) {
            (self.sample() * range as f64) as i32 + min_value
        } else {
            ((self.sample_for_large_range() * range as f64) as i64 + i64::from(min_value)) as i32
        }
    }

    /// `NextDouble()`: uniform in `[0, 1)`.
    pub fn next_double(&mut self) -> f64 {
        self.sample()
    }

    /// `NextBytes(buffer)`: each byte is the low byte of a sample.
    pub fn next_bytes(&mut self, buffer: &mut [u8]) {
        for b in buffer {
            // C# `(byte)InternalSample()`: the low byte of a non-negative value.
            *b = self.internal_sample().to_le_bytes()[0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference values printed by .NET 8 (`new Random(seed)`, SDK 9.0.321 targeting net8.0) on the
    // owner's machine; see the T48 report.

    #[test]
    fn next_double_seed_5() {
        let mut r = DotnetRandom::new(5);
        let got: Vec<f64> = (0..10).map(|_| r.next_double()).collect();
        assert_eq!(
            got,
            [
                0.338_369_840_913_624_43,
                0.284_418_447_541_267_8,
                0.262_962_641_782_575_6,
                0.625_375_844_363_763_8,
                0.463_461_852_848_279_23,
                0.928_373_828_031_296_8,
                0.146_310_553_954_127_5,
                0.950_599_887_385_312_4,
                0.596_133_255_211_698_5,
                0.117_459_945_901_045_55,
            ]
        );
    }

    #[test]
    fn next_double_seed_2024() {
        let mut r = DotnetRandom::new(2024);
        let got: Vec<f64> = (0..10).map(|_| r.next_double()).collect();
        assert_eq!(
            got,
            [
                0.115_079_188_772_979_75,
                0.696_607_361_872_032,
                0.519_715_416_021_512_5,
                0.566_652_696_377_901_7,
                0.013_170_439_290_427_808,
                0.328_045_520_152_917_8,
                0.772_782_985_015_205_6,
                0.851_409_170_707_412_6,
                0.380_151_391_206_379_7,
                0.625_926_085_573_586_6,
            ]
        );
    }

    #[test]
    fn next_max_and_next() {
        let mut r = DotnetRandom::new(5);
        let got: Vec<i32> = (0..10).map(|_| r.next_max(100)).collect();
        assert_eq!(got, [33, 28, 26, 62, 46, 92, 14, 95, 59, 11]);
        let mut r = DotnetRandom::new(2024);
        let got: Vec<i32> = (0..10).map(|_| r.next_max(100)).collect();
        assert_eq!(got, [11, 69, 51, 56, 1, 32, 77, 85, 38, 62]);
        let mut r = DotnetRandom::new(5);
        let got: Vec<i32> = (0..5).map(|_| r.next()).collect();
        assert_eq!(
            got,
            [
                726_643_700,
                610_783_965,
                564_707_973,
                1_342_984_399,
                995_276_750
            ]
        );
        let mut r = DotnetRandom::new(2024);
        let got: Vec<i32> = (0..5).map(|_| r.next()).collect();
        assert_eq!(
            got,
            [
                247_130_676,
                1_495_952_918,
                1_116_080_357,
                1_216_877_399,
                28_283_303
            ]
        );
    }

    #[test]
    fn next_range_small_and_large() {
        let mut r = DotnetRandom::new(5);
        let got: Vec<i32> = (0..5).map(|_| r.next_range(60, 91)).collect();
        assert_eq!(got, [70, 68, 68, 79, 74]);
        let mut r = DotnetRandom::new(2024);
        let got: Vec<i32> = (0..5).map(|_| r.next_range(60, 91)).collect();
        assert_eq!(got, [63, 81, 76, 77, 60]);
        let mut r = DotnetRandom::new(5);
        let got: Vec<i32> = (0..5)
            .map(|_| r.next_range(-2_000_000_000, 2_000_000_000))
            .collect();
        assert_eq!(
            got,
            [
                676_739_681,
                525_925_283,
                -926_923_707,
                292_621_107,
                1_192_266_510
            ]
        );
        let mut r = DotnetRandom::new(2024);
        let got: Vec<i32> = (0..5)
            .map(|_| r.next_range(-2_000_000_000, 2_000_000_000))
            .collect();
        assert_eq!(
            got,
            [
                -230_158_379,
                1_039_430_831,
                -26_340_880,
                1_545_565_969,
                760_302_782
            ]
        );
        assert_eq!(DotnetRandom::new(1).next_range(7, 7), 7);
    }

    #[test]
    fn next_bytes_and_negative_seeds() {
        let mut b = [0u8; 8];
        DotnetRandom::new(5).next_bytes(&mut b);
        assert_eq!(b, [244, 221, 133, 207, 206, 30, 226, 209]);
        DotnetRandom::new(2024).next_bytes(&mut b);
        assert_eq!(b, [52, 22, 229, 87, 167, 70, 135, 199]);
        let mut r = DotnetRandom::new(i32::MIN);
        let got: Vec<i32> = (0..3).map(|_| r.next()).collect();
        assert_eq!(got, [1_559_595_546, 1_755_192_844, 1_649_316_172]);
        let mut r = DotnetRandom::new(-7);
        let got: Vec<i32> = (0..3).map(|_| r.next()).collect();
        assert_eq!(got, [822_959_691, 1_871_007_331, 1_419_354_884]);
    }

    #[test]
    fn from_entropy_is_usable() {
        let mut r = DotnetRandom::from_entropy();
        let d = r.next_double();
        assert!((0.0..1.0).contains(&d));
    }
}
