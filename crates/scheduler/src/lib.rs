// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Night scheduler: the project model, its validation, the persistent project store with its
//! append-only progress ledger, and frame grading. The crate is sans-IO apart from the store;
//! the decision planner ([`planner::decide`]) and the engine that drives it at runtime and in
//! the virtual-time preview ([`engine::Engine`], [`preview::preview`]).

pub mod engine;
pub mod example;
pub mod grading;
pub mod interval;
pub mod ledger;
pub mod model;
pub mod planner;
pub mod preview;
pub mod sky;
pub mod store;
pub mod validate;
pub mod wire;

pub use model::{
    Constraints, ExposureGoal, ExposureOrder, GradedMetrics, GradingRules, MeridianMode,
    MoonAvoidance, MoonRelax, Project, RuleWeights, SchedTarget, Twilight, TwilightLimit,
};
pub use validate::{MAX_PROJECTS, Violation};
