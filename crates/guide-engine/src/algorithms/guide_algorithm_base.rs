// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2013-2016 Andy Galasso
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/GuideAlgorithmBase.cs (PHD2 src/guide_algorithm.cpp a6c02722)

//! Guide algorithm kinds and the base behaviour of the PHD2 algorithm ports.
//!
//! The C# abstract class `GuideAlgorithmBase` maps to the [`GuideAlgorithmBase`] trait (the
//! members the interface does not have) plus the [`guide_algorithm_base_lifecycle!`] macro, which
//! a PHD2 port expands inside its `impl GuideAlgorithm` block to get the base-class lifecycle
//! defaults instead of the interface ones:
//!
//! ```ignore
//! impl GuideAlgorithm for HysteresisAlgorithm {
//!     crate::guide_algorithm_base_lifecycle!();
//!     // name, kind, min_move, result, reset, params, as_any ...
//! }
//! ```
//!
//! [`guide_algorithm_base_lifecycle!`]: crate::guide_algorithm_base_lifecycle

use serde::{Deserialize, Serialize};

use super::i_guide_algorithm::GuideAlgorithm;

/// Guide algorithm kinds, numbered like PHD2's `GUIDE_ALGORITHM` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(i32)]
pub enum GuideAlgorithmKind {
    /// No algorithm (PHD2 `GUIDE_ALGORITHM_NONE`).
    None = -1,
    /// Identity (C# `default(GuideAlgorithmKind)`).
    #[default]
    Identity = 0,
    /// Hysteresis.
    Hysteresis = 1,
    /// Lowpass.
    Lowpass = 2,
    /// Lowpass2.
    Lowpass2 = 3,
    /// Resist switch.
    ResistSwitch = 4,
    /// PHD2 predictive PEC (Gaussian process); not ported.
    GaussianProcess = 5,
    /// PHD2 z-filter; not ported.
    ZFilter = 6,
    /// Model-based (Kalman) algorithm of this engine (`PredictiveAlgorithm`, M7); not a PHD2
    /// kind.
    Predictive = 100,
}

impl GuideAlgorithmKind {
    /// The C# enum name (`ToString()`).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Identity => "Identity",
            Self::Hysteresis => "Hysteresis",
            Self::Lowpass => "Lowpass",
            Self::Lowpass2 => "Lowpass2",
            Self::ResistSwitch => "ResistSwitch",
            Self::GaussianProcess => "GaussianProcess",
            Self::ZFilter => "ZFilter",
            Self::Predictive => "Predictive",
        }
    }

    /// The kind with the given numeric value.
    #[must_use]
    pub fn from_i32(v: i32) -> Option<Self> {
        Some(match v {
            -1 => Self::None,
            0 => Self::Identity,
            1 => Self::Hysteresis,
            2 => Self::Lowpass,
            3 => Self::Lowpass2,
            4 => Self::ResistSwitch,
            5 => Self::GaussianProcess,
            6 => Self::ZFilter,
            100 => Self::Predictive,
            _ => return None,
        })
    }
}

/// Members of the C# base class of the PHD2 algorithm ports that the interface lacks.
///
/// Lifecycle notifications default to PHD2's `GuideAlgorithm` base behaviour, which differs from
/// the interface defaults: started = no-op, stopped/resumed/dithered/enabled = reset. The C#
/// base-class members `GuidingEnabled`/`GuidingDisabled` live on [`GuideAlgorithm`] (their
/// defaults are the base behaviour), so the axis corrector can call them on any algorithm. Expand
/// [`guide_algorithm_base_lifecycle!`](crate::guide_algorithm_base_lifecycle) in the
/// `impl GuideAlgorithm` block to get them.
pub trait GuideAlgorithmBase: GuideAlgorithm {
    /// True when the algorithm has a min-move parameter (`min_move() >= 0`).
    fn has_min_move(&self) -> bool {
        self.min_move() >= 0.0
    }

    /// Loggable settings summary (PHD2 `GetSettingsSummary`).
    fn settings_summary(&self) -> String {
        String::new()
    }

    /// Restores all parameters to their defaults and, for algorithms with a min-move, applies
    /// `smart_min_move` (PHD2 `ResetParams`).
    fn reset_params(&mut self, smart_min_move: f64) {
        self.restore_defaults();
        if self.has_min_move() {
            self.set_min_move(smart_min_move);
        }
    }

    /// Restores parameter defaults (the equivalent of deleting the PHD2 profile group).
    fn restore_defaults(&mut self);
}

/// Expands to the C# `GuideAlgorithmBase` lifecycle overrides inside an `impl GuideAlgorithm`
/// block: `guiding_started` no-op, `guiding_resumed` and `guiding_dithered` reset. (`stopped`,
/// `paused`, `dither_settle_done`, `direct_move_applied` and `deduce_result` equal the trait
/// defaults.)
#[macro_export]
macro_rules! guide_algorithm_base_lifecycle {
    () => {
        fn guiding_started(&mut self) {}

        fn guiding_resumed(&mut self) {
            self.reset();
        }

        fn guiding_dithered(&mut self, _amount: f64) {
            self.reset();
        }
    };
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use super::*;

    #[derive(Default)]
    struct Probe {
        resets: i32,
        min_move: f64,
        defaults_restored: bool,
    }

    impl GuideAlgorithm for Probe {
        crate::guide_algorithm_base_lifecycle!();

        fn name(&self) -> &'static str {
            "Probe"
        }
        fn kind(&self) -> GuideAlgorithmKind {
            GuideAlgorithmKind::Identity
        }
        fn min_move(&self) -> f64 {
            self.min_move
        }
        fn set_min_move(&mut self, v: f64) {
            self.min_move = v;
        }
        fn result(&mut self, input: f64) -> f64 {
            input
        }
        fn reset(&mut self) {
            self.resets += 1;
        }
        fn param_names(&self) -> &[&'static str] {
            &[]
        }
        fn try_get_param(&self, _name: &str) -> Option<f64> {
            None
        }
        fn try_set_param(&mut self, _name: &str, _v: f64) -> bool {
            false
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    impl GuideAlgorithmBase for Probe {
        fn restore_defaults(&mut self) {
            self.defaults_restored = true;
        }
    }

    #[test]
    fn base_lifecycle_differs_from_interface() {
        let mut p = Probe::default();
        p.guiding_started();
        assert_eq!(p.resets, 0);
        p.guiding_resumed();
        p.guiding_dithered(1.0);
        p.guiding_stopped();
        p.guiding_enabled();
        assert_eq!(p.resets, 4);
        p.reset_params(0.3);
        assert!(p.defaults_restored);
        assert!((p.min_move - 0.3).abs() < f64::EPSILON);
        assert_eq!(GuideAlgorithmKind::Predictive as i32, 100);
        assert_eq!(
            GuideAlgorithmKind::from_i32(-1),
            Some(GuideAlgorithmKind::None)
        );
        let boxed: Box<dyn GuideAlgorithm> = Box::new(Probe::default());
        assert!(boxed.as_any().downcast_ref::<Probe>().is_some());
    }
}
