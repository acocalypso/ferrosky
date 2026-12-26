// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2018 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stats/DescriptiveStats.cs (PHD2 src/guiding_stats.cpp a6c02722)

//! Port of `Stats/DescriptiveStats.cs`: running statistics with Knuth/Welford updates.

/// C++ `std::numeric_limits<double>::min()` is the smallest positive normal double, not the most
/// negative value (C# `DescriptiveStats.CppDoubleMin`).
pub(crate) const CPP_DOUBLE_MIN: f64 = 2.225_073_858_507_201_4E-308;

/// .NET `Math.Min(double, double)`: NaN propagates, and -0 is smaller than +0.
#[allow(clippy::float_cmp, reason = "exact .NET semantics")]
pub(crate) fn math_min(a: f64, b: f64) -> f64 {
    if a != b {
        if a.is_nan() || a < b { a } else { b }
    } else if a.is_sign_negative() {
        a
    } else {
        b
    }
}

/// .NET `Math.Max(double, double)`: NaN propagates, and +0 is larger than -0.
#[allow(clippy::float_cmp, reason = "exact .NET semantics")]
pub(crate) fn math_max(a: f64, b: f64) -> f64 {
    if a != b {
        if a.is_nan() || a > b { a } else { b }
    } else if b.is_sign_negative() {
        a
    } else {
        b
    }
}

/// Running (non-windowed) statistics using Knuth/Welford updates (PHD2 `DescriptiveStats`).
/// Values are not retained.
#[derive(Debug, Clone)]
pub struct DescriptiveStats {
    count: i32,
    running_s: f64,
    new_s: f64,
    running_mean: f64,
    new_mean: f64,
    min_value: f64,
    max_value: f64,
    last_value: f64,
    max_delta: f64,
}

impl Default for DescriptiveStats {
    fn default() -> Self {
        Self::new()
    }
}

impl DescriptiveStats {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        let mut s = Self {
            count: 0,
            running_s: 0.0,
            new_s: 0.0,
            running_mean: 0.0,
            new_mean: 0.0,
            min_value: 0.0,
            max_value: 0.0,
            last_value: 0.0,
            max_delta: 0.0,
        };
        s.clear_all();
        s
    }

    /// Adds a value and updates the running statistics.
    pub fn add_value(&mut self, val: f64) {
        self.count += 1;
        let count = f64::from(self.count);
        if self.count == 1 {
            self.running_mean = val;
            self.new_mean = val;
            self.min_value = val;
            self.max_value = val;
            self.max_delta = 0.0;
        } else {
            self.new_mean = self.running_mean + (val - self.running_mean) / count;
            self.new_s = self.running_s + (val - self.running_mean) * (val - self.new_mean);
            self.running_mean = self.new_mean;
            self.running_s = self.new_s;
            self.min_value = math_min(self.min_value, val);
            self.max_value = math_max(self.max_value, val);
            let new_delta = (val - self.last_value).abs();
            self.max_delta = math_max(self.max_delta, new_delta);
        }

        self.last_value = val;
    }

    /// Resets all statistics.
    pub fn clear_all(&mut self) {
        self.count = 0;
        self.running_s = 0.0;
        self.new_s = 0.0;
        self.running_mean = 0.0;
        self.new_mean = 0.0;
        self.last_value = 0.0;
        self.min_value = f64::MAX;
        self.max_value = CPP_DOUBLE_MIN;
        self.max_delta = 0.0;
    }

    /// Number of values.
    #[must_use]
    pub fn count(&self) -> i32 {
        self.count
    }

    /// The value most recently added (0 when empty).
    #[must_use]
    pub fn last_value(&self) -> f64 {
        self.last_value
    }

    /// Mean (0 when empty).
    #[must_use]
    pub fn mean(&self) -> f64 {
        if self.count > 0 {
            self.running_mean
        } else {
            0.0
        }
    }

    /// Sum (0 when empty).
    #[must_use]
    pub fn sum(&self) -> f64 {
        if self.count > 0 {
            self.running_mean * f64::from(self.count)
        } else {
            0.0
        }
    }

    /// Minimum (0 when empty).
    #[must_use]
    pub fn minimum(&self) -> f64 {
        if self.count > 0 { self.min_value } else { 0.0 }
    }

    /// Maximum (0 when empty).
    #[must_use]
    pub fn maximum(&self) -> f64 {
        if self.count > 0 { self.max_value } else { 0.0 }
    }

    /// Raw sum of squared deviations (PHD2 calls this "variance").
    #[must_use]
    pub fn variance(&self) -> f64 {
        if self.count > 1 { self.running_s } else { 0.0 }
    }

    /// Sample standard deviation (n-1).
    #[must_use]
    pub fn sigma(&self) -> f64 {
        if self.count > 0 {
            (self.running_s / f64::from(self.count - 1)).sqrt()
        } else {
            0.0
        }
    }

    /// Population standard deviation (n).
    #[must_use]
    pub fn population_sigma(&self) -> f64 {
        if self.count > 0 {
            (self.running_s / f64::from(self.count)).sqrt()
        } else {
            0.0
        }
    }

    /// Maximum absolute difference between consecutive values.
    #[must_use]
    pub fn max_delta(&self) -> f64 {
        if self.count > 1 { self.max_delta } else { 0.0 }
    }
}
