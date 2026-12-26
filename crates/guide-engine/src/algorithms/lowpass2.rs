// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/Lowpass2Algorithm.cs (PHD2 src/guide_algorithm_lowpass2.cpp a6c02722)

//! Port of `Algorithms/Lowpass2Algorithm.cs`: PHD2 Lowpass2 algorithm, a linear fit over an
//! auto-trimmed 10-sample window, `out = slope · n · aggressiveness`, with outlier and
//! reject-driven history resets.

use std::any::Any;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;
use crate::stats::axis_stats::WindowedAxisStats;

/// PHD2 Lowpass2 algorithm.
#[derive(Debug, Clone)]
pub struct Lowpass2Algorithm {
    axis_stats: WindowedAxisStats,
    aggressiveness: f64,
    min_move: f64,
    rejects: i32,
    time_base: i32,
}

impl Lowpass2Algorithm {
    /// Default min-move, px.
    pub const DEFAULT_MIN_MOVE: f64 = 0.2;
    /// Default aggressiveness in percent.
    pub const DEFAULT_AGGRESSIVENESS: f64 = 80.0;
    /// History window size.
    pub const HISTORY_SIZE: i32 = 10;

    const NAMES: [&'static str; 2] = ["minMove", "aggressiveness"];

    /// A new algorithm with the PHD2 defaults.
    #[must_use]
    pub fn new() -> Self {
        let mut a = Self {
            axis_stats: WindowedAxisStats::new(Self::HISTORY_SIZE), // auto-windowed
            aggressiveness: 0.0,
            min_move: 0.0,
            rejects: 0,
            time_base: 0,
        };
        a.restore_defaults();
        a.reset();
        a
    }

    /// Aggressiveness in percent (PHD2 UI range 0..100).
    #[must_use]
    pub fn aggressiveness(&self) -> f64 {
        self.aggressiveness
    }

    /// Number of samples currently in the history window.
    #[must_use]
    pub fn history_count(&self) -> i32 {
        self.axis_stats.count()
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

    /// Sets aggressiveness in percent. Returns true on error; like PHD2, a negative value
    /// leaves the current aggressiveness unchanged.
    pub fn set_aggressiveness(&mut self, value: f64) -> bool {
        if value < 0.0 {
            return true;
        }
        self.aggressiveness = value;
        false
    }
}

impl Default for Lowpass2Algorithm {
    fn default() -> Self {
        Self::new()
    }
}

impl GuideAlgorithm for Lowpass2Algorithm {
    crate::guide_algorithm_base_lifecycle!();

    fn name(&self) -> &'static str {
        "Lowpass2"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::Lowpass2
    }

    fn min_move(&self) -> f64 {
        self.min_move
    }

    fn set_min_move(&mut self, v: f64) {
        self.set_min_move_checked(v);
    }

    fn result(&mut self, input: f64) -> f64 {
        // AxisStats instance is auto-windowed
        self.axis_stats
            .add_guide_info(f64::from(self.time_base), input, 0.0);
        self.time_base += 1;
        let numpts = self.axis_stats.count();
        let mut d_return;
        let attenuation = self.aggressiveness / 100.0;

        if numpts < 4 {
            d_return = input * attenuation; // Don't fall behind while we're figuring things out
        } else if input.abs() > 4.0 * self.min_move {
            // Outlier deflection - dump the history
            d_return = input * attenuation;
            self.reset();
        } else {
            let new_slope = self.axis_stats.get_linear_fit_results().slope;
            d_return = new_slope * f64::from(numpts) * attenuation;

            // Don't return a result that will push the star further in the wrong direction
            if input * d_return < 0.0 {
                d_return = 0.0;
            }
        }

        if d_return.abs() > input.abs() {
            // Keep guide pulses below magnitude of last deflection
            d_return = input * attenuation;
            self.rejects += 1;
            if self.rejects > 3 {
                // 3-in-a-row, our slope is not useful
                self.reset();
            }
        } else {
            self.rejects = 0;
        }

        if input.abs() < self.min_move {
            d_return = 0.0;
        }

        d_return
    }

    fn reset(&mut self) {
        self.axis_stats.clear_all();
        self.time_base = 0;
        self.rejects = 0;
    }

    fn param_names(&self) -> &[&'static str] {
        &Self::NAMES
    }

    fn try_get_param(&self, name: &str) -> Option<f64> {
        match name {
            "minMove" => Some(self.min_move),
            "aggressiveness" => Some(self.aggressiveness),
            _ => None,
        }
    }

    fn try_set_param(&mut self, name: &str, v: f64) -> bool {
        let err = match name {
            "minMove" => self.set_min_move_checked(v),
            "aggressiveness" => self.set_aggressiveness(v),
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

impl GuideAlgorithmBase for Lowpass2Algorithm {
    fn settings_summary(&self) -> String {
        format!(
            "Aggressiveness = {:.3}, Minimum move = {:.3}",
            self.aggressiveness, self.min_move
        )
    }

    fn restore_defaults(&mut self) {
        self.set_min_move_checked(Self::DEFAULT_MIN_MOVE);
        self.set_aggressiveness(Self::DEFAULT_AGGRESSIVENESS);
    }
}
