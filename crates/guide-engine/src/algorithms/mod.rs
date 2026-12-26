// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guide algorithms, backlash compensation and the per-axis corrector (port of
//! `NINA.GuideEngine/Algorithms`).
//!
//! File mapping: `i_guide_algorithm` = `IGuideAlgorithm.cs`, `i_backlash_compensation` =
//! `IBacklashCompensation.cs`, `identity`/`hysteresis`/`lowpass`/`lowpass2`/`resist_switch`/
//! `predictive` = `*Algorithm.cs`, `factory` = `GuideAlgorithmFactory.cs`, the others by name.
//! The modules marked M7 below are stubs until milestone M7.

pub mod axis_corrector;
pub mod backlash_compensation;
pub mod backlash_store;
pub mod dec_guide_mode_filter;
pub mod factory;
pub mod guide_algorithm_base;
pub mod hysteresis;
pub mod i_backlash_compensation;
pub mod i_guide_algorithm;
pub mod identity;
pub mod lowpass;
pub mod lowpass2;
pub mod min_move;
pub mod move_options;
pub mod pulse_limiter;
pub mod pulse_model_store;
pub mod resist_switch;

// M7.
pub mod dec_direction_policy;
pub mod dec_drift_estimator;
pub mod periodic_error;
pub mod periodic_error_store;
pub mod play_model_backlash;
pub mod play_model_store;
pub mod predictive;
pub mod pulse_model;
pub mod reversal_gate;

pub use backlash_compensation::BacklashState;
pub use guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
pub use i_backlash_compensation::{BacklashCompensation, BacklashModel};
pub use i_guide_algorithm::GuideAlgorithm;
pub use move_options::MoveOptions;
