// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachHost.cs (ICoachHost)

//! What the Guiding Coach needs from its host (C# `ICoachHost`).
//!
//! The rest of `CoachHost.cs` (`FileCoachReportStore`, `SimpleCoachHost`) is ported by T69 into
//! [`report_store`](super::report_store).

use super::models::{CoachReport, CoachSettingChange};
use crate::core::directions::PierSide;
use crate::core::hardware::GainRange;
use crate::guiding::settle_monitor::SettleParams;

/// What the Guiding Coach needs from its host. Methods with defaults are optional.
pub trait CoachHost: Send + Sync {
    /// Imaging camera scale (arcsec/px) from the profile; `None` when unknown (the grade then
    /// uses arcsec).
    fn imaging_scale(&self) -> Option<f64>;

    /// Profile name for the report.
    fn profile_name(&self) -> Option<String>;

    /// Current value of a plugin setting (invariant culture) for
    /// [`CoachSettingChange::current_value`]; `None` = derive from the engine settings.
    fn setting_value(&self, name: &str) -> Option<String>;

    /// Applies and persists setting changes (`apply_actions`).
    ///
    /// # Errors
    /// The rejection reason when the host rejects the changes.
    fn apply_settings(&self, changes: &[CoachSettingChange]) -> Result<(), String>;

    /// Stores a completed report (same [`CoachReport::id`] = replace, e.g. after applying
    /// actions).
    fn save_report(&self, r: &CoachReport);

    /// Stored reports of the active profile, newest first.
    fn load_reports(&self, max: usize) -> Vec<CoachReport>;

    /// Declination override (degrees); `None` = from the mount state.
    fn declination_deg(&self) -> Option<f64> {
        None
    }

    /// Pier side override; `None` = from the mount state.
    fn pier_side(&self) -> Option<PierSide> {
        None
    }

    /// Camera gain range; `None` = the camera's own range if it reports one.
    fn gain_range(&self) -> Option<GainRange> {
        None
    }

    /// Settle criteria for trials (the profile's tolerance); the timeout is capped at 30 s.
    /// `None` = 1.5 px, 5 s.
    fn trial_settle(&self) -> Option<SettleParams> {
        None
    }

    /// True while the host is busy with something that excludes a session (e.g. building
    /// darks).
    fn is_busy(&self) -> bool {
        false
    }
}
