// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native guider M7 DTOs: Guiding Coach (`/guider/coach*`, topics `guider.coach` and
//! `guider.hint`), the incident flight recorder (`/guider/incidents*`, topic `guider.incident`),
//! the learning state of the guide algorithms (`/guider/algorithms`) and guider notes (topic
//! `guider.note`).
//!
//! The coach and incident shapes follow PINS' `AdvancedCoach*` and `AdvancedIncident*` models
//! property by property (field names, string constants such as phases, codes and severities).
//! UIs localise from the stable `code`/`messageCode` and their `parameters`; the English
//! `message` fields are fallbacks.

use std::collections::BTreeMap;

use crate::{GuideStarDto, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Parameters of a localisable text (`Dictionary<string, object?>` in PINS): JSON numbers,
/// strings, booleans or null.
pub type ParamsDto = BTreeMap<String, serde_json::Value>;

// ---------------------------------------------------------------------------- Guiding Coach

/// Body of `POST /guider/coach`: options of a coach session. Omitted fields take the defaults.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoachStartRequest {
    /// Steps to run: `CameraCheck`, `Drift`, `MountResponse`, `Trials` (the report is always
    /// built). Omitted or empty = all.
    #[serde(default)]
    pub steps: Option<Vec<String>>,
    /// Camera check exposures, seconds (0.01..30, at most 12); default 1, 2, 3 s.
    #[serde(default)]
    pub exposure_seconds: Option<Vec<f64>>,
    /// Camera check gains (at most 12); default: the current gain plus two spread over the
    /// camera's gain range.
    #[serde(default)]
    pub gains: Option<Vec<i32>>,
    /// Frames per exposure × gain combination (3..50, default 5).
    #[serde(default)]
    pub frames_per_combination: Option<i32>,
    /// Drift measurement, seconds (120..1800, default 180).
    #[serde(default)]
    pub drift_seconds: Option<f64>,
    /// Guided time per trial after settling, seconds (30..600, default 120).
    #[serde(default)]
    pub trial_seconds: Option<f64>,
    /// Guide with the current settings again after the trials (default true).
    #[serde(default)]
    pub repeat_baseline: Option<bool>,
    /// Also try shorter exposures when the current one is 1.5 s or longer (default true).
    #[serde(default)]
    pub exposure_trial: Option<bool>,
    /// Calibrate when a step needs a calibration and none is valid (default true).
    #[serde(default)]
    pub allow_calibration: Option<bool>,
}

/// Status of the running or last coach session (`GET /guider/coach`, topic `guider.coach`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachStatusDto {
    /// `Idle`, `Running`, `Complete`, `Cancelled` or `Failed`.
    pub phase: String,
    /// Failure, rejection or interruption reason (English).
    pub message: Option<String>,
    /// Stable code of `message` (e.g. `coach.interrupted`, `coach.notConnected`).
    pub message_code: Option<String>,
    /// Parameters of `messageCode`.
    #[schema(value_type = Object)]
    pub message_parameters: ParamsDto,
    /// Session id.
    pub session_id: Option<String>,
    /// Session start.
    pub started_at: Option<Timestamp>,
    /// Running step: `CameraCheck`, `Calibrating`, `Drift`, `MountResponse`, `Trials` or
    /// `Report`; null when not running.
    pub step: Option<String>,
    /// Per-step status.
    pub steps: Vec<CoachStepStatusDto>,
    /// Overall progress, 0..1.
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
    pub camera: Option<CoachCameraCheckDto>,
    /// Drift measurement.
    pub drift: Option<CoachDriftDto>,
    /// Mount response.
    pub response: Option<CoachResponseDto>,
    /// Trials.
    pub trials: Vec<CoachTrialDto>,
    /// Findings so far (all steps).
    pub findings: Vec<CoachFindingDto>,
    /// The report, once the session completed.
    pub report: Option<CoachReportDto>,
}

/// Status of one coach step.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachStepStatusDto {
    /// `CameraCheck`, `Drift`, `MountResponse` or `Trials`.
    pub name: String,
    /// `Pending`, `Running`, `Done`, `Skipped` or `Failed`.
    pub state: String,
    /// English sub-phase text; UIs render `detailCode`.
    pub detail: Option<String>,
    /// Sub-phase code (e.g. `drift.measuring`).
    pub detail_code: Option<String>,
    /// Parameters of `detailCode`.
    #[schema(value_type = Object)]
    pub detail_parameters: ParamsDto,
    /// Step progress, 0..1.
    pub progress: f64,
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Estimated time, s.
    pub estimated_seconds: f64,
    /// Message (English).
    pub message: Option<String>,
    /// Message code.
    pub message_code: Option<String>,
    /// Message parameters.
    #[schema(value_type = Object)]
    pub message_parameters: ParamsDto,
}

/// Result of `POST /guider/coach`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachStartResultDto {
    /// The session started (a rejected start is answered with a problem document).
    pub accepted: bool,
    /// Rejection reason (English).
    pub message: Option<String>,
    /// Rejection code (`coach.busy`, `coach.notConnected`, `coach.nearPole`).
    pub message_code: Option<String>,
    /// Rejection parameters.
    #[schema(value_type = Object)]
    pub message_parameters: ParamsDto,
    /// Status after the call.
    pub status: CoachStatusDto,
}

/// Camera check results.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachCameraCheckDto {
    /// One result per exposure × gain combination.
    pub results: Vec<CoachCameraResultDto>,
    /// The recommended combination.
    pub recommended: Option<CoachCameraResultDto>,
}

/// One exposure × gain combination of the camera check.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachCameraResultDto {
    /// Exposure, s.
    pub exposure_seconds: f64,
    /// Gain (-1 = camera default).
    pub gain: i32,
    /// Frames taken.
    pub frames: i32,
    /// Star SNR.
    pub snr: Option<f64>,
    /// Half-flux diameter of the primary star, px.
    pub hfd: Option<f64>,
    /// Usable stars.
    pub stars: i32,
    /// The star saturated.
    pub saturated: bool,
    /// Centroid scatter of the primary star (linear drift removed), px.
    pub jitter_px: Option<f64>,
    /// Centroid scatter, arcsec.
    pub jitter_arcsec: Option<f64>,
    /// Usable for guiding.
    pub feasible: bool,
    /// `saturated`, `lowSnr` or `noStar`; null when feasible.
    pub reason: Option<String>,
}

/// One drift sample: mount-axis positions relative to the start.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachSampleDto {
    /// Time since the start, s.
    pub t: f64,
    /// RA position, arcsec.
    pub ra: f64,
    /// Dec position, arcsec.
    pub dec: f64,
}

/// Drift measurement of the coach.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachDriftDto {
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// Target duration, s.
    pub target_seconds: f64,
    /// Mount-axis positions relative to the start (empty in the history).
    pub samples: Vec<CoachSampleDto>,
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
    /// Period of the periodic-error fit, s.
    pub periodic_error_period_seconds: Option<f64>,
    /// Amplitude (half peak-to-peak) of the periodic error, arcsec.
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
    /// Share of gust-like frame-to-frame jumps, 0..100.
    pub gust_percent: Option<f64>,
}

/// Mount response measured by the coach.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachResponseDto {
    /// Dec backlash, ms of pulse.
    pub backlash_ms: Option<f64>,
    /// Dec backlash, arcsec.
    pub backlash_arcsec: Option<f64>,
    /// `Measured`, `None`, `Unreliable`, `Skipped`, or `Measuring` while running.
    pub backlash_state: Option<String>,
    /// Dec position (arcsec) against cumulative pulse time (ms) of the backlash test.
    pub backlash_points: Vec<CoachPointDto>,
    /// Lost motion at a reversal after a long move, ms.
    pub large_move_backlash_ms: Option<f64>,
    /// Lost motion at a reversal after a long move, arcsec.
    pub large_move_backlash_arcsec: Option<f64>,
    /// Pulse of the reversal-test step whose reversals moved the star, ms.
    pub reversal_pulse_ms: Option<i32>,
    /// Evaluated reversals of all ladder steps.
    pub reversal_moves: Vec<CoachPulseDto>,
    /// Test pulses.
    pub pulses: Vec<CoachPulseDto>,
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
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachPointDto {
    /// X.
    pub x: f64,
    /// Y.
    pub y: f64,
}

/// One coach test pulse.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachPulseDto {
    /// `West`, `East`, `North` or `South`.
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

/// One coach trial.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachTrialDto {
    /// `A` (current), `B` (suggestion), `C` (variant), `E`/`E2` (shorter exposures), `A2`
    /// (current again).
    pub id: String,
    /// `current`, `suggestion`, `variant`, `exposure` or `currentRepeat`.
    pub kind: String,
    /// Settings that differ from the current ones.
    pub settings: Vec<CoachSettingChangeDto>,
    /// `Pending`, `Settling`, `Running`, `Done`, `Skipped` or `Failed`.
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

/// A guider setting change suggested by the coach (values are invariant-culture strings).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoachSettingChangeDto {
    /// Setting name (see `GET /guider/settings`).
    pub name: String,
    /// New value.
    pub value: String,
    /// Value before the change.
    pub current_value: Option<String>,
}

/// A finding of a coach step, or a live hint while guiding (topic `guider.hint`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachFindingDto {
    /// Unique within a session or report; the action id for `POST /guider/coach/actions`.
    pub id: String,
    /// Stable code for localised texts (e.g. `drift.polarAlignment`, `hint.raOscillation`).
    pub code: String,
    /// `CameraCheck`, `Drift`, `MountResponse`, `Trials`, `Report` or `Live`.
    pub step: String,
    /// `good`, `info`, `warning` or `problem`.
    pub severity: String,
    /// Parameters of the text.
    #[schema(value_type = Object)]
    pub parameters: ParamsDto,
    /// Estimated total RMS improvement if fixed, arcsec.
    pub impact_arcsec: Option<f64>,
    /// Setting changes applied by the action (empty for advice only).
    pub changes: Vec<CoachSettingChangeDto>,
    /// The changes were applied.
    pub applied: bool,
    /// English fallback text.
    pub message: String,
    /// When it was found.
    pub timestamp: Timestamp,
    /// Live hints: when the hint stops being shown.
    pub expires_at: Option<Timestamp>,
}

/// Report of a completed coach session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoachReportDto {
    /// Report id.
    pub id: String,
    /// When it was made.
    pub timestamp: Timestamp,
    /// Observing night (noon to noon, local time), `yyyy-MM-dd`.
    pub night: String,
    /// Profile name.
    pub profile_name: Option<String>,
    /// Guide camera.
    pub camera_name: Option<String>,
    /// Guide focal length, mm.
    pub focal_length_mm: Option<f64>,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Imaging camera scale, arcsec/px.
    pub imaging_scale: Option<f64>,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
    /// Pier side.
    pub pier_side: Option<String>,
    /// Steps that ran.
    pub steps: Vec<String>,
    /// Guided total RMS, arcsec.
    pub guided_rms_arcsec: Option<f64>,
    /// Guided RA RMS, arcsec.
    pub guided_rms_ra_arcsec: Option<f64>,
    /// Guided Dec RMS, arcsec.
    pub guided_rms_dec_arcsec: Option<f64>,
    /// Source of the guided RMS: `trials`, `window` or `none`.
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
    /// `excellent`, `good`, `fair`, `poor` or `unknown`.
    pub grade: String,
    /// Guided RMS / imaging scale (guided RMS in arcsec without an imaging scale).
    pub grade_ratio: Option<f64>,
    /// Ranked action ids (warning and problem findings, biggest impact first).
    pub actions: Vec<String>,
    /// All findings.
    pub findings: Vec<CoachFindingDto>,
    /// Camera check.
    pub camera: Option<CoachCameraCheckDto>,
    /// Drift measurement.
    pub drift: Option<CoachDriftDto>,
    /// Mount response.
    pub response: Option<CoachResponseDto>,
    /// Trials.
    pub trials: Vec<CoachTrialDto>,
}

/// Body of `POST /guider/coach/actions`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoachActionsRequest {
    /// Finding or hint ids, or `trial:<id>` for a trial's settings.
    pub ids: Vec<String>,
}

/// Query of `GET /guider/coach/history`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct CoachHistoryQuery {
    /// Most reports (default 20, max 200).
    pub max: Option<u32>,
}

impl CoachHistoryQuery {
    /// Effective maximum: default 20, clamped to 1..=200.
    #[must_use]
    pub fn effective_max(&self) -> u32 {
        self.max.unwrap_or(20).clamp(1, 200)
    }
}

// ---------------------------------------------------------------------------- incidents

/// Body of `GET /guider/incidents`: the incidents and the recorder's storage budget.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentListDto {
    /// Newest first.
    pub incidents: Vec<GuideIncidentSummaryDto>,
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
    /// Storage used by simulator incidents, bytes.
    pub simulator_used_bytes: i64,
    /// Storage allowed for simulator incidents, bytes.
    pub simulator_budget_bytes: i64,
}

/// Where an incident was recorded.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentTagsDto {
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

/// An incident without its frames.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentSummaryDto {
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
    /// A repeat joined the incident.
    pub ongoing: bool,
    /// `recording`, `recovered`, `stopped`, `cap` or `manual`.
    pub end_reason: String,
    /// Kept out of the budget rotation.
    pub kept: bool,
    /// Size on disk, bytes.
    pub size_bytes: i64,
    /// Frames recorded.
    pub frame_count: i32,
    /// Why the frame images are missing: `diskSpace` or `budget`; null when present.
    pub frames_omitted: Option<String>,
    /// Note of a manual mark.
    pub note: Option<String>,
    /// Likely cause (see the diagnosis); null while recording.
    pub cause: Option<String>,
    /// Where it was recorded.
    pub tags: GuideIncidentTagsDto,
}

/// A recorded incident with triggers, timeline, diagnosis and per-frame telemetry
/// (`GET /guider/incidents/{id}`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentDto {
    /// The summary fields.
    #[serde(flatten)]
    pub summary: GuideIncidentSummaryDto,
    /// What started or joined the incident.
    pub triggers: Vec<GuideIncidentTriggerDto>,
    /// Timeline marks.
    pub markers: Vec<GuideIncidentMarkerDto>,
    /// The likely cause and its evidence; null while recording.
    pub diagnosis: Option<GuideIncidentDiagnosisDto>,
    /// Guide camera sensor width, px.
    pub sensor_width: i32,
    /// Guide camera sensor height, px.
    pub sensor_height: i32,
    /// Binning of the context images.
    pub context_binning: i32,
    /// Star search region half-size, sensor px.
    pub search_region_px: i32,
    /// Per-frame telemetry, oldest first.
    pub frames: Vec<GuideIncidentFrameDto>,
}

/// Something that started or joined an incident.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentTriggerDto {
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

/// A mark on an incident's timeline.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentMarkerDto {
    /// Time.
    pub time: Timestamp,
    /// Frame.
    pub frame: Option<i64>,
    /// `trigger`, `recovered`, `note`, `gap` or `end`.
    #[serde(rename = "type")]
    pub marker_type: String,
    /// Text.
    pub text: Option<String>,
}

/// The likely cause of an incident.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentDiagnosisDto {
    /// `clouds`, `dew`, `fieldJump`, `guideStarOnly`, `driftTooFast`, `mountNotMoving`,
    /// `calibrationMismatch`, `mountMoved`, `camera`, `periodicSpike` or `unclear`.
    pub cause: String,
    /// English text (UIs localise by `cause` and `parameters`).
    pub message: String,
    /// Parameters of the text.
    #[schema(value_type = Object)]
    pub parameters: ParamsDto,
    /// The evidence.
    pub evidence: Vec<GuideIncidentEvidenceDto>,
}

/// One piece of evidence of a diagnosis.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentEvidenceDto {
    /// Stable code for localisation.
    pub code: String,
    /// English text.
    pub message: String,
    /// Parameters of the text.
    #[schema(value_type = Object)]
    pub parameters: ParamsDto,
    /// The frame it points at.
    pub frame: Option<i64>,
}

/// Telemetry of one incident frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors PINS AdvancedIncidentFrame"
)]
pub struct GuideIncidentFrameDto {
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
    /// RA pulse direction (`East`/`West`, empty without a pulse).
    pub ra_direction: String,
    /// Dec pulse, ms.
    pub dec_duration: i32,
    /// Dec pulse direction (`North`/`South`, empty without a pulse).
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
    pub stars: Vec<GuideStarDto>,
    /// Mount tracking (null = unknown).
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
    /// A context image was kept (`.../images/context`).
    pub has_context: bool,
    /// A key image was kept (`.../images/key`).
    pub has_key: bool,
    /// Star crops kept (`.../crops`).
    pub crops: i32,
}

/// A stored image of an incident frame: a star crop of `GET .../crops`, or the metadata
/// (`X-*` headers) of the PNG served by `GET .../images/{kind}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentImageDto {
    /// Frame number.
    pub frame: i64,
    /// `context`, `key` or `crop`.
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
    /// Bits per sample (16).
    pub bit_depth: i32,
    /// Row-major 16-bit samples.
    pub pixels: Vec<u16>,
}

/// What happened to an incident.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GuideIncidentActionDto {
    /// Recording began.
    Started,
    /// Written (also after an ongoing incident was extended or its kept flag changed).
    Saved,
    /// Deleted.
    Deleted,
}

/// Payload of topic `guider.incident`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentEventDto {
    /// `started`, `saved` or `deleted`.
    pub action: GuideIncidentActionDto,
    /// Incident id.
    pub id: String,
    /// The incident as a summary; null for `deleted`.
    pub summary: Option<GuideIncidentSummaryDto>,
}

/// Body of `PUT /guider/incidents/{id}/kept`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuideIncidentKeptRequest {
    /// Keep the incident out of the budget rotation (false releases it).
    pub kept: bool,
}

/// Body of `POST /guider/incidents/mark`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuideIncidentMarkRequest {
    /// Optional note (at most 500 characters).
    #[serde(default)]
    pub note: Option<String>,
}

/// Result of `POST /guider/incidents/mark`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentMarkedDto {
    /// Id of the manual incident, or of the incident being recorded that got the mark.
    pub id: String,
}

/// Result of `DELETE /guider/incidents`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuideIncidentsDeletedDto {
    /// Incidents deleted (kept incidents stay).
    pub deleted: u32,
}

/// Image kinds of `GET /guider/incidents/{id}/frames/{frame}/images/{kind}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GuideIncidentImageKind {
    /// The binned full frame.
    Context,
    /// The unbinned region around the guide star.
    Key,
}

impl GuideIncidentImageKind {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Key => "key",
        }
    }
}

// ---------------------------------------------------------------------------- algorithms

/// Body of `GET /guider/algorithms`: what the learning parts of the guider know.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideAlgorithmsDto {
    /// RA algorithm state, for algorithms that learn (Predictive).
    pub ra: Option<GuideAlgorithmStateDto>,
    /// Dec algorithm state, for algorithms that learn (Predictive).
    pub dec: Option<GuideAlgorithmStateDto>,
    /// Dec direction and drift in Dec guide mode Drift; null otherwise.
    pub dec_drift: Option<DecDriftStateDto>,
    /// Dec backlash play model while it compensates; null otherwise.
    pub dec_backlash: Option<DecBacklashStateDto>,
}

/// State of a learning guide algorithm on one axis.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideAlgorithmStateDto {
    /// Algorithm name, e.g. `Predictive`.
    pub name: String,
    /// `Learning` or `Adapted`.
    pub phase: String,
    /// Learning progress, 0..1.
    pub progress: f64,
    /// Guide frames learned from since the algorithm started.
    pub frames_learned: i32,
    /// Share of each frame's measurement the algorithm follows, 0..1.
    pub gain: f64,
    /// Measurement noise per frame (seeing and centroid), σ, px.
    pub seeing_px: f64,
    /// The same, arcsec.
    pub seeing_arcsec: f64,
    /// The mount's own random motion per frame, σ, px.
    pub wander_px: f64,
    /// The same, arcsec.
    pub wander_arcsec: f64,
    /// Predicted drift corrected in advance, px/min.
    pub drift_px_per_min: f64,
    /// The same, arcsec/min.
    pub drift_arcsec_per_min: f64,
    /// Recent prediction error relative to the long-run one.
    pub fit: Option<f64>,
    /// Times the algorithm switched to a better-fitting model.
    pub model_changes: i32,
    /// Guide frames since the last model change.
    pub frames_since_model_change: Option<i32>,
    /// Periodic error of the RA worm; null on Dec.
    pub periodic_error: Option<PeriodicErrorStateDto>,
}

/// Periodic error of the RA drive as learned by Predictive.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PeriodicErrorStateDto {
    /// `Off`, `Learning`, `Ready`, `Predicting` or `Negligible`.
    pub phase: String,
    /// Learning progress, 0..1, since the last slew, sync or meridian flip.
    pub progress: f64,
    /// The curve is stable like a mechanical periodic error.
    pub stable: bool,
    /// Period, s; null while it is being detected.
    pub period_seconds: Option<f64>,
    /// Teeth of the worm wheel.
    pub worm_teeth: Option<i32>,
    /// Semi-amplitude of the worm fundamental, arcsec.
    pub amplitude_arcsec: Option<f64>,
    /// The same, px.
    pub amplitude_px: Option<f64>,
    /// Share of the prediction in the correction, 0..1.
    pub weight: f64,
}

/// State of Dec guide mode Drift.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecDriftStateDto {
    /// The Dec direction guided now: `North`, `South` or `Both`.
    pub direction: String,
    /// Measured Dec drift, arcsec/min (positive the way North pulses move the mount).
    pub drift_arcsec_per_min: Option<f64>,
    /// Both directions bring back a large error on the side the direction cannot correct.
    pub safety_valve_open: bool,
}

/// State of the Dec backlash play model.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecBacklashStateDto {
    /// Play a reversal from a fully engaged gear takes up, ms of pulse.
    pub full_reversal_ms: f64,
    /// Play left before a North pulse moves the star, ms.
    pub slack_north_ms: Option<f64>,
    /// Play left before a South pulse moves the star, ms.
    pub slack_south_ms: Option<f64>,
    /// `North`, `South`, `Floating` or `Unknown`.
    pub gear: String,
    /// `None`, `Hard`, `Medium`, `Soft` or `Calibrated`.
    pub shape: String,
    /// A calibration measured the shape.
    pub shape_from_calibration: bool,
    /// Dec reversals since the guider was connected.
    pub reversals: i32,
    /// Corrections held back because they would only have crossed the play.
    pub held_corrections: i32,
    /// Take-ups of the play learned from.
    pub learned_take_ups: f64,
    /// Compensation added to the last Dec pulse, ms.
    pub last_compensation_ms: i32,
}

// ---------------------------------------------------------------------------- notes

/// Payload of topic `guider.note`: a note of a learning part of the native guider.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderNoteDto {
    /// Time.
    pub at: Timestamp,
    /// What wrote it: `predictive`, `decDirection`, `pulseModel`, `decPlayProbe` or
    /// `playModel`.
    pub source: String,
    /// Axis (`Ra`, `Dec`) of a Predictive note.
    pub axis: Option<String>,
    /// Kind of the note (e.g. Predictive `PeriodicError`, Dec direction `Switch`).
    pub kind: Option<String>,
    /// English text.
    pub message: String,
}
