// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Incidents/IncidentSettings.cs

//! Flight recorder settings, part of `GuiderSettings::incidents`.

use serde::{Deserialize, Serialize};

/// Flight recorder settings (PINS docs/INCIDENTS.md §2), part of `GuiderSettings::incidents`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncidentSettings {
    /// Record incidents. Off: nothing is buffered (default on).
    pub enabled: bool,
    /// Frames kept before a trigger, seconds (120).
    pub pre_seconds: f64,
    /// Frames kept after the recovery (and after a manual mark), seconds (30).
    pub post_seconds: f64,
    /// Longest window of one occurrence (before + after its trigger), seconds; then it ends with
    /// the `Cap` end reason (300).
    pub max_seconds: f64,
    /// A trigger of the same kind within this time after an incident closed reopens it, seconds
    /// (600).
    pub repeat_seconds: f64,
    /// Consecutive calm frames (star found, error under `recovery_rms_factor` × RMS) that count as
    /// recovered (10).
    pub recovery_frames: i32,
    /// Recovery threshold in rolling RMS (2).
    pub recovery_rms_factor: f64,
    /// A spike is a guide frame whose total error exceeds this many rolling RMS ... (4)
    pub spike_factor: f64,
    /// ... and this share of the imaging pixel scale ... (0.5)
    pub spike_imaging_fraction: f64,
    /// ... or this many arcsec when the imaging scale is unknown (1.5).
    pub spike_fallback_arcsec: f64,
    /// Guide frames of the rolling RMS (50).
    pub spike_window: i32,
    /// Guide frames without spike detection after guiding started or resumed (20).
    pub spike_warmup_frames: i32,
}

impl Default for IncidentSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            pre_seconds: 120.0,
            post_seconds: 30.0,
            max_seconds: 300.0,
            repeat_seconds: 600.0,
            recovery_frames: 10,
            recovery_rms_factor: 2.0,
            spike_factor: 4.0,
            spike_imaging_fraction: 0.5,
            spike_fallback_arcsec: 1.5,
            spike_window: 50,
            spike_warmup_frames: 20,
        }
    }
}
