// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2018 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/MultiStar/RunningStats.cs (PHD2 src/guiding_stats.cpp a6c02722)

//! Running mean / sample standard deviation (Welford), the subset of PHD2 `DescriptiveStats` used
//! by the multi-star logic. Kept local to the multi-star code on purpose.

/// Running mean and sample standard deviation.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunningStats {
    running_mean: f64,
    running_s: f64,
    count: i32,
}

impl RunningStats {
    /// An empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of values.
    #[must_use]
    pub fn count(&self) -> i32 {
        self.count
    }

    /// Mean of the values.
    #[must_use]
    pub fn mean(&self) -> f64 {
        self.running_mean
    }

    /// Adds a value.
    pub fn add_value(&mut self, val: f64) {
        self.count += 1;
        if self.count == 1 {
            self.running_mean = val;
        } else {
            let new_mean = self.running_mean + (val - self.running_mean) / f64::from(self.count);
            let new_s = self.running_s + (val - self.running_mean) * (val - new_mean);
            self.running_mean = new_mean;
            self.running_s = new_s;
        }
    }

    /// Sample standard deviation (PHD2 `GetSigma`; NaN-free only for count >= 2).
    #[must_use]
    pub fn sigma(&self) -> f64 {
        if self.count > 0 {
            (self.running_s / f64::from(self.count - 1)).sqrt()
        } else {
            0.0
        }
    }

    /// Clears the accumulator.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
