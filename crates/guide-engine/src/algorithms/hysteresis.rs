// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/HysteresisAlgorithm.cs (PHD2 src/guide_algorithm_hysteresis.cpp a6c02722)

//! Port of `Algorithms/HysteresisAlgorithm.cs`: PHD2 Hysteresis algorithm,
//! `out = ((1-h)·in + h·lastOut)·aggression`, zeroed when `|in| < minMove`; the last output is
//! remembered even when zeroed.

use std::any::Any;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;

/// PHD2 Hysteresis algorithm.
#[derive(Debug, Clone)]
pub struct HysteresisAlgorithm {
    min_move: f64,
    hysteresis: f64,
    aggression: f64,
    last_move: f64,
}

impl HysteresisAlgorithm {
    /// Default min-move, px.
    pub const DEFAULT_MIN_MOVE: f64 = 0.2;
    /// Default hysteresis fraction.
    pub const DEFAULT_HYSTERESIS: f64 = 0.1;
    /// Default aggression fraction.
    pub const DEFAULT_AGGRESSION: f64 = 0.7;
    /// Largest aggression.
    pub const MAX_AGGRESSION: f64 = 2.0;
    /// Largest hysteresis.
    pub const MAX_HYSTERESIS: f64 = 0.99;

    const NAMES: [&'static str; 3] = ["minMove", "hysteresis", "aggression"];

    /// A new algorithm with the PHD2 defaults.
    #[must_use]
    pub fn new() -> Self {
        let mut a = Self {
            min_move: 0.0,
            hysteresis: 0.0,
            aggression: 0.0,
            last_move: 0.0,
        };
        a.restore_defaults();
        a.reset();
        a
    }

    /// Hysteresis as a fraction 0..0.99.
    #[must_use]
    pub fn hysteresis(&self) -> f64 {
        self.hysteresis
    }

    /// Aggression as a fraction 0..2.
    #[must_use]
    pub fn aggression(&self) -> f64 {
        self.aggression
    }

    /// Returns true on error (PHD2 convention); invalid values fall back to the default.
    pub fn set_min_move_checked(&mut self, value: f64) -> bool {
        if value < 0.0 {
            self.min_move = Self::DEFAULT_MIN_MOVE;
            return true;
        }
        self.min_move = value;
        false
    }

    /// Returns true on error; out-of-range values are clipped to [0, 0.99].
    pub fn set_hysteresis(&mut self, value: f64) -> bool {
        if value < 0.0 || value > Self::MAX_HYSTERESIS {
            // Math.Clamp
            self.hysteresis = value.clamp(0.0, Self::MAX_HYSTERESIS);
            return true;
        }
        self.hysteresis = value;
        false
    }

    /// Returns true on error; invalid values fall back to the default. Always clears the last
    /// move.
    pub fn set_aggression(&mut self, value: f64) -> bool {
        let mut error = false;
        if value < 0.0 || value > Self::MAX_AGGRESSION {
            error = true;
            self.aggression = Self::DEFAULT_AGGRESSION;
        } else {
            self.aggression = value;
        }
        self.last_move = 0.0;
        error
    }
}

impl Default for HysteresisAlgorithm {
    fn default() -> Self {
        Self::new()
    }
}

impl GuideAlgorithm for HysteresisAlgorithm {
    crate::guide_algorithm_base_lifecycle!();

    fn name(&self) -> &'static str {
        "Hysteresis"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::Hysteresis
    }

    fn min_move(&self) -> f64 {
        self.min_move
    }

    fn set_min_move(&mut self, v: f64) {
        self.set_min_move_checked(v);
    }

    fn result(&mut self, input: f64) -> f64 {
        let mut d_return = (1.0 - self.hysteresis) * input + self.hysteresis * self.last_move;

        d_return *= self.aggression;

        if input.abs() < self.min_move {
            d_return = 0.0;
        }

        self.last_move = d_return;
        d_return
    }

    fn reset(&mut self) {
        self.last_move = 0.0;
    }

    fn param_names(&self) -> &[&'static str] {
        &Self::NAMES
    }

    fn try_get_param(&self, name: &str) -> Option<f64> {
        match name {
            "minMove" => Some(self.min_move),
            "hysteresis" => Some(self.hysteresis),
            "aggression" => Some(self.aggression),
            _ => None,
        }
    }

    fn try_set_param(&mut self, name: &str, v: f64) -> bool {
        let err = match name {
            "minMove" => self.set_min_move_checked(v),
            "hysteresis" => self.set_hysteresis(v),
            "aggression" => self.set_aggression(v),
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

impl GuideAlgorithmBase for HysteresisAlgorithm {
    fn settings_summary(&self) -> String {
        format!(
            "Hysteresis = {:.3}, Aggression = {:.3}, Minimum move = {:.3}",
            self.hysteresis, self.aggression, self.min_move
        )
    }

    fn restore_defaults(&mut self) {
        self.set_min_move_checked(Self::DEFAULT_MIN_MOVE);
        self.set_hysteresis(Self::DEFAULT_HYSTERESIS);
        self.set_aggression(Self::DEFAULT_AGGRESSION);
    }
}
