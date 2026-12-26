// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2018 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stats/Filters.cs (PHD2 src/guiding_stats.cpp a6c02722)

//! Port of `Stats/Filters.cs`: single-pole high-pass and low-pass filters.

use super::descriptive_stats::math_max;

/// Single-pole high-pass filter on a sample stream (PHD2 `HighPassFilter`).
#[derive(Debug, Clone)]
pub struct HighPassFilter {
    alpha_cutoff: f64,
    count: f64,
    prev_val: f64,
    hpf_result: f64,
}

impl Default for HighPassFilter {
    /// A pass-through filter (alpha 1), like PHD2's default constructor.
    fn default() -> Self {
        Self {
            alpha_cutoff: 1.0,
            count: 0.0,
            prev_val: 0.0,
            hpf_result: 0.0,
        }
    }
}

impl HighPassFilter {
    /// `cutoff_period` has the same unit as `sample_period` (typically seconds); sample periods
    /// below 1 are treated as 1 (PHD2 behaviour).
    #[must_use]
    pub fn new(cutoff_period: f64, sample_period: f64) -> Self {
        let mut f = Self {
            alpha_cutoff: cutoff_period / (cutoff_period + math_max(1.0, sample_period)),
            ..Self::default()
        };
        f.reset();
        f
    }

    /// Adds a sample and returns the filtered value.
    pub fn add_value(&mut self, new_val: f64) -> f64 {
        #[allow(clippy::float_cmp, reason = "count is a whole number")]
        if self.count == 0.0 {
            self.hpf_result = new_val;
        } else {
            self.hpf_result = self.alpha_cutoff * (self.hpf_result + new_val - self.prev_val);
        }

        self.prev_val = new_val;
        self.count += 1.0;
        self.hpf_result
    }

    /// The latest filtered value.
    #[must_use]
    pub fn current_value(&self) -> f64 {
        self.hpf_result
    }

    /// Forgets all samples.
    pub fn reset(&mut self) {
        self.count = 0.0;
        self.prev_val = 0.0;
        self.hpf_result = 0.0;
    }
}

/// Single-pole low-pass filter on a sample stream (PHD2 `LowPassFilter`).
#[derive(Debug, Clone)]
pub struct LowPassFilter {
    alpha_cutoff: f64,
    count: f64,
    lpf_result: f64,
}

impl Default for LowPassFilter {
    /// A pass-through filter (alpha 1), like PHD2's default constructor.
    fn default() -> Self {
        Self {
            alpha_cutoff: 1.0,
            count: 0.0,
            lpf_result: 0.0,
        }
    }
}

impl LowPassFilter {
    /// `cutoff_period` has the same unit as `sample_period`; sample periods below 1 are treated
    /// as 1 (PHD2 behaviour).
    #[must_use]
    pub fn new(cutoff_period: f64, sample_period: f64) -> Self {
        let mut f = Self {
            alpha_cutoff: 1.0 - (cutoff_period / (cutoff_period + math_max(1.0, sample_period))),
            ..Self::default()
        };
        f.reset();
        f
    }

    /// Adds a sample and returns the filtered value.
    pub fn add_value(&mut self, new_val: f64) -> f64 {
        #[allow(clippy::float_cmp, reason = "count is a whole number")]
        if self.count == 0.0 {
            self.lpf_result = new_val;
        } else {
            self.lpf_result += self.alpha_cutoff * (new_val - self.lpf_result);
        }

        self.count += 1.0;
        self.lpf_result
    }

    /// The latest filtered value.
    #[must_use]
    pub fn current_value(&self) -> f64 {
        self.lpf_result
    }

    /// Forgets all samples.
    pub fn reset(&mut self) {
        self.count = 0.0;
        self.lpf_result = 0.0;
    }
}
