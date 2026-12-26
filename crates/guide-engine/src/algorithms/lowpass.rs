// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/LowpassAlgorithm.cs (PHD2 src/guide_algorithm_lowpass.cpp a6c02722)

//! Port of `Algorithms/LowpassAlgorithm.cs`: PHD2 Lowpass algorithm, the median of the last 10
//! inputs plus `slopeWeight` × linear-fit slope, limited to the input magnitude and zeroed
//! below min-move.

use std::any::Any;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;
use crate::stats::axis_stats::WindowedAxisStats;

/// PHD2 Lowpass algorithm.
#[derive(Debug, Clone)]
pub struct LowpassAlgorithm {
    axis_stats: WindowedAxisStats,
    min_move: f64,
    slope_weight: f64,
    time_base: i32,
}

impl LowpassAlgorithm {
    /// Default min-move, px.
    pub const DEFAULT_MIN_MOVE: f64 = 0.2;
    /// Default slope weight.
    pub const DEFAULT_SLOPE_WEIGHT: f64 = 5.0;
    /// History window size.
    pub const HISTORY_SIZE: i32 = 10;

    const NAMES: [&'static str; 2] = ["minMove", "slopeWeight"];

    /// A new algorithm with the PHD2 defaults.
    #[must_use]
    pub fn new() -> Self {
        let mut a = Self {
            axis_stats: WindowedAxisStats::new(0), // self-managed window
            min_move: 0.0,
            slope_weight: 0.0,
            time_base: 0,
        };
        a.restore_defaults();
        a.reset();
        a
    }

    /// The slope weight.
    #[must_use]
    pub fn slope_weight(&self) -> f64 {
        self.slope_weight
    }

    /// Returns true on error; invalid values fall back to the default.
    pub fn set_min_move_checked(&mut self, value: f64) -> bool {
        if value < 0.0 {
            self.min_move = Self::DEFAULT_MIN_MOVE;
            return true;
        }
        self.min_move = value;
        false
    }

    /// Returns true on error; invalid values fall back to the default.
    pub fn set_slope_weight(&mut self, value: f64) -> bool {
        if value < 0.0 {
            self.slope_weight = Self::DEFAULT_SLOPE_WEIGHT;
            return true;
        }
        self.slope_weight = value;
        false
    }
}

impl Default for LowpassAlgorithm {
    fn default() -> Self {
        Self::new()
    }
}

impl GuideAlgorithm for LowpassAlgorithm {
    crate::guide_algorithm_base_lifecycle!();

    fn name(&self) -> &'static str {
        "Lowpass"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::Lowpass
    }

    fn min_move(&self) -> f64 {
        self.min_move
    }

    fn set_min_move(&mut self, v: f64) {
        self.set_min_move_checked(v);
    }

    fn result(&mut self, input: f64) -> f64 {
        // Manual trimming of window (instead of auto-size) is done for full backward
        // compatibility with original algo
        self.axis_stats
            .add_guide_info(f64::from(self.time_base), input, 0.0);
        self.time_base += 1;
        let median = self.axis_stats.median();
        self.axis_stats.remove_oldest_entry();
        let slope = self.axis_stats.get_linear_fit_results().slope;
        let mut d_return = median + self.slope_weight * slope;

        if d_return.abs() > input.abs() {
            d_return = input;
        }

        if input.abs() < self.min_move {
            d_return = 0.0;
        }

        d_return
    }

    fn reset(&mut self) {
        self.axis_stats.clear_all();
        self.time_base = 0;

        // Needs to be zero-filled to start
        while self.axis_stats.count() < Self::HISTORY_SIZE {
            self.axis_stats
                .add_guide_info(f64::from(self.time_base), 0.0, 0.0);
            self.time_base += 1;
        }
    }

    fn param_names(&self) -> &[&'static str] {
        &Self::NAMES
    }

    fn try_get_param(&self, name: &str) -> Option<f64> {
        match name {
            "minMove" => Some(self.min_move),
            "slopeWeight" => Some(self.slope_weight),
            _ => None,
        }
    }

    fn try_set_param(&mut self, name: &str, v: f64) -> bool {
        let err = match name {
            "minMove" => self.set_min_move_checked(v),
            "slopeWeight" => self.set_slope_weight(v),
            _ => true,
        };
        !err
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl GuideAlgorithmBase for LowpassAlgorithm {
    fn settings_summary(&self) -> String {
        format!(
            "Slope weight = {:.3}, Minimum move = {:.3}",
            self.slope_weight, self.min_move
        )
    }

    fn restore_defaults(&mut self) {
        self.set_min_move_checked(Self::DEFAULT_MIN_MOVE);
        self.set_slope_weight(Self::DEFAULT_SLOPE_WEIGHT);
    }
}
