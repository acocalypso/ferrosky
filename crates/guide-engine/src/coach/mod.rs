// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guiding Coach (port of `NINA.GuideEngine/Coach`).
//!
//! File mapping: `models` = `CoachModels.cs`, `findings` = `CoachFindings.cs`, `hooks` =
//! `CoachHooks.cs`, `host` = the `ICoachHost` part of `CoachHost.cs`, `report_store` = the rest of
//! `CoachHost.cs`, `measurements` = `CoachMeasurements.cs`, `report_builder` =
//! `CoachReportBuilder.cs`, `settings_map` = `CoachSettingsMap.cs`, the others by name. T63 ports
//! the data types and contracts; T69 the analysis modules, T74 the session.
//!
//! The guider side of the coach (`Guider.Coach.cs` with `CombinedPositionMeter`, and
//! `CoachMountGate` of `Safety.cs`) lives in [`crate::guiding::guider::coach`]; its types are
//! re-exported here.

pub mod camera_check;
pub mod drift_analyzer;
pub mod findings;
pub mod guiding_coach;
pub mod hooks;
pub mod host;
pub mod live_hint_analyser;
pub mod measurements;
pub mod models;
pub mod mount_response;
pub mod report_builder;
pub mod report_store;
pub mod settings_map;

pub use guiding_coach::GuidingCoach;
pub use hooks::{CoachFrame, CoachFrameHook};
pub use host::CoachHost;
pub use models::{
    CoachCameraCheck, CoachCameraResult, CoachDrift, CoachFinding, CoachOptions, CoachPoint,
    CoachPulse, CoachReport, CoachResponse, CoachSample, CoachSettingChange, CoachStartResult,
    CoachStatus, CoachStepStatus, CoachTrial,
};

pub use crate::guiding::guider::coach::{
    CoachInterruptReason, CoachMountGate, CoachMountVerdict, CombinedPositionMeter,
};
pub use live_hint_analyser::LiveHintAnalyser;
