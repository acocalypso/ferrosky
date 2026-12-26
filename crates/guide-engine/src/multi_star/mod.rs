// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Multi-star tracking (port of `NINA.GuideEngine/MultiStar`). `types` is `MultiStarTypes.cs`.

pub mod distance_checker;
pub mod measurement_uncertainty;
pub mod multi_star_tracker;
pub mod running_stats;
pub mod types;

pub use types::{
    AutoSelectResult, BoundingBoxState, MultiStarFrameResult, MultiStarOptions,
    SecondaryRefreshResult, StarSelectionError, StarSelectionResult, StarSnapshot, TrackedStarInfo,
    TrackedStarStatus, TrackerOutcome, TrackerState,
};
