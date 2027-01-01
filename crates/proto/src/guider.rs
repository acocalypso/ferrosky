// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guider DTOs (`/guider/*` and the `guider.*` event topics).
//!
//! Positions and distances are guide-camera pixels; angles are arcseconds where the field
//! name says so. The internal guider, PHD2, the direct guider and the simulator all report
//! through these types.

use std::collections::BTreeMap;

use crate::{PulseDirectionDto, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

/// Guider implementation (`settings.guiding.source`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum GuiderSourceDto {
    /// Built-in guide engine on the guide camera.
    #[default]
    Internal,
    /// External PHD2.
    Phd2,
    /// Direct guiding (dither by mount pulses, no guide camera).
    Direct,
    /// Built-in engine on simulated frames.
    Simulator,
    /// Read-only mirror of the group leader's guider (M11 followers).
    Peer,
    /// Lacerta MGEN-2 standalone autoguider on a serial port.
    Mgen2,
    /// Lacerta MGEN-3 standalone autoguider through the vendor's library.
    Mgen3,
}

/// Guider state.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum GuiderStateKind {
    /// Not connected.
    #[default]
    Disconnected,
    /// Connecting.
    Connecting,
    /// Connected, no exposures.
    Stopped,
    /// Looping exposures.
    Looping,
    /// Looping with a selected star.
    Selected,
    /// Calibrating.
    Calibrating,
    /// Guiding.
    Guiding,
    /// Star lost while guiding.
    LostLock,
    /// Reacquiring the star.
    Reacquiring,
    /// Guiding paused.
    Paused,
    /// Failed; operator action needed.
    Failed,
    /// A state this version does not know. Ferrosky never sends it.
    #[serde(other)]
    Unknown,
}

/// A position on the guide frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuidePointDto {
    /// X, pixels.
    pub x: f64,
    /// Y, pixels.
    pub y: f64,
}

/// A guide star.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideStarDto {
    /// Centroid X, pixels.
    pub x: f64,
    /// Centroid Y, pixels.
    pub y: f64,
    /// Signal-to-noise ratio.
    pub snr: f64,
    /// Star mass, ADU.
    pub mass: f64,
    /// Half-flux diameter, pixels.
    pub hfd: f64,
    /// Primary guide star.
    pub is_primary: bool,
    /// Used in the multi-star centroid.
    pub used: bool,
    /// Multi-star weight.
    pub weight: f64,
    /// Rejection reason.
    pub reject_reason: Option<String>,
}

/// Guiding RMS (pixels and arcseconds).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuideRmsDto {
    /// RA RMS, pixels.
    pub ra_px: f64,
    /// Dec RMS, pixels.
    pub dec_px: f64,
    /// Total RMS, pixels.
    pub total_px: f64,
    /// RA RMS, arcseconds.
    pub ra_arcsec: f64,
    /// Dec RMS, arcseconds.
    pub dec_arcsec: f64,
    /// Total RMS, arcseconds.
    pub total_arcsec: f64,
    /// RA peak, pixels.
    pub peak_ra_px: f64,
    /// Dec peak, pixels.
    pub peak_dec_px: f64,
    /// Steps in the window.
    pub samples: u32,
}

/// Settle criteria.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettleDto {
    /// Tolerance, guide pixels.
    pub pixels: f64,
    /// Seconds within tolerance.
    pub time_s: f64,
    /// Timeout, seconds.
    pub timeout_s: f64,
}

/// Progress of a running settle.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettleProgressDto {
    /// Distance from the lock position, pixels.
    pub distance_px: f64,
    /// Seconds within tolerance so far.
    pub time_s: f64,
    /// Required seconds within tolerance.
    pub settle_time_s: f64,
    /// Star locked.
    pub star_locked: bool,
}

/// Result of a settle.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettleResultDto {
    /// Settled within the timeout.
    pub success: bool,
    /// Failure reason.
    pub error: Option<String>,
    /// Frames during the settle.
    pub total_frames: u32,
    /// Frames without a star.
    pub dropped_frames: u32,
    /// Duration, seconds.
    pub duration_s: f64,
}

/// Alert severity.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GuiderAlertSeverity {
    /// Informational.
    Info,
    /// Warning.
    Warning,
    /// Critical.
    Critical,
}

/// A guider alert; also the `guider.alert` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderAlertDto {
    /// Time.
    pub at: Timestamp,
    /// Severity.
    pub severity: GuiderAlertSeverity,
    /// Numeric code (0 for PHD2 alerts).
    pub code: i32,
    /// Code name.
    pub code_name: Option<String>,
    /// Title or PHD2 message.
    pub title: String,
    /// Explanation.
    pub explanation: Option<String>,
    /// Suggested fix.
    pub fix: Option<String>,
    /// Detail.
    pub detail: Option<String>,
}

/// The guide star was lost; also the `guider.starLost` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideStarLostDto {
    /// Time.
    pub at: Timestamp,
    /// Frame number.
    pub frame: u64,
    /// Star mass of the failed measurement.
    pub star_mass: f64,
    /// SNR of the failed measurement.
    pub snr: f64,
    /// Average distance before the loss, pixels.
    pub avg_dist_px: f64,
    /// Error code.
    pub error_code: i32,
    /// Diagnosis.
    pub status: String,
}

/// Guide-cycle timing, milliseconds.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuideTimingDto {
    /// Frames per second.
    pub fps: f64,
    /// Average cycle.
    pub cycle_ms: f64,
    /// Average camera time.
    pub camera_ms: f64,
    /// Average processing.
    pub processing_ms: f64,
    /// Average frame-to-pulse latency.
    pub frame_to_pulse_ms: Option<f64>,
    /// Average pulse time.
    pub pulse_ms: f64,
    /// Last processing.
    pub last_processing_ms: f64,
    /// Last frame-to-pulse latency.
    pub last_frame_to_pulse_ms: Option<f64>,
}

/// Body of `GET /guider` (`/guider/state`) and the `guider.state` event.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuiderStateDto {
    /// Active source (`null` = no guider selected).
    pub source: Option<GuiderSourceDto>,
    /// State.
    pub state: GuiderStateKind,
    /// Connected.
    pub connected: bool,
    /// Guide camera (with the user's own name for it) or PHD2 equipment name.
    pub camera_name: Option<String>,
    /// Guide exposure, seconds.
    pub exposure_s: Option<f64>,
    /// Arcseconds per guide pixel.
    pub pixel_scale_arcsec: Option<f64>,
    /// Last processed frame.
    pub frame_number: u64,
    /// RMS over the current window.
    pub rms: Option<GuideRmsDto>,
    /// A settle is in progress.
    pub settling: bool,
    /// Settle progress.
    pub settle: Option<SettleProgressDto>,
    /// Lock position.
    pub lock_position: Option<GuidePointDto>,
    /// Guide star.
    pub star: Option<GuideStarDto>,
    /// Stars used for the centroid.
    pub stars_used: u32,
    /// Calibrated.
    pub calibrated: bool,
    /// Running job (`guider.connect`, `guider.guide`, `guider.dither`, ...).
    pub current_job_id: Option<Uuid>,
    /// Last error.
    pub last_error: Option<String>,
    /// Last alert.
    pub last_alert: Option<GuiderAlertDto>,
    /// Last star-lost diagnosis while guiding.
    pub star_lost: Option<GuideStarLostDto>,
    /// Sequence of the newest step (`GET /guider/steps?after=`).
    pub last_step_seq: u64,
    /// Timing (internal guider).
    pub timing: Option<GuideTimingDto>,
}

/// An individual pulse command from an internal-guider step.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuidePulseTimingDto {
    /// Requested duration, milliseconds.
    pub commanded_ms: u32,
    /// Milliseconds from issue to successful return (`null` on output error).
    pub elapsed_ms: Option<f64>,
}

/// Internal guider timing for one frame and its pulse commands.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideStepTimingDto {
    /// Time to preprocess and measure the frame and compute corrections, in milliseconds.
    pub processing_ms: f64,
    /// Time from frame arrival to the first issued command, in milliseconds.
    pub frame_to_pulse_ms: Option<f64>,
    /// Pulse measurements in command order.
    pub pulses: Vec<GuidePulseTimingDto>,
}

/// One guide step; also the `guider.step` payload.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideStepDto {
    /// Step sequence (strictly increasing per daemon run).
    pub seq: u64,
    /// Frame time.
    pub at: Timestamp,
    /// Seconds since guiding started.
    pub elapsed_s: f64,
    /// Frame number.
    pub frame: u64,
    /// Camera X offset, pixels.
    pub dx: f64,
    /// Camera Y offset, pixels.
    pub dy: f64,
    /// RA distance before the algorithm, pixels.
    pub ra_distance_raw: f64,
    /// Dec distance before the algorithm, pixels.
    pub dec_distance_raw: f64,
    /// RA distance after the algorithm, pixels.
    pub ra_distance_guide: f64,
    /// Dec distance after the algorithm, pixels.
    pub dec_distance_guide: f64,
    /// RA raw distance, arcseconds (`null` without pixel scale).
    pub ra_arcsec: Option<f64>,
    /// Dec raw distance, arcseconds.
    pub dec_arcsec: Option<f64>,
    /// RA pulse direction (`null` = none).
    pub ra_direction: Option<PulseDirectionDto>,
    /// RA pulse, ms.
    pub ra_duration_ms: u32,
    /// RA pulse limited.
    pub ra_limited: bool,
    /// Dec pulse direction.
    pub dec_direction: Option<PulseDirectionDto>,
    /// Dec pulse, ms.
    pub dec_duration_ms: u32,
    /// Dec pulse limited.
    pub dec_limited: bool,
    /// Star mass.
    pub star_mass: f64,
    /// SNR.
    pub snr: f64,
    /// HFD, pixels.
    pub hfd: f64,
    /// Stars used.
    pub stars_used: u32,
    /// Recorded while settling.
    pub settling: bool,
    /// Error code (`null` = ok).
    pub error_code: Option<i32>,
    /// Per-step timings when measured by the internal guider.
    pub timing: Option<GuideStepTimingDto>,
    /// RMS over the current window with this step; only in the `guider.step` event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rms: Option<GuideRmsDto>,
}

/// Query of `GET /guider/steps`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct StepsQuery {
    /// Return steps with `seq > after` (default 0).
    pub after: Option<u64>,
    /// Maximum steps (default 200, max 2000).
    pub limit: Option<u32>,
}

impl StepsQuery {
    /// Effective limit: default 200, clamped to 1..=2000.
    #[must_use]
    pub fn effective_limit(&self) -> u32 {
        self.limit.unwrap_or(200).clamp(1, 2000)
    }
}

/// Body of `GET /guider/steps`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideStepsDto {
    /// Steps, oldest first.
    pub steps: Vec<GuideStepDto>,
    /// Cursor for the next call (`after`).
    pub last_seq: u64,
    /// Steps older than `after` were already dropped from the history ring.
    pub gap: bool,
}

/// Query of `GET /guider/history`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct GuiderHistoryQuery {
    /// Number of most recent steps (default 100, max 2000).
    pub limit: Option<u32>,
}

/// Body of `GET /guider/history`: recent steps plus their RMS, for guide graphs.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderHistoryDto {
    /// Steps, oldest first.
    pub steps: Vec<GuideStepDto>,
    /// RMS over these steps.
    pub rms: Option<GuideRmsDto>,
    /// Arcseconds per guide pixel.
    pub pixel_scale_arcsec: Option<f64>,
}

/// Body of `POST /guider/connection`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuiderConnectionRequest {
    /// Source to connect (`null` = `settings.guiding.source`).
    #[serde(default)]
    pub source: Option<GuiderSourceDto>,
}

/// Body of `POST /guider/start`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuiderStartRequest {
    /// Recalibrate before guiding.
    #[serde(default)]
    pub force_calibration: bool,
    /// Settle criteria (`null` = `settings.guiding.dither.settle`).
    #[serde(default)]
    pub settle: Option<SettleDto>,
}

/// Body of `POST /guider/dither`; absent fields use `settings.guiding.dither`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DitherRequest {
    /// Maximum dither, guide pixels.
    #[serde(default)]
    pub pixels: Option<f64>,
    /// RA only.
    #[serde(default)]
    pub ra_only: Option<bool>,
    /// Settle criteria.
    #[serde(default)]
    pub settle: Option<SettleDto>,
}

/// Body of `POST /guider/settle` (wait for the guider to settle without dithering).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettleRequest {
    /// Settle criteria (`null` = `settings.guiding.dither.settle`).
    #[serde(default)]
    pub settle: Option<SettleDto>,
}

/// Phase of a `guider.settle` event.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SettlePhase {
    /// Settling started.
    Begin,
    /// Progress update.
    Progress,
    /// Settling finished.
    Done,
}

/// Payload of `guider.settle`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderSettleEvent {
    /// Phase.
    pub phase: SettlePhase,
    /// Progress (`progress` phase).
    pub progress: Option<SettleProgressDto>,
    /// Result (`done` phase).
    pub result: Option<SettleResultDto>,
}

/// Body of `PUT /guider/lock-position`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockPositionRequest {
    /// X, pixels.
    pub x: f64,
    /// Y, pixels.
    pub y: f64,
    /// Use the position as is (`false` = snap to the nearest star, PHD2 semantics).
    #[serde(default = "default_true")]
    pub exact: bool,
}

fn default_true() -> bool {
    true
}

/// Body of `POST /guider/star`: select a star (`x`/`y` null = auto-select).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StarSelectRequest {
    /// X, pixels.
    #[serde(default)]
    pub x: Option<f64>,
    /// Y, pixels.
    #[serde(default)]
    pub y: Option<f64>,
}

/// Result of a star selection.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StarSelectionDto {
    /// Selected star.
    pub star: GuideStarDto,
    /// Secondary stars (multi-star).
    pub secondary_stars: u32,
}

/// Query of `GET /guider/star/image` (crop around the guide star).
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct StarImageQuery {
    /// Crop size in pixels (default 32, min 15).
    pub size: Option<u32>,
}

/// One calibration point.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationPointDto {
    /// Move direction.
    pub direction: PulseDirectionDto,
    /// Step index.
    pub step: u32,
    /// X, pixels.
    pub x: f64,
    /// Y, pixels.
    pub y: f64,
}

/// Body of `GET /guider/calibration`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationDto {
    /// Calibrated.
    pub calibrated: bool,
    /// When.
    pub at: Option<Timestamp>,
    /// RA angle, degrees.
    pub ra_angle_deg: Option<f64>,
    /// Dec angle, degrees.
    pub dec_angle_deg: Option<f64>,
    /// RA rate, px/s.
    pub ra_rate_px_per_s: Option<f64>,
    /// Dec rate, px/s.
    pub dec_rate_px_per_s: Option<f64>,
    /// RA rate, arcsec/s.
    pub ra_rate_arcsec_per_s: Option<f64>,
    /// Dec rate, arcsec/s.
    pub dec_rate_arcsec_per_s: Option<f64>,
    /// Orthogonality error, degrees.
    pub orthogonality_error_deg: Option<f64>,
    /// Declination at calibration, degrees.
    pub declination_deg: Option<f64>,
    /// Pier side at calibration.
    pub pier_side: Option<String>,
    /// Binning.
    pub binning: Option<u32>,
    /// RA steps.
    pub ra_steps: Option<u32>,
    /// Dec steps.
    pub dec_steps: Option<u32>,
    /// Last issue.
    pub last_issue: Option<String>,
    /// Dec reversal after a flip required.
    pub dec_flip_required: bool,
    /// Points.
    pub points: Vec<CalibrationPointDto>,
}

/// Payload of `guider.frame` (opt-in) and metadata of `GET /guider/frame`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideFrameDto {
    /// Current guide frame as a transient image resource, when available.
    pub image_id: Option<Uuid>,
    /// Frame number.
    pub frame: u64,
    /// Exposure start.
    pub at: Timestamp,
    /// Width, pixels.
    pub width: u32,
    /// Height, pixels.
    pub height: u32,
    /// Bits per pixel.
    pub bit_depth: u32,
    /// Lock position.
    pub lock_position: Option<GuidePointDto>,
    /// Stars with overlays.
    pub stars: Vec<GuideStarDto>,
}

/// One editable guider setting (internal guider).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderSettingDto {
    /// Key.
    pub name: String,
    /// Label.
    pub label: String,
    /// Group.
    pub group: String,
    /// Description.
    pub description: String,
    /// `bool`, `int`, `double`, `enum` or `action`.
    #[serde(rename = "type")]
    pub type_: String,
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
    /// Needs a reconnect.
    pub requires_reconnect: bool,
    /// Basic view.
    pub basic: bool,
    /// Controlling setting.
    pub depends_on: Option<String>,
    /// Values of `dependsOn` for which this applies.
    pub applies_to: Option<Vec<String>>,
}

/// Body of `GET /guider/settings`: algorithm and engine parameters of the active guider.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuiderSettingsDto {
    /// Source the settings belong to.
    pub source: GuiderSourceDto,
    /// Settings.
    pub items: Vec<GuiderSettingDto>,
}

/// Body of `PATCH /guider/settings`: name → value (invariant-culture string).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuiderSettingsPatch {
    /// New values.
    pub values: BTreeMap<String, String>,
}

/// Body of `POST /guider/dark-library` (job).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DarkLibraryRequest {
    /// Shortest exposure, seconds.
    pub min_exposure_s: f64,
    /// Longest exposure, seconds.
    pub max_exposure_s: f64,
    /// Frames per exposure (default 5).
    #[serde(default = "default_dark_frames")]
    pub frames_per_exposure: u32,
}

fn default_dark_frames() -> u32 {
    5
}

/// Body of `GET /guider/dark-library`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DarkLibraryDto {
    /// A library for the current guide camera exists.
    pub available: bool,
    /// Exposures in the library, seconds.
    pub exposures_s: Vec<f64>,
    /// Loaded from the PHD2 `darks_defects` folder.
    pub from_phd2: bool,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Status text.
    pub status: Option<String>,
}

/// One guide log file (`GET /guider/logs`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogFileDto {
    /// File name; the key of the other `/guider/logs/{name}` routes.
    pub name: String,
    /// `guide` or `debug`.
    pub kind: String,
    /// Size, bytes.
    pub size_bytes: u64,
    /// Last modified.
    pub modified_at: Timestamp,
    /// The night (`yyyy-MM-dd`, noon to noon local time) the log belongs to, when the name has
    /// a date.
    #[serde(default)]
    pub night: Option<String>,
    /// True for the log the internal guider is writing now.
    #[serde(default)]
    pub active: bool,
    /// Where the log comes from.
    #[serde(default)]
    pub source: GuideLogSourceDto,
}

// ---- Guide log viewer (T79): `/guider/logs/{name}` ------------------------------------------

/// Origin of a guide log.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum GuideLogSourceDto {
    /// Written by Ferrosky's internal guider (`<data>/guider/logs`).
    #[default]
    Internal,
    /// The PHD2 log folder (read-only).
    Phd2,
}

/// Body of `GET /guider/logs/{name}`: the parsed log without its rows.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogDto {
    /// File.
    pub file: GuideLogFileDto,
    /// Sessions in file order (index = `n` of `/sessions/{n}`).
    pub sessions: Vec<GuideLogSessionDto>,
    /// Lines that could not be interpreted (truncated rows, unknown text).
    pub skipped_lines: u64,
}

/// One logging session of a guide log.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogSessionDto {
    /// Index in the file.
    pub index: u32,
    /// Writer and version (`2.6.14`, `Ferrosky Internal Guider 0.1.0`).
    pub app_version: Option<String>,
    /// Operating system of the writer.
    pub os: Option<String>,
    /// Log format version.
    pub log_version: Option<String>,
    /// Logging start, local wall-clock time as written (`yyyy-MM-ddTHH:mm:ss`, no zone).
    pub enabled_at: Option<String>,
    /// Logging end, local time as written.
    pub closed_at: Option<String>,
    /// Calibration and guiding sections.
    pub sections: Vec<GuideLogSectionDto>,
    /// Markers outside a section.
    pub events: Vec<GuideLogEventDto>,
}

/// Kind of a guide log section.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GuideLogSectionKindDto {
    /// Calibration.
    Calibration,
    /// Guiding.
    Guiding,
}

/// One calibration or guiding section (summary without rows).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogSectionDto {
    /// Index in the session (`section` of `/sessions/{n}`).
    pub index: u32,
    /// Calibration or guiding.
    pub kind: GuideLogSectionKindDto,
    /// Start, local time as written.
    pub started_at: Option<String>,
    /// End (guiding only), local time as written.
    pub ended_at: Option<String>,
    /// True when the end line was seen (false for a cut-off or running section).
    pub complete: bool,
    /// Header metadata.
    pub header: GuideLogHeaderDto,
    /// Guide rows (including dropped frames).
    pub sample_count: u32,
    /// Markers (dither, settle, info).
    pub event_count: u32,
    /// Calibration step rows.
    pub calibration_steps: Vec<GuideLogCalibrationStepDto>,
    /// Per-axis calibration results.
    pub calibration_results: Vec<GuideLogCalibrationResultDto>,
    /// Calibration outcome text.
    pub outcome: Option<String>,
    /// Statistics of a guiding section with guide rows.
    pub stats: Option<GuideLogStatsDto>,
}

/// One setting of a guide algorithm.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogParamDto {
    /// Name as written.
    pub name: String,
    /// Value as written.
    pub value: String,
}

/// A guide algorithm from the log header.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogAlgorithmDto {
    /// Algorithm name.
    pub name: String,
    /// Settings text as written.
    pub summary: String,
    /// Settings (best effort).
    pub params: Vec<GuideLogParamDto>,
}

/// Header metadata of a guide log section.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogHeaderDto {
    /// Equipment profile.
    pub equipment_profile: Option<String>,
    /// Image scale, ″/px.
    pub pixel_scale_arcsec: Option<f64>,
    /// Binning.
    pub binning: Option<u32>,
    /// Focal length, mm.
    pub focal_length_mm: Option<f64>,
    /// Guide camera.
    pub camera: Option<String>,
    /// Exposure, ms.
    pub exposure_ms: Option<f64>,
    /// Mount.
    pub mount: Option<String>,
    /// RA guide algorithm.
    pub ra_algorithm: Option<GuideLogAlgorithmDto>,
    /// Dec guide algorithm.
    pub dec_algorithm: Option<GuideLogAlgorithmDto>,
    /// Dec guide mode.
    pub dec_guide_mode: Option<String>,
    /// Maximum RA pulse, ms.
    pub max_ra_duration_ms: Option<f64>,
    /// Maximum Dec pulse, ms.
    pub max_dec_duration_ms: Option<f64>,
    /// Calibration step, ms.
    pub calibration_step_ms: Option<f64>,
    /// Pointing RA, hours.
    pub ra_hours: Option<f64>,
    /// Pointing Dec, degrees.
    pub dec_deg: Option<f64>,
    /// Hour angle, hours.
    pub hour_angle_hours: Option<f64>,
    /// Pier side.
    pub pier_side: Option<String>,
    /// Altitude, degrees.
    pub altitude_deg: Option<f64>,
    /// Azimuth, degrees.
    pub azimuth_deg: Option<f64>,
    /// Lock position, px.
    pub lock_position: Option<GuidePointDto>,
    /// Star position, px.
    pub star_position: Option<GuidePointDto>,
    /// Star HFD, px.
    pub hfd_px: Option<f64>,
    /// The header lines as written.
    pub lines: Vec<String>,
}

/// A calibration step row.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogCalibrationStepDto {
    /// Direction (West, East, North, South, Backlash).
    pub direction: String,
    /// Step number.
    pub step: i32,
    /// Offset from the start, px.
    pub dx: f64,
    /// Offset from the start, px.
    pub dy: f64,
    /// Star position, px.
    pub x: f64,
    /// Star position, px.
    pub y: f64,
    /// Distance from the start, px.
    pub distance: f64,
}

/// A per-axis calibration result.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogCalibrationResultDto {
    /// Axis direction (West, North).
    pub direction: String,
    /// Axis angle, degrees.
    pub angle_deg: Option<f64>,
    /// Rate, px/s.
    pub rate_px_per_s: Option<f64>,
    /// Parity.
    pub parity: Option<String>,
}

/// Statistics of a guiding section. Dither/settle frames and dropped frames are excluded from
/// RMS, peaks, drift, duty and SNR; arcsec values are `None` without a pixel scale.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogStatsDto {
    /// Guide rows (without drops).
    pub frames: u32,
    /// Rows used for the statistics.
    pub included_frames: u32,
    /// Dropped frames.
    pub dropped_frames: u32,
    /// Rows while dithering or settling.
    pub settling_frames: u32,
    /// Dithers.
    pub dithers: u32,
    /// Time of the last row, seconds.
    pub duration_s: f64,
    /// RA RMS, px.
    pub rms_ra_px: f64,
    /// Dec RMS, px.
    pub rms_dec_px: f64,
    /// Total RMS, px.
    pub rms_total_px: f64,
    /// RA RMS, ″.
    pub rms_ra_arcsec: Option<f64>,
    /// Dec RMS, ″.
    pub rms_dec_arcsec: Option<f64>,
    /// Total RMS, ″.
    pub rms_total_arcsec: Option<f64>,
    /// Peak |RA|, px.
    pub peak_ra_px: f64,
    /// Peak |Dec|, px.
    pub peak_dec_px: f64,
    /// Peak |RA|, ″.
    pub peak_ra_arcsec: Option<f64>,
    /// Peak |Dec|, ″.
    pub peak_dec_arcsec: Option<f64>,
    /// Uncorrected RA drift, px/min.
    pub ra_drift_px_per_min: Option<f64>,
    /// Uncorrected Dec drift, px/min.
    pub dec_drift_px_per_min: Option<f64>,
    /// Uncorrected RA drift, ″/min.
    pub ra_drift_arcsec_per_min: Option<f64>,
    /// Uncorrected Dec drift, ″/min.
    pub dec_drift_arcsec_per_min: Option<f64>,
    /// Polar alignment error estimate, arcmin (needs a pixel scale; Dec 0° assumed when the
    /// pointing is unknown).
    pub polar_alignment_error_arcmin: Option<f64>,
    /// RA oscillation index (1 − same-side fraction).
    pub oscillation_index: f64,
    /// PHD2 oscillation alert (> 0.6 or < 0.15).
    pub oscillation_alert: bool,
    /// Rows with an RA pulse, percent.
    pub ra_duty_percent: f64,
    /// Rows with a Dec pulse, percent.
    pub dec_duty_percent: f64,
    /// Mean SNR.
    pub snr_avg: Option<f64>,
    /// Lowest SNR.
    pub snr_min: Option<f64>,
    /// Mean star mass.
    pub star_mass_avg: Option<f64>,
}

/// Kind of a guide log marker.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GuideLogEventKindDto {
    /// Dither.
    Dither,
    /// Settling started.
    SettleBegin,
    /// Settling complete.
    SettleDone,
    /// Settling failed.
    SettleFailed,
    /// Lock position set.
    LockPosition,
    /// Guiding parameter changed.
    ParameterChange,
    /// Server command (pause, resume, stop).
    ServerCommand,
    /// Manual guide pulse.
    ManualGuide,
    /// Star lost during calibration.
    StarLost,
    /// Other information.
    Info,
}

/// A marker in a guide log.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogEventDto {
    /// Kind.
    pub kind: GuideLogEventKindDto,
    /// Seconds since the section start (time of the preceding row).
    pub time_s: f64,
    /// Frame of the preceding row.
    pub after_frame: Option<u32>,
    /// Text as written after `INFO: `.
    pub text: String,
    /// Dither offset, px.
    pub dither: Option<GuidePointDto>,
}

/// Query of `GET /guider/logs/{name}/sessions/{n}`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct GuideLogSamplesQuery {
    /// Section index in the session (default: the first guiding section).
    pub section: Option<u32>,
    /// Start, seconds since the section start (inclusive).
    pub from: Option<f64>,
    /// End, seconds since the section start (inclusive).
    pub to: Option<f64>,
    /// Maximum rows returned (default 2000, clamped to 10..=20000); longer ranges are
    /// downsampled.
    pub max: Option<u32>,
}

impl GuideLogSamplesQuery {
    /// Effective row limit: default 2000, clamped to 10..=20000.
    #[must_use]
    pub fn effective_max(&self) -> u32 {
        self.max.unwrap_or(2000).clamp(10, 20_000)
    }
}

/// One guide row of a guide log.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogSampleDto {
    /// Frame number.
    pub frame: u32,
    /// Seconds since the section start.
    pub time_s: f64,
    /// No usable star (`DROP` row).
    pub dropped: bool,
    /// Dithering or settling.
    pub settling: bool,
    /// Camera dx, px.
    pub dx: Option<f64>,
    /// Camera dy, px.
    pub dy: Option<f64>,
    /// RA offset, px.
    pub ra_raw_px: Option<f64>,
    /// Dec offset, px.
    pub dec_raw_px: Option<f64>,
    /// RA guide distance (algorithm output), px.
    pub ra_guide_px: Option<f64>,
    /// Dec guide distance, px.
    pub dec_guide_px: Option<f64>,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// RA pulse direction.
    pub ra_direction: Option<PulseDirectionDto>,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// Dec pulse direction.
    pub dec_direction: Option<PulseDirectionDto>,
    /// Star mass.
    pub star_mass: Option<f64>,
    /// SNR.
    pub snr: Option<f64>,
    /// HFD, px (when logged).
    pub hfd_px: Option<f64>,
    /// PHD2 star error code (0 = ok).
    pub error_code: Option<i32>,
    /// Error text of a dropped frame.
    pub error_text: Option<String>,
}

/// Body of `GET /guider/logs/{name}/sessions/{n}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GuideLogSamplesDto {
    /// Session index.
    pub session: u32,
    /// Section index.
    pub section: u32,
    /// Image scale for arcsec conversion (″/px), from the section header.
    pub pixel_scale_arcsec: Option<f64>,
    /// Rows in the requested range before downsampling.
    pub total_samples: u32,
    /// True when rows were left out to honour `max` (each of `max` equal buckets keeps one
    /// row: a dropped frame if it has one, otherwise its largest excursion).
    pub downsampled: bool,
    /// Rows, oldest first.
    pub samples: Vec<GuideLogSampleDto>,
    /// Markers in the range (not downsampled).
    pub events: Vec<GuideLogEventDto>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_wire_names() {
        let v: Vec<GuiderSourceDto> =
            serde_json::from_str(r#"["internal","phd2","direct","simulator","peer"]"#).unwrap();
        assert_eq!(
            v,
            [
                GuiderSourceDto::Internal,
                GuiderSourceDto::Phd2,
                GuiderSourceDto::Direct,
                GuiderSourceDto::Simulator,
                GuiderSourceDto::Peer
            ]
        );
        let r: GuiderConnectionRequest = serde_json::from_str("{}").unwrap();
        assert!(r.source.is_none());
        assert_eq!(
            serde_json::to_value(GuiderStateKind::LostLock).unwrap(),
            "lostLock"
        );
    }

    #[test]
    fn requests_default_and_reject_unknown() {
        let d: DitherRequest = serde_json::from_str(r#"{"pixels":3}"#).unwrap();
        assert_eq!(d.pixels, Some(3.0));
        assert!(serde_json::from_str::<DitherRequest>(r#"{"px":3}"#).is_err());
        let l: LockPositionRequest = serde_json::from_str(r#"{"x":1,"y":2}"#).unwrap();
        assert!(l.exact);
        assert_eq!(StepsQuery::default().effective_limit(), 200);
    }
}
