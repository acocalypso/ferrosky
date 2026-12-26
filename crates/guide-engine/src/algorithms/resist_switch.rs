// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/ResistSwitchAlgorithm.cs (PHD2 src/guide_algorithm_resistswitch.cpp a6c02722)

//! Port of `Algorithms/ResistSwitchAlgorithm.cs`: PHD2 `ResistSwitch` algorithm (default for Dec).
//! It resists switching the correction direction until the last 10 inputs make a compelling
//! case; an optional fast switch handles large excursions.
//!
//! Lifecycle as in PHD2: history is re-seeded with zeros and the current side cleared on reset,
//! which happens on stop, resume, dither and guiding re-enable. Settle-done is a no-op.

use std::any::Any;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;

/// PHD2 `ResistSwitch` algorithm.
#[derive(Debug, Clone)]
pub struct ResistSwitchAlgorithm {
    history: Vec<f64>,
    min_move: f64,
    aggression: f64,
    fast_switch_enabled: bool,
    current_side: i32,
}

fn sign(x: f64) -> i32 {
    if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    }
}

impl ResistSwitchAlgorithm {
    /// Default min-move, px.
    pub const DEFAULT_MIN_MOVE: f64 = 0.2;
    /// Default aggression fraction.
    pub const DEFAULT_AGGRESSION: f64 = 1.0;
    /// Default fast-switch setting.
    pub const DEFAULT_FAST_SWITCH: bool = true;
    /// Number of inputs in the history.
    pub const HISTORY_SIZE: usize = 10;

    const NAMES: [&'static str; 3] = ["minMove", "fastSwitch", "aggression"];

    /// A new algorithm with the PHD2 defaults.
    #[must_use]
    pub fn new() -> Self {
        let mut a = Self {
            history: Vec::with_capacity(Self::HISTORY_SIZE + 1),
            min_move: 0.0,
            aggression: 0.0,
            fast_switch_enabled: false,
            current_side: 0,
        };
        a.restore_defaults();
        a.reset();
        a
    }

    /// Aggression as a fraction 0..1.
    #[must_use]
    pub fn aggression(&self) -> f64 {
        self.aggression
    }

    /// True when the fast switch for large excursions is on.
    #[must_use]
    pub fn fast_switch_enabled(&self) -> bool {
        self.fast_switch_enabled
    }

    /// Sets the fast switch.
    pub fn set_fast_switch_enabled(&mut self, on: bool) {
        self.fast_switch_enabled = on;
    }

    /// Current correction side: -1, 0 (undecided) or +1.
    #[must_use]
    pub fn current_side(&self) -> i32 {
        self.current_side
    }

    /// Snapshot of the input history, oldest first.
    #[must_use]
    pub fn history(&self) -> Vec<f64> {
        self.history.clone()
    }

    /// Returns true on error; values <= 0 fall back to the default. Clears the current side.
    pub fn set_min_move_checked(&mut self, value: f64) -> bool {
        if value <= 0.0 {
            self.min_move = Self::DEFAULT_MIN_MOVE;
            return true;
        }
        self.min_move = value;
        self.current_side = 0;
        false
    }

    /// Returns true on error; values outside [0, 1] fall back to the default.
    pub fn set_aggression(&mut self, value: f64) -> bool {
        if value < 0.0 || value > 1.0 {
            self.aggression = Self::DEFAULT_AGGRESSION;
            return true;
        }
        self.aggression = value;
        false
    }

    /// Returns false where PHD2 throws (vetoes the move).
    fn evaluate(&mut self, input: f64) -> bool {
        let hist = Self::HISTORY_SIZE;
        if input.abs() < self.min_move {
            return false; // input < m_minMove
        }

        if self.fast_switch_enabled {
            let thresh = 3.0 * self.min_move;
            if sign(input) != self.current_side && input.abs() > thresh {
                // force switch
                self.current_side = 0;
                let mut i = 0;
                while i < hist - 3 {
                    self.history[i] = 0.0;
                    i += 1;
                }
                while i < hist {
                    self.history[i] = input;
                    i += 1;
                }
            }
        }

        let mut dec_history: i32 = 0;
        for &h in &self.history {
            if h.abs() > self.min_move {
                dec_history += sign(h);
            }
        }

        if self.current_side == 0 || self.current_side.signum() == -dec_history.signum() {
            if dec_history.abs() < 3 {
                return false; // not compelling enough
            }

            let mut oldest = 0.0;
            let mut newest = 0.0;

            for i in 0..3 {
                oldest += self.history[i];
                newest += self.history[self.history.len() - (i + 1)];
            }

            if newest.abs() <= oldest.abs() {
                return false; // Not getting worse
            }

            self.current_side = dec_history.signum();
        }

        if self.current_side != sign(input) {
            return false; // must have overshot -- vetoing move
        }

        true
    }
}

impl Default for ResistSwitchAlgorithm {
    fn default() -> Self {
        Self::new()
    }
}

impl GuideAlgorithm for ResistSwitchAlgorithm {
    crate::guide_algorithm_base_lifecycle!();

    fn name(&self) -> &'static str {
        "ResistSwitch"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::ResistSwitch
    }

    fn min_move(&self) -> f64 {
        self.min_move
    }

    fn set_min_move(&mut self, v: f64) {
        self.set_min_move_checked(v);
    }

    fn result(&mut self, input: f64) -> f64 {
        let mut rslt = input;

        self.history.push(input);
        self.history.remove(0);

        if !self.evaluate(input) {
            rslt = 0.0;
        }

        rslt *= self.aggression;
        rslt
    }

    fn reset(&mut self) {
        self.history.clear();
        while self.history.len() < Self::HISTORY_SIZE {
            self.history.push(0.0);
        }
        self.current_side = 0;
    }

    fn param_names(&self) -> &[&'static str] {
        &Self::NAMES
    }

    fn try_get_param(&self, name: &str) -> Option<f64> {
        match name {
            "minMove" => Some(self.min_move),
            "fastSwitch" => Some(if self.fast_switch_enabled { 1.0 } else { 0.0 }),
            "aggression" => Some(self.aggression),
            _ => None,
        }
    }

    fn try_set_param(&mut self, name: &str, v: f64) -> bool {
        let err = match name {
            "minMove" => self.set_min_move_checked(v),
            "fastSwitch" => {
                self.fast_switch_enabled = v != 0.0;
                false
            }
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

impl GuideAlgorithmBase for ResistSwitchAlgorithm {
    fn settings_summary(&self) -> String {
        format!(
            "Minimum move = {:.3} Aggression = {:.0}% FastSwitch = {}",
            self.min_move,
            self.aggression * 100.0,
            if self.fast_switch_enabled {
                "enabled"
            } else {
                "disabled"
            }
        )
    }

    fn restore_defaults(&mut self) {
        self.set_min_move_checked(Self::DEFAULT_MIN_MOVE);
        self.set_aggression(Self::DEFAULT_AGGRESSION);
        self.fast_switch_enabled = Self::DEFAULT_FAST_SWITCH;
    }
}
