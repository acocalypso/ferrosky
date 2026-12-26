// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Advanced/AdvancedCoachModels.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Advanced/AdvancedIncidentModels.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Advanced/AdvancedGuiderModels.cs

//! The [`AdvancedGuider`] contract: rich live data for guiders running in-process, and its M7
//! extensions [`GuidingCoachApi`] (Guiding Coach) and [`GuideIncidentRecorder`] (flight
//! recorder).
//!
//! The M7 DTOs port `AdvancedGuiderModels.cs` (status fields), `AdvancedIncidentModels.cs` and
//! `AdvancedCoachModels.cs`. The engine's coach records (`ferrosky_guide_engine::coach::models`)
//! mirror the `AdvancedCoach*` DTOs property by property and serialise to the same camelCase
//! JSON, so they are re-exported here instead of copied (`internal::coach_mapping` keeps the
//! option defaults of C# `CoachMapping`).
//!
//! Rust shape of PINS `NINA.Equipment/Interfaces/IAdvancedGuider.cs`. Methods already on
//! [`Guider`] are inherited instead of repeated: `StartLooping`, `StopLooping`, `SetPaused`,
//! `DitherBy` ([`Guider::dither`]), `SelectGuideStar` ([`Guider::select_star`]),
//! `GetLatestFrame` ([`Guider::latest_frame`]), `GetCalibration` ([`Guider::calibration`]) and
//! the `AdvancedGuiderEvent` stream ([`Guider::notifications`]). The internal guider fills the
//! bodies in T59 (`internal/advanced.rs`).

use ferrosky_core::CancellationToken;
pub use ferrosky_guide_engine::coach::models::{
    CoachCameraCheck, CoachCameraResult, CoachDrift, CoachFinding, CoachOptions, CoachPoint,
    CoachPulse, CoachReport, CoachResponse, CoachSample, CoachSettingChange, CoachStartResult,
    CoachStatus, CoachStepStatus, CoachTrial,
};
use ferrosky_guide_engine::core::param_value::ParamMap;
use futures::future::BoxFuture;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{GuideStepRecord, Guider, GuiderAlert, GuiderError, GuiderStatus};

/// Guide-cycle timing averages and last values, milliseconds (PINS `AdvancedGuideTiming`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideTimingInfo {
    /// Frames per second.
    pub fps: f64,
    /// Cycles averaged.
    pub cycles: u32,
    /// Average cycle.
    pub cycle_ms: f64,
    /// Average exposure.
    pub exposure_ms: f64,
    /// Average camera time (exposure + download).
    pub camera_ms: f64,
    /// Average processing.
    pub processing_ms: f64,
    /// Average frame-ready to pulse-issued latency.
    pub frame_to_pulse_ms: Option<f64>,
    /// Average pulse time.
    pub pulse_ms: f64,
    /// Average remainder.
    pub other_ms: f64,
    /// Last cycle.
    pub last_cycle_ms: f64,
    /// Last camera time.
    pub last_camera_ms: f64,
    /// Last processing.
    pub last_processing_ms: f64,
    /// Last frame-to-pulse latency.
    pub last_frame_to_pulse_ms: Option<f64>,
    /// Last pulse time.
    pub last_pulse_ms: f64,
    /// Last remainder.
    pub last_other_ms: f64,
}

/// Guiding statistics over a window or the session (PINS `AdvancedGuiderStats`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidingStatsInfo {
    /// Frames.
    pub frames: u32,
    /// RA RMS, arcsec.
    pub rms_ra_arcsec: f64,
    /// Dec RMS, arcsec.
    pub rms_dec_arcsec: f64,
    /// Total RMS, arcsec.
    pub rms_total_arcsec: f64,
    /// RA RMS, px.
    pub rms_ra_px: f64,
    /// Dec RMS, px.
    pub rms_dec_px: f64,
    /// Total RMS, px.
    pub rms_total_px: f64,
    /// RA peak, arcsec.
    pub peak_ra_arcsec: f64,
    /// Dec peak, arcsec.
    pub peak_dec_arcsec: f64,
    /// RA drift, arcsec per minute.
    pub drift_ra_arcsec_per_min: Option<f64>,
    /// Dec drift, arcsec per minute.
    pub drift_dec_arcsec_per_min: Option<f64>,
    /// Polar alignment error estimate, arcmin.
    pub polar_alignment_error_arcmin: Option<f64>,
    /// RA oscillation index.
    pub oscillation_index: f64,
    /// RA correction duty, percent.
    pub ra_duty_percent: f64,
    /// Dec correction duty, percent.
    pub dec_duty_percent: f64,
    /// Minimum SNR.
    pub snr_min: Option<f64>,
    /// Average SNR.
    pub snr_avg: Option<f64>,
    /// Last SNR.
    pub snr_last: Option<f64>,
    /// Average star count.
    pub avg_star_count: Option<f64>,
    /// Star-lost events.
    pub star_lost_count: u32,
    /// Window length, seconds.
    pub elapsed_s: f64,
}

/// Extended status (PINS `AdvancedGuiderStatus`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvancedGuiderStatus {
    /// Base status.
    #[serde(flatten)]
    pub base: GuiderStatus,
    /// Last frame processing time, ms.
    pub last_processing_ms: f64,
    /// Timing breakdown.
    pub timing: Option<GuideTimingInfo>,
    /// Stars detected in the last frame.
    pub star_count: u32,
    /// Calibration step text while calibrating.
    pub calibration_step: Option<String>,
    /// Calibration progress 0..1.
    pub calibration_progress: f64,
    /// Statistics over the recent window.
    pub window_stats: Option<GuidingStatsInfo>,
    /// Statistics since guiding started.
    pub session_stats: Option<GuidingStatsInfo>,
    /// Last alert.
    pub last_alert: Option<GuiderAlert>,
    /// Settle status text.
    pub settle_status: Option<String>,
    /// Dark library status text.
    pub dark_library: Option<String>,
    /// The Dec backlash compensation pulse in use, ms: the setting, or what the adaptive
    /// compensation learned from it. `None` while the compensation is off or not connected.
    pub dec_backlash_pulse_ms: Option<i32>,
    /// Active (not expired, not dismissed) live coaching hints while guiding.
    pub hints: Vec<CoachFinding>,
    /// True while a Guiding Coach session runs (guiding commands are refused or cancel it).
    pub coach_running: bool,
    /// What the RA guide algorithm has learned, for algorithms that learn (Predictive).
    pub ra_algorithm_state: Option<GuideAlgorithmStateInfo>,
    /// What the Dec guide algorithm has learned, for algorithms that learn (Predictive).
    pub dec_algorithm_state: Option<GuideAlgorithmStateInfo>,
    /// The Dec direction and the drift it follows in Dec guide mode Drift; `None` otherwise.
    pub dec_drift: Option<DecDriftStateInfo>,
    /// What the Dec backlash play model knows while it compensates; `None` otherwise.
    pub dec_backlash: Option<DecBacklashStateInfo>,
}

/// State of the Dec backlash play model (PINS `AdvancedDecBacklashState`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecBacklashStateInfo {
    /// Play a reversal from a fully engaged gear takes up, ms of pulse at the guide rate.
    pub full_reversal_ms: f64,
    /// Play left before a North pulse moves the star, ms; `None` while unknown.
    pub slack_north_ms: Option<f64>,
    /// Play left before a South pulse moves the star, ms; `None` while unknown.
    pub slack_south_ms: Option<f64>,
    /// `North` or `South` when the gear rests against that side, `Floating` inside the play,
    /// `Unknown` before a move.
    pub gear: String,
    /// Most probable shape of the play: None, Hard, Medium, Soft or Calibrated.
    pub shape: String,
    /// True when a calibration measured the shape of the play.
    pub shape_from_calibration: bool,
    /// Dec reversals since the guider was connected.
    pub reversals: i32,
    /// Corrections held back because they would only have crossed the play.
    pub held_corrections: i32,
    /// Take-ups of the play learned from (older ones count less).
    pub learned_take_ups: f64,
    /// Compensation added to the last Dec pulse, ms.
    pub last_compensation_ms: i32,
}

/// State of Dec guide mode Drift (PINS `AdvancedDecDriftState`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecDriftStateInfo {
    /// The Dec direction guided now: `North`, `South` or `Both` (PINS
    /// `AdvancedDecDriftDirections`).
    pub direction: String,
    /// The measured Dec drift, arcsec/min, positive when the mount drifts the way North pulses
    /// move it; `None` before there is enough data.
    pub drift_arcsec_per_min: Option<f64>,
    /// True while both directions bring back a large error on the side the direction can't
    /// correct.
    pub safety_valve_open: bool,
}

/// State of a learning guide algorithm on one axis (PINS `AdvancedGuideAlgorithmState`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideAlgorithmStateInfo {
    /// Algorithm name, e.g. `Predictive`.
    pub name: String,
    /// `Learning` or `Adapted`.
    pub phase: String,
    /// Learning progress, 0 … 1.
    pub progress: f64,
    /// Guide frames learned from since the algorithm started.
    pub frames_learned: i32,
    /// Share of each frame's measurement the algorithm follows, 0 … 1.
    pub gain: f64,
    /// Measurement noise per frame (seeing and centroid), σ, px.
    pub seeing_px: f64,
    /// The same, arcsec.
    pub seeing_arcsec: f64,
    /// The mount's own random motion per frame, σ, px.
    pub wander_px: f64,
    /// The same, arcsec.
    pub wander_arcsec: f64,
    /// Drift the algorithm predicts and corrects in advance, px/min.
    pub drift_px_per_min: f64,
    /// The same, arcsec/min.
    pub drift_arcsec_per_min: f64,
    /// Recent prediction error relative to the long-run one; `None` before there is data.
    pub fit: Option<f64>,
    /// Times the algorithm switched to a better-fitting model.
    pub model_changes: i32,
    /// Guide frames since the last model change, `None` without one.
    pub frames_since_model_change: Option<i32>,
    /// The RA worm's periodic error the algorithm learns and predicts; `None` on Dec.
    pub periodic_error: Option<PeriodicErrorStateInfo>,
}

/// Periodic error of the RA drive as learned by Predictive (PINS `AdvancedPeriodicErrorState`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodicErrorStateInfo {
    /// Off, Learning, Ready, Predicting or Negligible.
    pub phase: String,
    /// Learning progress, 0 … 1, since the last slew, sync or meridian flip.
    pub progress: f64,
    /// True while the curve is stable like a mechanical periodic error.
    pub stable: bool,
    /// Period, s; `None` while it is being detected.
    pub period_seconds: Option<f64>,
    /// Teeth of the worm wheel, set or snapped from a stable period.
    pub worm_teeth: Option<i32>,
    /// Semi-amplitude of the worm fundamental, arcsec; `None` before a curve is fitted.
    pub amplitude_arcsec: Option<f64>,
    /// The same, px.
    pub amplitude_px: Option<f64>,
    /// Share of the prediction in the correction, 0 … 1.
    pub weight: f64,
}

/// One editable setting with metadata for building a form (PINS `AdvancedGuiderSetting`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiderSettingDescriptor {
    /// Key.
    pub name: String,
    /// Label.
    pub label: String,
    /// Group.
    pub group: String,
    /// Description.
    pub description: String,
    /// Type: `bool`, `int`, `double`, `enum`, `action`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Current value (invariant culture).
    pub value: String,
    /// Default value.
    pub default_value: String,
    /// Minimum.
    pub min: Option<f64>,
    /// Maximum.
    pub max: Option<f64>,
    /// Unit.
    pub unit: Option<String>,
    /// Enum options.
    pub options: Option<Vec<String>>,
    /// A change needs a reconnect.
    pub requires_reconnect: bool,
    /// Shown in the basic view.
    pub basic: bool,
    /// Setting this one depends on.
    pub depends_on: Option<String>,
    /// Values of `depends_on` for which this setting applies.
    pub applies_to: Option<Vec<String>>,
}

/// Rich live data and settings of an in-process guider (PINS `IAdvancedGuider`).
pub trait AdvancedGuider: Guider {
    /// `GetStatus`: status, star, calibration progress, statistics and last error.
    fn advanced_status(&self) -> AdvancedGuiderStatus;
    /// `GetRecentSteps`: most recent steps, oldest first, at most `max_count`.
    fn recent_steps(&self, max_count: usize) -> Vec<GuideStepRecord>;
    /// `GetRecentAlerts`: most recent alerts, oldest first, at most `max_count`.
    fn recent_alerts(&self, max_count: usize) -> Vec<GuiderAlert>;
    /// `GetSettings`: all settings with metadata.
    fn settings(&self) -> Vec<GuiderSettingDescriptor>;
    /// `TrySetSetting`: change a setting by name (value as invariant-culture string).
    fn try_set_setting(&self, name: &str, value: &str) -> Result<(), String>;
    /// `BuildDarkLibrary`: exposures between `min_exposure_s` and `max_exposure_s` (PHD2's
    /// standard steps), `frames_per_exposure` frames each. The guide scope must be covered and
    /// the guider stopped.
    fn build_dark_library<'a>(
        &'a self,
        min_exposure_s: f64,
        max_exposure_s: f64,
        frames_per_exposure: u32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuiderError>>;
}

// ------------------------------------------------------------------------------ Guiding Coach

/// Prefix of a trial's action id for [`GuidingCoachApi::apply_coach_actions`], followed by
/// [`CoachTrial::id`] (e.g. `trial:B`; PINS `AdvancedCoachActions.TrialPrefix`).
pub const COACH_TRIAL_ACTION_PREFIX: &str = "trial:";

/// The Guiding Coach of an in-process guider (PINS `IGuidingCoach`).
///
/// Status updates and live hints also arrive as [`crate::GuiderNotification::Coach`] and
/// [`crate::GuiderNotification::Hint`].
pub trait GuidingCoachApi: AdvancedGuider {
    /// `StartCoach`: starts a session in the background (`None` = all steps with the default
    /// durations). A rejection (`coach.busy`, `coach.notConnected`, `coach.nearPole`) is
    /// reported in the result only.
    fn start_coach(&self, options: Option<CoachOptions>) -> CoachStartResult;
    /// `SkipCoachStep`: skips the running step; false when none runs.
    fn skip_coach_step(&self) -> bool;
    /// `CancelCoach`: cancels the session (temporary settings are restored); false when none
    /// runs.
    fn cancel_coach(&self) -> bool;
    /// `GetCoachStatus`: status of the running or last session (phase `Idle` before the first).
    fn coach_status(&self) -> CoachStatus;
    /// `ApplyCoachActions`: applies the setting changes of findings, live hints or trials
    /// (`trial:<id>`) and persists them in the guider settings.
    ///
    /// # Errors
    /// Why nothing was applied (not connected, unknown id, nothing to apply, a setting was
    /// refused).
    fn apply_coach_actions<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<(), String>>;
    /// `GetCoachHistory`: stored reports of the active profile, newest first.
    fn coach_history(&self, max_count: usize) -> BoxFuture<'_, Vec<CoachReport>>;
    /// `DismissHint`: hides a live hint for the rest of the guiding session (a one-time hint for
    /// good); false for an unknown id.
    fn dismiss_hint(&self, id: &str) -> bool;
}

// ------------------------------------------------------------------------------ incidents

/// The recorded incidents and the flight recorder's storage budget (PINS
/// `AdvancedIncidentList`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentList {
    /// Newest first; plain summaries.
    pub incidents: Vec<GuideIncidentSummary>,
    /// False when the recorder is turned off in the settings.
    pub enabled: bool,
    /// Id of the incident being recorded right now.
    pub recording_id: Option<String>,
    /// Storage used by the real incidents, bytes.
    pub used_bytes: i64,
    /// Storage allowed for the real incidents, bytes.
    pub budget_bytes: i64,
    /// Most real incidents kept.
    pub max_incidents: i32,
    /// Storage used by the simulator incidents, bytes.
    pub simulator_used_bytes: i64,
    /// Storage allowed for the simulator incidents, bytes.
    pub simulator_budget_bytes: i64,
}

/// Where an incident was recorded (PINS `AdvancedIncidentTags`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentTags {
    /// Profile id.
    pub profile_id: Option<String>,
    /// Profile name.
    pub profile_name: Option<String>,
    /// Guide camera.
    pub guide_camera: Option<String>,
    /// Mount (`Simulator`, `ST4` or the mount's name).
    pub mount: Option<String>,
    /// Recorded with the simulator.
    pub simulator: bool,
    /// Guide camera scale, arcsec/px.
    pub pixel_scale: f64,
    /// Imaging camera scale, arcsec/px.
    pub imaging_scale: Option<f64>,
}

/// An incident without its frames (PINS `AdvancedIncidentSummary`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentSummary {
    /// Id (`yyyyMMdd-HHmmss-Kind`).
    pub id: String,
    /// First recorded moment.
    pub start: Timestamp,
    /// Last recorded moment.
    pub end: Timestamp,
    /// Kind of the first trigger: `StarLost`, `Runaway`, `MountNotResponding`,
    /// `SettleTimeout`, `CameraFailure`, `MountPaused`, `CalibrationFailed`, `PulseLimited`,
    /// `PulseOutputFailed`, `DecFlipCorrected`, `Spike` or `Manual`.
    pub kind: String,
    /// All trigger kinds, in order of appearance.
    pub kinds: Vec<String>,
    /// How often the first kind happened.
    pub occurrences: i32,
    /// True when a repeat joined the incident.
    pub ongoing: bool,
    /// recording, recovered, stopped, cap or manual.
    pub end_reason: String,
    /// Kept out of the budget rotation.
    pub kept: bool,
    /// Size on disk, bytes.
    pub size_bytes: i64,
    /// Frames recorded.
    pub frame_count: i32,
    /// Why the frame images are missing: `None`, `diskSpace` or `budget`.
    pub frames_omitted: Option<String>,
    /// Note of a manual mark.
    pub note: Option<String>,
    /// Likely cause (see [`GuideIncidentDiagnosis::cause`]); `None` while recording.
    pub cause: Option<String>,
    /// Where it was recorded.
    pub tags: GuideIncidentTags,
}

/// A recorded incident with triggers, timeline, diagnosis and per-frame telemetry (PINS
/// `AdvancedIncident`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncident {
    /// The summary fields.
    #[serde(flatten)]
    pub summary: GuideIncidentSummary,
    /// What started or joined the incident.
    pub triggers: Vec<GuideIncidentTrigger>,
    /// Timeline marks: trigger, recovered, note, gap, end.
    pub markers: Vec<GuideIncidentMarker>,
    /// The likely cause and its evidence; `None` while recording.
    pub diagnosis: Option<GuideIncidentDiagnosis>,
    /// Guide camera sensor width, px.
    pub sensor_width: i32,
    /// Guide camera sensor height, px.
    pub sensor_height: i32,
    /// Binning of the context images.
    pub context_binning: i32,
    /// Star search region half-size, sensor px.
    pub search_region_px: i32,
    /// Per-frame telemetry, oldest first.
    pub frames: Vec<GuideIncidentFrame>,
}

/// Something that started or joined an incident (PINS `AdvancedIncidentTrigger`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentTrigger {
    /// Time.
    pub time: Timestamp,
    /// Incident kind.
    pub kind: String,
    /// Alert code when an alert triggered it.
    pub code: Option<i32>,
    /// Alert code name.
    pub code_name: Option<String>,
    /// Message.
    pub message: String,
    /// Details.
    pub detail: Option<String>,
    /// Frame.
    pub frame: Option<i64>,
}

/// A mark on an incident's timeline (PINS `AdvancedIncidentMarker`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentMarker {
    /// Time.
    pub time: Timestamp,
    /// Frame.
    pub frame: Option<i64>,
    /// trigger, recovered, note, gap or end.
    #[serde(rename = "type")]
    pub marker_type: String,
    /// Text.
    pub text: Option<String>,
}

/// The likely cause of an incident (PINS `AdvancedIncidentDiagnosis`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentDiagnosis {
    /// clouds, dew, fieldJump, guideStarOnly, driftTooFast, mountNotMoving,
    /// calibrationMismatch, mountMoved, camera, periodicSpike or unclear.
    pub cause: String,
    /// English text (UIs localise by `cause` and `parameters`).
    pub message: String,
    /// Parameters of the text.
    pub parameters: ParamMap,
    /// The evidence.
    pub evidence: Vec<GuideIncidentEvidence>,
}

/// One piece of evidence of a diagnosis (PINS `AdvancedIncidentEvidence`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentEvidence {
    /// Stable code for localisation.
    pub code: String,
    /// English text.
    pub message: String,
    /// Parameters of the text.
    pub parameters: ParamMap,
    /// The frame it points at.
    pub frame: Option<i64>,
}

/// Telemetry of one incident frame (PINS `AdvancedIncidentFrame`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# DTO")]
pub struct GuideIncidentFrame {
    /// Frame number.
    pub frame: i64,
    /// Time.
    pub timestamp: Timestamp,
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Guider state name.
    pub state: String,
    /// Settling.
    pub settling: bool,
    /// Dithering.
    pub dithering: bool,
    /// Star found.
    pub star_found: bool,
    /// The primary star's position was estimated from the other stars.
    pub primary_estimated: bool,
    /// Tracker status when the star was not found.
    pub lost_status: Option<String>,
    /// Lock position x, sensor px.
    pub lock_x: Option<f64>,
    /// Lock position y, sensor px.
    pub lock_y: Option<f64>,
    /// Star x, sensor px.
    pub star_x: Option<f64>,
    /// Star y, sensor px.
    pub star_y: Option<f64>,
    /// Offset from the lock position, camera x, px.
    pub dx: Option<f64>,
    /// Offset from the lock position, camera y, px.
    pub dy: Option<f64>,
    /// RA error, guide px.
    pub ra_distance_raw: Option<f64>,
    /// Dec error, guide px.
    pub dec_distance_raw: Option<f64>,
    /// RA error, arcsec.
    pub ra_arcsec: Option<f64>,
    /// Dec error, arcsec.
    pub dec_arcsec: Option<f64>,
    /// Total error, arcsec.
    pub total_arcsec: Option<f64>,
    /// RA pulse, ms.
    pub ra_duration: i32,
    /// RA pulse direction (East/West, empty without a pulse).
    pub ra_direction: String,
    /// Dec pulse, ms.
    pub dec_duration: i32,
    /// Dec pulse direction (North/South, empty without a pulse).
    pub dec_direction: String,
    /// RA pulse cut to the maximum.
    pub ra_limited: bool,
    /// Dec pulse cut to the maximum.
    pub dec_limited: bool,
    /// SNR.
    pub snr: Option<f64>,
    /// Star mass, ADU.
    pub star_mass: Option<f64>,
    /// Half-flux diameter, px.
    pub hfd: Option<f64>,
    /// The stars of the frame.
    pub stars: Vec<crate::StarInfo>,
    /// Mount tracking (`None` = unknown).
    pub mount_tracking: Option<bool>,
    /// Mount slewing.
    pub mount_slewing: Option<bool>,
    /// Mount parked.
    pub mount_parked: Option<bool>,
    /// Pier side.
    pub pier_side: Option<String>,
    /// Mount RA, hours.
    pub right_ascension_hours: Option<f64>,
    /// Mount Dec, degrees.
    pub declination_deg: Option<f64>,
    /// Calibration step direction while calibrating.
    pub calibration_direction: Option<String>,
    /// Calibration step number.
    pub calibration_step: Option<i32>,
    /// A context image was kept.
    pub has_context: bool,
    /// A key image was kept.
    pub has_key: bool,
    /// Star crops kept.
    pub crops: i32,
}

/// A stored image of an incident frame (PINS `AdvancedIncidentImage`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentImage {
    /// Frame number.
    pub frame: i64,
    /// context, key or crop.
    pub kind: String,
    /// Crops: index of the star in the frame's star list; 0 otherwise.
    pub star: i32,
    /// Left edge, sensor px (0 for context and key images).
    pub x0: i32,
    /// Top edge, sensor px.
    pub y0: i32,
    /// Width in the image's own pixels.
    pub width: i32,
    /// Height in the image's own pixels.
    pub height: i32,
    /// One pixel covers `binning` × `binning` sensor pixels.
    pub binning: i32,
    /// Always 16.
    pub bit_depth: i32,
    /// Row-major 16-bit pixels.
    pub pixels: Vec<u16>,
}

/// What happened to an incident ([`GuideIncidentEvent::action`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuideIncidentAction {
    /// Recording began.
    Started,
    /// Written (also after an ongoing incident was extended).
    Saved,
    /// Deleted.
    Deleted,
}

/// Payload of the incident event (PINS `AdvancedIncidentEvent`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentEvent {
    /// started, saved or deleted.
    pub action: GuideIncidentAction,
    /// Incident id.
    pub id: String,
    /// The incident as a summary; `None` for deleted.
    pub summary: Option<GuideIncidentSummary>,
}

/// The flight recorder of an in-process guider (PINS `IGuideIncidentRecorder`). Incidents stay
/// readable while the guider is disconnected. The calls do their file I/O on the blocking pool.
///
/// Changes also arrive as [`crate::GuiderNotification::Incident`].
pub trait GuideIncidentRecorder: AdvancedGuider {
    /// `GetIncidents`: the incidents (newest first) and the storage budget.
    fn incidents(&self) -> BoxFuture<'_, GuideIncidentList>;
    /// `GetIncident`: one incident with its frames; `None` for an unknown id.
    fn incident<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Option<GuideIncident>>;
    /// `GetIncidentImage`: the `context` or `key` image of a frame; `None` when there is none.
    fn incident_image<'a>(
        &'a self,
        id: &'a str,
        kind: &'a str,
        frame: i64,
    ) -> BoxFuture<'a, Option<GuideIncidentImage>>;
    /// `GetIncidentCrops`: the star crops of a frame.
    fn incident_crops<'a>(
        &'a self,
        id: &'a str,
        frame: i64,
    ) -> BoxFuture<'a, Vec<GuideIncidentImage>>;
    /// `SetIncidentKept`: keeps an incident out of the budget rotation (or releases it); false
    /// for an unknown id.
    fn set_incident_kept<'a>(&'a self, id: &'a str, kept: bool) -> BoxFuture<'a, bool>;
    /// `DeleteIncident`: false for an unknown id.
    fn delete_incident<'a>(&'a self, id: &'a str) -> BoxFuture<'a, bool>;
    /// `DeleteAllIncidents`: deletes every incident that is not kept; returns how many.
    fn delete_all_incidents(&self) -> BoxFuture<'_, usize>;
    /// `MarkIncident`: records the last 2 minutes and the next 30 s as a manual incident with
    /// an optional note (or marks the one being recorded); returns its id.
    ///
    /// # Errors
    /// Why nothing was marked (not connected, recorder off, not guiding or calibrating).
    fn mark_incident<'a>(&'a self, note: Option<&'a str>) -> BoxFuture<'a, Result<String, String>>;
    /// `WriteIncidentArchive`: writes the incident as a zip (`incident.json`, the FITS images,
    /// `settings.json`, `guide-log.txt`, `app-log.txt`, `README.txt`) to `out`, which needs no
    /// seeking (e.g. a pipe to an HTTP response). False for an unknown id (nothing is written)
    /// or when writing fails.
    fn write_incident_archive<'a>(
        &'a self,
        id: &'a str,
        out: Box<dyn std::io::Write + Send>,
    ) -> BoxFuture<'a, bool>;
}
