// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The guider and its support (port of `NINA.GuideEngine/Guiding`).
//!
//! File mapping: `events` = `GuiderEvents.cs`, `settings` = `GuiderSettings.cs`, `state` =
//! `GuiderState.cs`, `guide_errors` = `GuideErrors.cs`, `guider/` = `Guider.cs` and its partials
//! `Guider.*.cs`, the others by name.

pub mod cycle_timing;
pub mod dither_planner;
pub mod engine_faults;
pub mod events;
pub mod guide_errors;
pub mod guider;
pub mod safety;
pub mod settings;
pub mod settle_monitor;
pub mod state;

pub use cycle_timing::{CycleTimes, GuideTiming};
pub use dither_planner::DitherMode;
pub use events::{
    AlertEvent, CalibratingEvent, GuideStepEvent, GuiderEvent, StarInfo, StarLostEvent,
};
pub use guide_errors::{GuideErrorCatalog, GuideErrorCode, GuideErrorInfo, GuideErrorSeverity};
pub use guider::{EventHandler, Guider, SettleResult};
pub use safety::SafetySettings;
pub use settings::{AlgorithmSettings, BacklashSettings, GuiderSettings};
pub use settle_monitor::SettleParams;
pub use state::GuiderState;
