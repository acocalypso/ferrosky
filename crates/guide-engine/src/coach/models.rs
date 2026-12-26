// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachModels.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/GuidingCoach.cs

//! Engine mirror of the Guiding Coach DTOs of PINS' `IAdvancedGuider` (`AdvancedCoach*`): same
//! property names and value conventions so hosts can map them 1:1. Instances published in
//! snapshots are never modified afterwards.
//!
//! The C# string constants (`CoachPhases`, `CoachCodes`, ...) stay strings because they are part
//! of the wire format; they are modules of `&str` constants here. `Dictionary<string, object?>`
//! parameters are [`ParamMap`]s; C# `DateTime` values are [`Time`].

use serde::{Deserialize, Serialize};

use crate::core::clock::Time;
use crate::core::param_value::ParamMap;

/// Session options (`AdvancedCoachOptions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct CoachOptions {
    /// Steps to run: `CameraCheck`, `Drift`, `MountResponse`, `Trials` (the report is always built).
    /// Empty = all.
    pub steps: Vec<String>,
    /// Camera check exposures in seconds (clamped to 0.01..30, at most 12); empty = 1, 2, 3 s.
    pub exposure_seconds: Vec<f64>,
    /// Camera check gains (at most 12); empty = current gain plus two spread over the camera's
    /// gain range (current only without a range).
    pub gains: Vec<i32>,
    /// Frames per exposure × gain combination (5).
    pub frames_per_combination: i32,
    /// Drift measurement duration (seconds, 120..1800).
    pub drift_seconds: f64,
    /// Guided time per trial (seconds, 30..600), after settling.
    pub trial_seconds: f64,
    /// Guide with the current settings again at the end of the trials to detect changing
    /// conditions.
    pub repeat_baseline: bool,
    /// Also guide with only shorter exposures (trials E and E2) when the current one is 1.5 s or
    /// longer.
    pub exposure_trial: bool,
    /// Calibrate when a step needs a calibration and none is valid (otherwise such steps fail).
    pub allow_calibration: bool,
}

impl Default for CoachOptions {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            exposure_seconds: Vec::new(),
            gains: Vec::new(),
            frames_per_combination: 5,
            drift_seconds: 180.0,
            trial_seconds: 120.0,
            repeat_baseline: true,
            exposure_trial: true,
            allow_calibration: true,
        }
    }
}

impl CoachOptions {
    /// Longest drift measurement, in seconds.
    pub const MAX_DRIFT_SECONDS: f64 = 1800.0;
    /// Longest guided trial, in seconds.
    pub const MAX_TRIAL_SECONDS: f64 = 600.0;
    /// Shortest accepted camera-check exposure, in seconds.
    pub const MIN_EXPOSURE_SECONDS: f64 = 0.01;
    /// Longest accepted camera-check exposure, in seconds.
    pub const MAX_EXPOSURE_SECONDS: f64 = 30.0;
    /// Limit on the number of exposures and gains in a camera check.
    pub const MAX_LIST_LENGTH: usize = 12;

    /// Normalize requested steps and bound the duration of the coach procedures.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.steps = coach_step_names::ALL
            .into_iter()
            .filter(|step| {
                self.steps.is_empty() || self.steps.iter().any(|s| s.eq_ignore_ascii_case(step))
            })
            .map(str::to_owned)
            .collect();
        let mut seen = std::collections::HashSet::new();
        self.exposure_seconds = self
            .exposure_seconds
            .into_iter()
            .filter(|e| *e > 0.0 && e.is_finite())
            .map(|e| e.clamp(Self::MIN_EXPOSURE_SECONDS, Self::MAX_EXPOSURE_SECONDS))
            .filter(|e| seen.insert(e.to_bits()))
            .take(Self::MAX_LIST_LENGTH)
            .collect();
        let mut seen = std::collections::HashSet::new();
        self.gains.retain(|&gain| seen.insert(gain));
        self.gains.truncate(Self::MAX_LIST_LENGTH);
        self.frames_per_combination = self.frames_per_combination.clamp(3, 50);
        let defaults = Self::default();
        let drift = if self.drift_seconds.is_finite() {
            self.drift_seconds
        } else {
            defaults.drift_seconds
        };
        let trial = if self.trial_seconds.is_finite() {
            self.trial_seconds
        } else {
            defaults.trial_seconds
        };
        self.drift_seconds = drift.clamp(120.0, Self::MAX_DRIFT_SECONDS);
        self.trial_seconds = trial.clamp(30.0, Self::MAX_TRIAL_SECONDS);
        self
    }
}

/// Session status snapshot (`AdvancedCoachStatus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachStatus {
    /// [`coach_phases`]: Idle, Running, Complete, Cancelled or Failed.
    pub phase: String,
    /// Failure/rejection/interruption reason (English), `None` otherwise.
    pub message: Option<String>,
    /// Stable code of `message` ([`coach_codes`], e.g. coach.interrupted).
    pub message_code: Option<String>,
    /// Parameters of `message_code` (e.g. { "reason": "slew" }).
    pub message_parameters: ParamMap,
    /// Session id.
    pub session_id: Option<String>,
    /// Session start.
    pub started_at: Option<Time>,
    /// Running step: `CameraCheck`, `Calibrating`, `Drift`, `MountResponse`, `Trials` or `Report`; `None`
    /// when not running.
    pub step: Option<String>,
    /// Per-step status.
    pub steps: Vec<CoachStepStatus>,
    /// Overall progress 0..1.
    pub progress: f64,
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Estimated total time, s.
    pub estimated_total_seconds: f64,
    /// Camera gain range minimum.
    pub gain_min: Option<i32>,
    /// Camera gain range maximum.
    pub gain_max: Option<i32>,
    /// Current camera gain.
    pub current_gain: Option<i32>,
    /// Current exposure, s.
    pub current_exposure_seconds: f64,
    /// Camera check results.
    pub camera: Option<CoachCameraCheck>,
    /// Drift measurement.
    pub drift: Option<CoachDrift>,
    /// Mount response.
    pub response: Option<CoachResponse>,
    /// Trials.
    pub trials: Vec<CoachTrial>,
    /// Findings so far (all steps).
    pub findings: Vec<CoachFinding>,
    /// Set when the session completed.
    pub report: Option<CoachReport>,
}

impl Default for CoachStatus {
    fn default() -> Self {
        Self {
            phase: coach_phases::IDLE.to_owned(),
            message: None,
            message_code: None,
            message_parameters: ParamMap::new(),
            session_id: None,
            started_at: None,
            step: None,
            steps: Vec::new(),
            progress: 0.0,
            elapsed_seconds: 0.0,
            estimated_total_seconds: 0.0,
            gain_min: None,
            gain_max: None,
            current_gain: None,
            current_exposure_seconds: 0.0,
            camera: None,
            drift: None,
            response: None,
            trials: Vec::new(),
            findings: Vec::new(),
            report: None,
        }
    }
}

/// Per-step status (`AdvancedCoachStepStatus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachStepStatus {
    /// `CameraCheck`, `Drift`, `MountResponse` or `Trials` (C# `required`).
    pub name: String,
    /// [`coach_step_states`]: Pending, Running, Done, Skipped or Failed.
    pub state: String,
    /// English sub-phase text (logs); UIs render `detail_code`.
    pub detail: Option<String>,
    /// Sub-phase code ([`coach_detail_codes`]); `None` when none.
    pub detail_code: Option<String>,
    /// Parameters of `detail_code`.
    pub detail_parameters: ParamMap,
    /// Step progress 0..1.
    pub progress: f64,
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Estimated time, s.
    pub estimated_seconds: f64,
    /// Message.
    pub message: Option<String>,
    /// Message code.
    pub message_code: Option<String>,
    /// Message parameters.
    pub message_parameters: ParamMap,
}

impl Default for CoachStepStatus {
    fn default() -> Self {
        Self {
            name: String::new(),
            state: coach_step_states::PENDING.to_owned(),
            detail: None,
            detail_code: None,
            detail_parameters: ParamMap::new(),
            progress: 0.0,
            elapsed_seconds: 0.0,
            estimated_seconds: 0.0,
            message: None,
            message_code: None,
            message_parameters: ParamMap::new(),
        }
    }
}

/// Result of `GuidingCoach::start` (`AdvancedCoachStartResult`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachStartResult {
    /// The session started.
    pub accepted: bool,
    /// Rejection reason (English); `None` when accepted.
    pub message: Option<String>,
    /// Rejection code (coach.busy, coach.notConnected, ...).
    pub message_code: Option<String>,
    /// Rejection parameters.
    pub message_parameters: ParamMap,
    /// Status after the call: the new session when accepted, the unchanged status when rejected
    /// (C# `required`).
    pub status: CoachStatus,
}

/// Camera check results.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachCameraCheck {
    /// One result per combination.
    pub results: Vec<CoachCameraResult>,
    /// The recommended combination.
    pub recommended: Option<CoachCameraResult>,
}

/// One exposure × gain combination of the camera check.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachCameraResult {
    /// Exposure, s.
    pub exposure_seconds: f64,
    /// Gain used (-1 = camera default, no gain requested).
    pub gain: i32,
    /// Frames taken.
    pub frames: i32,
    /// Star SNR.
    pub snr: Option<f64>,
    /// Half flux diameter of the primary star, px.
    pub hfd: Option<f64>,
    /// Usable stars (`AutoFind`, SNR ≥ the minimum star SNR).
    pub stars: i32,
    /// The star saturated.
    pub saturated: bool,
    /// Centroid scatter of the primary star (linear drift removed), px.
    pub jitter_px: Option<f64>,
    /// Centroid scatter, arcsec.
    pub jitter_arcsec: Option<f64>,
    /// Usable for guiding.
    pub feasible: bool,
    /// saturated, lowSnr or noStar; `None` when feasible.
    pub reason: Option<String>,
}

/// One drift sample: time and mount-axis positions relative to the start (arcsec).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSample {
    /// Time since the start, s.
    pub t: f64,
    /// RA position, arcsec.
    pub ra: f64,
    /// Dec position, arcsec.
    pub dec: f64,
}

/// Drift measurement.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachDrift {
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Target duration, s.
    pub target_seconds: f64,
    /// Mount-axis positions relative to the start (arcsec); omitted in the history.
    pub samples: Vec<CoachSample>,
    /// Average SNR.
    pub snr_avg: Option<f64>,
    /// Seeing in RA, arcsec.
    pub seeing_ra_arcsec: Option<f64>,
    /// Seeing in Dec, arcsec.
    pub seeing_dec_arcsec: Option<f64>,
    /// Total seeing, arcsec.
    pub seeing_total_arcsec: Option<f64>,
    /// RA peak-to-peak, arcsec.
    pub ra_peak_to_peak_arcsec: Option<f64>,
    /// Largest RA rate, arcsec/s.
    pub ra_max_rate_arcsec_per_sec: Option<f64>,
    /// RA drift, arcsec/min.
    pub ra_drift_arcsec_per_min: Option<f64>,
    /// Dec drift, arcsec/min.
    pub dec_drift_arcsec_per_min: Option<f64>,
    /// Periodic error fit period (`None` when the run is too short for a period). Model on the RA
    /// samples: Ra(T) = offset + drift·T/60 + amplitude·sin(2πT/period + phase).
    pub periodic_error_period_seconds: Option<f64>,
    /// Amplitude (half peak-to-peak) of the fitted sinusoid; without a period half the
    /// peak-to-peak of the detrended smoothed RA motion, arcsec.
    pub periodic_error_amplitude_arcsec: Option<f64>,
    /// Phase of the fit, rad.
    pub periodic_error_phase_rad: Option<f64>,
    /// Offset of the fit, arcsec.
    pub periodic_error_offset_arcsec: Option<f64>,
    /// Polar alignment error, arcmin.
    pub polar_alignment_error_arcmin: Option<f64>,
    /// The declination was assumed.
    pub declination_assumed: bool,
    /// Longest exposure before the drift exceeds the seeing, s.
    pub drift_limiting_exposure_seconds: Option<f64>,
    /// Share of frame-to-frame jumps larger than 4 σ of the high-frequency jitter (wind, gusts),
    /// 0..100.
    pub gust_percent: Option<f64>,
}

/// Mount response.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachResponse {
    /// Dec backlash for guiding and its compensation: the pulse time a reversal after small
    /// moves loses (reversal test), else the large-move value.
    pub backlash_ms: Option<f64>,
    /// Dec backlash, arcsec.
    pub backlash_arcsec: Option<f64>,
    /// [`coach_backlash_states`]: Measured, None, Unreliable or Skipped; Measuring (no value yet)
    /// in live status.
    pub backlash_state: Option<String>,
    /// Dec position (arcsec) vs cumulative pulse time (ms) of the backlash test.
    pub backlash_points: Vec<CoachPoint>,
    /// Lost motion at a reversal after a long move, ms; `None` when not measured.
    pub large_move_backlash_ms: Option<f64>,
    /// Lost motion at a reversal after a long move, arcsec.
    pub large_move_backlash_arcsec: Option<f64>,
    /// Pulse length of the reversal-test ladder step whose reversals moved the star, ms.
    pub reversal_pulse_ms: Option<i32>,
    /// Evaluated reversals of all ladder steps; `duration_ms` is the step.
    pub reversal_moves: Vec<CoachPulse>,
    /// Test pulses.
    pub pulses: Vec<CoachPulse>,
    /// Shortest RA pulse that moves the mount, ms.
    pub min_effective_pulse_ra_ms: Option<i32>,
    /// Shortest Dec pulse that moves the mount, ms.
    pub min_effective_pulse_dec_ms: Option<i32>,
    /// West/East move ratio (1 = symmetric).
    pub asymmetry_ra: Option<f64>,
    /// North/South move ratio.
    pub asymmetry_dec: Option<f64>,
    /// Measured / calibrated RA rate.
    pub rate_ratio_ra: Option<f64>,
    /// Measured / calibrated Dec rate.
    pub rate_ratio_dec: Option<f64>,
}

/// A chart point.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachPoint {
    /// X.
    pub x: f64,
    /// Y.
    pub y: f64,
}

/// One test pulse.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachPulse {
    /// West, East, North or South (C# `required`).
    pub direction: String,
    /// Pulse length, ms.
    pub duration_ms: i32,
    /// Expected move, arcsec.
    pub expected_arcsec: f64,
    /// Measured move, arcsec.
    pub moved_arcsec: f64,
    /// Moved / expected.
    pub ratio: f64,
}

/// One trial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachTrial {
    /// A (current), B (suggestion), C (variant), E and E2 (shorter exposures), A2 (current
    /// again) (C# `required`).
    pub id: String,
    /// current, suggestion, variant, exposure or currentRepeat (C# `required`).
    pub kind: String,
    /// Settings that differ from the current settings (empty for A/A2).
    pub settings: Vec<CoachSettingChange>,
    /// [`coach_trial_states`]: Pending, Settling, Running, Done, Skipped or Failed.
    pub state: String,
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Guide frames.
    pub frames: i32,
    /// RA RMS, arcsec.
    pub rms_ra_arcsec: Option<f64>,
    /// Dec RMS, arcsec.
    pub rms_dec_arcsec: Option<f64>,
    /// Total RMS, arcsec.
    pub rms_total_arcsec: Option<f64>,
    /// Peak, arcsec.
    pub peak_arcsec: Option<f64>,
    /// Oscillation index.
    pub oscillation_index: Option<f64>,
    /// Average SNR.
    pub snr_avg: Option<f64>,
    /// Best trial.
    pub is_winner: bool,
    /// Its settings were applied.
    pub applied: bool,
}

impl Default for CoachTrial {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: String::new(),
            settings: Vec::new(),
            state: coach_trial_states::PENDING.to_owned(),
            elapsed_seconds: 0.0,
            frames: 0,
            rms_ra_arcsec: None,
            rms_dec_arcsec: None,
            rms_total_arcsec: None,
            peak_arcsec: None,
            oscillation_index: None,
            snr_avg: None,
            is_winner: false,
            applied: false,
        }
    }
}

/// A plugin setting change (names from C# `CoachSettingNames`, T69); values are
/// invariant-culture strings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSettingChange {
    /// Setting name.
    pub name: String,
    /// New value.
    pub value: String,
    /// Value before the change.
    pub current_value: Option<String>,
}

impl CoachSettingChange {
    /// A change (C# positional constructor).
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        value: impl Into<String>,
        current_value: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            current_value,
        }
    }
}

/// A finding of a session step or a live hint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachFinding {
    /// Unique within a session/report: the code, plus ":qualifier" for repeated codes (C#
    /// `required`).
    pub id: String,
    /// Stable code for localised texts ([`coach_codes`]).
    pub code: String,
    /// `CameraCheck`, `Drift`, `MountResponse`, `Trials`, `Report` or `Live`.
    pub step: String,
    /// [`coach_severities`]: good, info, warning or problem.
    pub severity: String,
    /// Parameters for the text templates.
    pub parameters: ParamMap,
    /// Estimated total RMS improvement (arcsec) if fixed; used to rank actions.
    pub impact_arcsec: Option<f64>,
    /// Setting changes applied by `apply_actions` (empty for advice only).
    pub changes: Vec<CoachSettingChange>,
    /// The changes were applied.
    pub applied: bool,
    /// English fallback text (logs; UIs render from `code`).
    pub message: String,
    /// When it was found.
    pub timestamp: Time,
    /// Live hints only: when the hint stops being shown.
    pub expires_at: Option<Time>,
}

impl Default for CoachFinding {
    fn default() -> Self {
        Self {
            id: String::new(),
            code: String::new(),
            step: String::new(),
            severity: String::new(),
            parameters: ParamMap::new(),
            impact_arcsec: None,
            changes: Vec::new(),
            applied: false,
            message: String::new(),
            timestamp: Time::UNIX_EPOCH,
            expires_at: None,
        }
    }
}

/// A completed session's report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachReport {
    /// Report id (C# `required`).
    pub id: String,
    /// When it was made.
    pub timestamp: Time,
    /// Observing night (noon to noon, local time), yyyy-MM-dd.
    pub night: String,
    /// Profile name.
    pub profile_name: Option<String>,
    /// Guide camera name.
    pub camera_name: Option<String>,
    /// Guide focal length, mm.
    pub focal_length_mm: Option<f64>,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Imaging camera scale, arcsec/px (`None` when unknown).
    pub imaging_scale: Option<f64>,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
    /// Pier side.
    pub pier_side: Option<String>,
    /// Steps that ran (Done).
    pub steps: Vec<String>,
    /// Guided total RMS, arcsec.
    pub guided_rms_arcsec: Option<f64>,
    /// Guided RA RMS, arcsec.
    pub guided_rms_ra_arcsec: Option<f64>,
    /// Guided Dec RMS, arcsec.
    pub guided_rms_dec_arcsec: Option<f64>,
    /// [`coach_guided_sources`]: trials, window or none.
    pub guided_source: String,
    /// Seeing, arcsec.
    pub seeing_arcsec: Option<f64>,
    /// Centroid noise, arcsec.
    pub centroid_noise_arcsec: Option<f64>,
    /// Mount contribution, arcsec.
    pub mount_arcsec: Option<f64>,
    /// Dec backlash, arcsec.
    pub backlash_arcsec: Option<f64>,
    /// Polar alignment error, arcmin.
    pub polar_alignment_error_arcmin: Option<f64>,
    /// Periodic error amplitude, arcsec.
    pub periodic_error_amplitude_arcsec: Option<f64>,
    /// [`coach_grades`]: excellent, good, fair, poor or unknown.
    pub grade: String,
    /// Guided RMS / imaging scale (or guided RMS in arcsec without an imaging scale).
    pub grade_ratio: Option<f64>,
    /// Ranked action ids (warning/problem findings, biggest impact first).
    pub actions: Vec<String>,
    /// All findings.
    pub findings: Vec<CoachFinding>,
    /// Camera check.
    pub camera: Option<CoachCameraCheck>,
    /// Drift measurement.
    pub drift: Option<CoachDrift>,
    /// Mount response.
    pub response: Option<CoachResponse>,
    /// Trials.
    pub trials: Vec<CoachTrial>,
}

impl Default for CoachReport {
    fn default() -> Self {
        Self {
            id: String::new(),
            timestamp: Time::UNIX_EPOCH,
            night: String::new(),
            profile_name: None,
            camera_name: None,
            focal_length_mm: None,
            pixel_scale: 0.0,
            imaging_scale: None,
            declination_deg: None,
            pier_side: None,
            steps: Vec::new(),
            guided_rms_arcsec: None,
            guided_rms_ra_arcsec: None,
            guided_rms_dec_arcsec: None,
            guided_source: coach_guided_sources::NONE.to_owned(),
            seeing_arcsec: None,
            centroid_noise_arcsec: None,
            mount_arcsec: None,
            backlash_arcsec: None,
            polar_alignment_error_arcmin: None,
            periodic_error_amplitude_arcsec: None,
            grade: coach_grades::UNKNOWN.to_owned(),
            grade_ratio: None,
            actions: Vec::new(),
            findings: Vec::new(),
            camera: None,
            drift: None,
            response: None,
            trials: Vec::new(),
        }
    }
}

/// Session phases (C# `CoachPhases`).
pub mod coach_phases {
    /// No session.
    pub const IDLE: &str = "Idle";
    /// A session runs.
    pub const RUNNING: &str = "Running";
    /// The session completed.
    pub const COMPLETE: &str = "Complete";
    /// The session was cancelled.
    pub const CANCELLED: &str = "Cancelled";
    /// The session failed.
    pub const FAILED: &str = "Failed";
}

/// Step names (options, `CoachStatus::step`, `CoachFinding::step`; C# `CoachStepNames`).
pub mod coach_step_names {
    /// Camera check.
    pub const CAMERA_CHECK: &str = "CameraCheck";
    /// Calibration.
    pub const CALIBRATING: &str = "Calibrating";
    /// Drift measurement.
    pub const DRIFT: &str = "Drift";
    /// Mount response.
    pub const MOUNT_RESPONSE: &str = "MountResponse";
    /// Trials.
    pub const TRIALS: &str = "Trials";
    /// Report.
    pub const REPORT: &str = "Report";
    /// Live hints.
    pub const LIVE: &str = "Live";

    /// Selectable steps in execution order.
    pub const ALL: [&str; 4] = [CAMERA_CHECK, DRIFT, MOUNT_RESPONSE, TRIALS];
}

/// Step states (C# `CoachStepStates`).
pub mod coach_step_states {
    /// Not started.
    pub const PENDING: &str = "Pending";
    /// Running.
    pub const RUNNING: &str = "Running";
    /// Done.
    pub const DONE: &str = "Done";
    /// Skipped.
    pub const SKIPPED: &str = "Skipped";
    /// Failed.
    pub const FAILED: &str = "Failed";
}

/// Trial states (C# `CoachTrialStates`).
pub mod coach_trial_states {
    /// Not started.
    pub const PENDING: &str = "Pending";
    /// Settling.
    pub const SETTLING: &str = "Settling";
    /// Running.
    pub const RUNNING: &str = "Running";
    /// Done.
    pub const DONE: &str = "Done";
    /// Skipped.
    pub const SKIPPED: &str = "Skipped";
    /// Failed.
    pub const FAILED: &str = "Failed";
}

/// Trial ids (C# `CoachTrialIds`).
pub mod coach_trial_ids {
    /// Current settings.
    pub const A: &str = "A";
    /// Suggestion.
    pub const B: &str = "B";
    /// Variant.
    pub const C: &str = "C";
    /// Shorter exposure.
    pub const E: &str = "E";
    /// Even shorter exposure.
    pub const E2: &str = "E2";
    /// Current settings again.
    pub const A2: &str = "A2";
}

/// Trial kinds (C# `CoachTrialKinds`).
pub mod coach_trial_kinds {
    /// Current settings.
    pub const CURRENT: &str = "current";
    /// Suggestion.
    pub const SUGGESTION: &str = "suggestion";
    /// Variant.
    pub const VARIANT: &str = "variant";
    /// The current settings with only a shorter exposure (trials E and E2).
    pub const EXPOSURE: &str = "exposure";
    /// Current settings again.
    pub const CURRENT_REPEAT: &str = "currentRepeat";
}

/// Backlash states (C# `CoachBacklashStates`).
pub mod coach_backlash_states {
    /// Only while the mount response runs: the backlash test or the reversal ladder is not
    /// finished yet (no value).
    pub const MEASURING: &str = "Measuring";
    /// Measured.
    pub const MEASURED: &str = "Measured";
    /// No backlash.
    pub const NONE: &str = "None";
    /// Unreliable.
    pub const UNRELIABLE: &str = "Unreliable";
    /// Skipped.
    pub const SKIPPED: &str = "Skipped";
}

/// Finding severities (C# `CoachSeverities`).
pub mod coach_severities {
    /// Good.
    pub const GOOD: &str = "good";
    /// Information.
    pub const INFO: &str = "info";
    /// Warning.
    pub const WARNING: &str = "warning";
    /// Problem.
    pub const PROBLEM: &str = "problem";
}

/// Report grades (C# `CoachGrades`).
pub mod coach_grades {
    /// Excellent.
    pub const EXCELLENT: &str = "excellent";
    /// Good.
    pub const GOOD: &str = "good";
    /// Fair.
    pub const FAIR: &str = "fair";
    /// Poor.
    pub const POOR: &str = "poor";
    /// Unknown.
    pub const UNKNOWN: &str = "unknown";
}

/// Sources of the guided RMS of a report (C# `CoachGuidedSources`).
pub mod coach_guided_sources {
    /// The trials.
    pub const TRIALS: &str = "trials";
    /// The recent guiding window.
    pub const WINDOW: &str = "window";
    /// None.
    pub const NONE: &str = "none";
}

/// Sub-phase codes of `CoachStepStatus::detail_code` (C# `CoachDetailCodes`).
pub mod coach_detail_codes {
    /// Camera check combination.
    pub const CAMERA_COMBINATION: &str = "camera.combination";
    /// Calibrating.
    pub const CALIBRATING: &str = "calibrating";
    /// Drift measurement.
    pub const DRIFT_MEASURING: &str = "drift.measuring";
    /// Backlash test.
    pub const RESPONSE_BACKLASH: &str = "response.backlash";
    /// Pulse test.
    pub const RESPONSE_PULSES: &str = "response.pulses";
    /// Trial settling.
    pub const TRIAL_SETTLING: &str = "trial.settling";
    /// Trial running.
    pub const TRIAL_RUNNING: &str = "trial.running";
}

/// Values of the `reason` parameter of [`coach_codes::INTERRUPTED`] (C#
/// `CoachInterruptReasons`).
pub mod coach_interrupt_reasons {
    /// Guiding started.
    pub const GUIDING: &str = "guiding";
    /// A dither.
    pub const DITHER: &str = "dither";
    /// Stopped.
    pub const STOPPED: &str = "stopped";
    /// A slew.
    pub const SLEW: &str = "slew";
    /// Tracking stayed off (`SafetySettings::coach_mount_interrupt_seconds`).
    pub const TRACKING_OFF: &str = "trackingOff";
    /// A device disconnected.
    pub const DISCONNECT: &str = "disconnect";
    /// Internal: a measurement hook failed (reported as [`coach_codes::INTERNAL`]).
    pub const ERROR: &str = "error";
}

/// Stable message and finding codes (PINS docs/COACH.md §6–7; C# `CoachCodes`).
pub mod coach_codes {
    // session / step messages
    /// Busy.
    pub const BUSY: &str = "coach.busy";
    /// Camera not connected.
    pub const NOT_CONNECTED: &str = "coach.notConnected";
    /// Too close to the pole.
    pub const NEAR_POLE: &str = "coach.nearPole";
    /// No star.
    pub const NO_STAR: &str = "coach.noStar";
    /// No calibration.
    pub const NO_CALIBRATION: &str = "coach.noCalibration";
    /// Calibration failed.
    pub const CALIBRATION_FAILED: &str = "coach.calibrationFailed";
    /// Star lost.
    pub const STAR_LOST: &str = "coach.starLost";
    /// No pulse output.
    pub const NO_PULSE_OUTPUT: &str = "coach.noPulseOutput";
    /// Interrupted.
    pub const INTERRUPTED: &str = "coach.interrupted";
    /// Camera error.
    pub const CAMERA_ERROR: &str = "coach.cameraError";
    /// Internal error.
    pub const INTERNAL: &str = "coach.internal";

    // camera check
    /// Camera recommendation.
    pub const CAMERA_RECOMMENDATION: &str = "camera.recommendation";
    /// Camera settings good.
    pub const CAMERA_GOOD: &str = "camera.good";
    /// No feasible combination.
    pub const CAMERA_NO_FEASIBLE: &str = "camera.noFeasible";
    /// Low SNR.
    pub const CAMERA_SNR_LOW: &str = "camera.snrLow";
    /// Saturated.
    pub const CAMERA_SATURATED: &str = "camera.saturated";
    /// Defocused.
    pub const CAMERA_DEFOCUSED: &str = "camera.defocused";
    /// Few stars.
    pub const CAMERA_FEW_STARS: &str = "camera.fewStars";
    /// No darks.
    pub const CAMERA_NO_DARKS: &str = "camera.noDarks";

    // drift
    /// Seeing.
    pub const DRIFT_SEEING: &str = "drift.seeing";
    /// Min-move.
    pub const DRIFT_MIN_MOVE: &str = "drift.minMove";
    /// Periodic error.
    pub const DRIFT_PERIODIC_ERROR: &str = "drift.periodicError";
    /// Exposure limit.
    pub const DRIFT_EXPOSURE_LIMIT: &str = "drift.exposureLimit";
    /// Polar alignment.
    pub const DRIFT_POLAR_ALIGNMENT: &str = "drift.polarAlignment";
    /// Wind.
    pub const DRIFT_WIND: &str = "drift.wind";
    /// Dec guide mode.
    pub const DRIFT_DEC_GUIDE_MODE: &str = "drift.decGuideMode";

    // mount response
    /// Dec backlash.
    pub const RESPONSE_DEC_BACKLASH: &str = "response.decBacklash";
    /// Minimum pulse.
    pub const RESPONSE_MIN_PULSE: &str = "response.minPulse";
    /// Asymmetry.
    pub const RESPONSE_ASYMMETRY: &str = "response.asymmetry";
    /// Rate mismatch.
    pub const RESPONSE_RATE_MISMATCH: &str = "response.rateMismatch";
    /// Good response.
    pub const RESPONSE_GOOD: &str = "response.good";

    // trials
    /// Winner.
    pub const TRIALS_WINNER: &str = "trials.winner";
    /// No improvement.
    pub const TRIALS_NO_IMPROVEMENT: &str = "trials.noImprovement";
    /// Conditions changed.
    pub const TRIALS_CONDITIONS_CHANGED: &str = "trials.conditionsChanged";
    /// Nothing to try.
    pub const TRIALS_NOTHING_TO_TRY: &str = "trials.nothingToTry";

    // report
    /// Seeing limited.
    pub const REPORT_SEEING_LIMITED: &str = "report.seeingLimited";
    /// Mount limited.
    pub const REPORT_MOUNT_LIMITED: &str = "report.mountLimited";
    /// No imaging scale.
    pub const REPORT_NO_IMAGING_SCALE: &str = "report.noImagingScale";

    // live hints
    /// RA oscillation.
    pub const HINT_RA_OSCILLATION: &str = "hint.raOscillation";
    /// RA sluggish.
    pub const HINT_RA_SLUGGISH: &str = "hint.raSluggish";
    /// Pulses limited.
    pub const HINT_PULSE_LIMITED: &str = "hint.pulseLimited";
    /// Low SNR.
    pub const HINT_LOW_SNR: &str = "hint.lowSnr";
    /// Dec drift.
    pub const HINT_DEC_DRIFT: &str = "hint.decDrift";
    /// Seeing bound.
    pub const HINT_SEEING_BOUND: &str = "hint.seeingBound";
    /// Long exposure.
    pub const HINT_LONG_EXPOSURE: &str = "hint.longExposure";
}
