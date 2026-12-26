// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment session requests, snapshots, and event payloads.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{PolarAdjusterStepEvent, Timestamp, Uuid};

/// Registered instruction discriminator for polar alignment.
pub const POLAR_ALIGNMENT_KIND: &str = "polar.alignment";

/// How a session finds the axis of the mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarMethod {
    /// Three fields anywhere in the sky with two turns of the RA axis between them.
    #[default]
    ThreePoint,
    /// Two fields within 10 degrees of the celestial pole with one turn between them.
    Pole,
}

/// Options for starting a polar alignment session with the imaging camera.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarStartRequest {
    /// Exposure for each solve, in seconds.
    pub exposure_s: Option<f64>,
    /// Camera binning override.
    pub binning: Option<u8>,
    /// Camera gain override.
    pub gain: Option<i32>,
    /// Camera offset override.
    pub offset: Option<i32>,
    /// Let the operator rotate the RA axis between reference frames.
    pub manual_mode: bool,
    /// Optional horizontal pointing to begin from. Absent uses the current pointing.
    pub start: Option<PolarStartPosition>,
    /// Signed RA rotation between reference samples, in degrees: by default 30 for the three-point
    /// method and 90 for the pole method, which needs at least 20.
    pub ra_step_deg: Option<f64>,
    /// RA rotation rate in degrees per second.
    pub slew_rate_deg_s: Option<f64>,
    /// Alignment tolerance in arcminutes.
    pub tolerance_arcmin: Option<f64>,
    /// Automatically finish after consecutive measurements within tolerance.
    pub auto_finish: Option<bool>,
    /// Required consecutive measurements within tolerance.
    pub consecutive_below_tolerance: Option<u32>,
    /// Correct with the motorized adjuster when it is connected. Absent takes the choice of the
    /// profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic: Option<bool>,
    /// How the axis is found. Absent means `threePoint`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<PolarMethod>,
}

/// Horizontal pointing to use before taking the first exposure.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarStartPosition {
    /// Altitude in degrees.
    pub altitude_deg: f64,
    /// Azimuth in degrees, increasing eastward from north.
    pub azimuth_deg: f64,
}

/// Select a reference star on the latest alignment image.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarReferenceStarRequest {
    /// Horizontal image position in pixels.
    pub x: f64,
    /// Vertical image position in pixels.
    pub y: f64,
}

/// The lifecycle state of a polar alignment session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarSessionStatus {
    /// Acquisition or adjustment is running.
    Running,
    /// Acquisition is paused.
    Paused,
    /// The session stopped or completed.
    Ended,
}

/// The current phase of polar alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarStep {
    /// Measuring the first reference position.
    Measuring1,
    /// Measuring the second reference position.
    Measuring2,
    /// Measuring the third reference position; not part of the pole method.
    Measuring3,
    /// Measuring alignment while the operator adjusts the mount.
    Adjusting,
    /// Confirming alignment is within tolerance.
    Verifying,
    /// The session ended.
    Finished,
}

/// Payload of a polar.step event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarStepEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// Current alignment step.
    pub step: PolarStep,
    /// Alignment step index.
    pub index: u32,
}

/// Payload of a polar.progress event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarProgressEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// Operator-facing status.
    pub status: String,
    /// Completion fraction from zero to one when progress is measurable.
    pub fraction: Option<f64>,
}

/// The estimator used for a polar alignment measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarEstimation {
    /// The live estimator applied to an adjustment sample.
    Continuous,
    /// The initial estimate from the three reference points.
    ThreePoint,
    /// Every estimate of the pole method.
    Pole,
}

/// Whether a polar-alignment sample produced a usable measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarMeasurementStatus {
    /// A usable alignment estimate.
    Valid,
    /// An observation did not produce a stable estimate.
    Unstable,
    /// Acquisition or solving failed for this sample.
    CaptureFailed,
}

/// Payload of a polar.measurement event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "these independent diagnostics are polar.measurement wire fields"
)]
pub struct PolarMeasurementEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// Sample index in session order.
    pub sample_index: u64,
    /// When the measurement was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// Signed azimuth error of the initial three-point solve in arcminutes.
    #[serde(default)]
    pub initial_azimuth_error_arcmin: Option<f64>,
    /// Signed altitude error of the initial three-point solve in arcminutes.
    #[serde(default)]
    pub initial_altitude_error_arcmin: Option<f64>,
    /// Total error of the initial three-point solve in arcminutes.
    #[serde(default)]
    pub initial_total_error_arcmin: Option<f64>,
    /// Signed azimuth error in arcminutes.
    pub azimuth_error_arcmin: Option<f64>,
    /// Signed altitude error in arcminutes.
    pub altitude_error_arcmin: Option<f64>,
    /// Total angular error in arcminutes.
    pub total_error_arcmin: Option<f64>,
    /// Clockwise turns of the azimuth knob that correct the error, negative for the other way.
    /// Present when the profile knows the knob (`telescope.azimuthKnobArcminPerTurn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth_turns: Option<f64>,
    /// The same for the altitude knob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_turns: Option<f64>,
    /// Initial error exceeds the large-error threshold.
    pub initial_error_large: bool,
    /// Initial error exceeds the very-large-error threshold.
    pub initial_error_huge: bool,
    /// Declination spread exceeds the recommended range.
    pub declination_spread_large: bool,
    /// Measured declination spread in arcseconds.
    pub declination_spread_arcsec: f64,
    /// Pole method: degrees that the picture turned more (or, negative, less) than the mount was
    /// told to. Present when the difference is so large that the camera must have moved against
    /// the mount; the errors are then not reliable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_mismatch_deg: Option<f64>,
    /// The reference position is close to east or west.
    pub near_east_west: bool,
    /// The angular distance to the nearer east or west direction in degrees.
    pub distance_to_east_west_deg: Option<f64>,
    /// Target alignment tolerance in arcminutes.
    pub tolerance_arcmin: f64,
    /// Number of consecutive measurements within tolerance.
    pub consecutive_below_tolerance: u32,
    /// The automatic completion criterion was reached.
    pub auto_finish_met: bool,
    /// Alignment is with the north celestial pole.
    pub northern: bool,
    /// Estimator used for the observation.
    pub estimation: PolarEstimation,
    /// Measurement validity.
    pub status: PolarMeasurementStatus,
}

/// Four corners of the polar correction overlay in image pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarCorrectionDto {
    /// The starting point.
    pub origin: [f64; 2],
    /// The point after correcting altitude only.
    pub altitude: [f64; 2],
    /// The point after correcting azimuth only.
    pub azimuth: [f64; 2],
    /// The target after both corrections.
    pub total: [f64; 2],
}

/// Guidance to draw on a polar alignment preview.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarOverlayDto {
    /// Tracked reference star position in image pixels.
    pub reference_star_px: [f64; 2],
    /// Mean image scale in arcseconds per pixel, when a plate solution is known.
    #[serde(default)]
    pub arcsec_per_px: Option<f64>,
    /// Correction geometry when a usable projection is available.
    pub correction: Option<PolarCorrectionDto>,
}

/// Payload of a polar.frame event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarFrameEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// Image resource for the preview or pixels.
    pub image_id: Uuid,
    /// Reference-star guidance, once a reference star is available.
    pub overlay: Option<PolarOverlayDto>,
}

/// Why a polar alignment session stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarEndReason {
    /// The session completed.
    Completed,
    /// The session was stopped.
    Cancelled,
    /// The session failed.
    Failed,
}

/// Payload of a polar.ended event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarEndedEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// Why the session ended.
    pub reason: PolarEndReason,
    /// The last measurements met the requested tolerance.
    pub achieved: bool,
    /// Last usable measurement when available.
    #[serde(rename = "final")]
    pub final_measurement: Option<PolarMeasurementEvent>,
    /// Failure detail when the session failed.
    pub error: Option<String>,
    /// Stable reason of the failure, as in a problem document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
    /// Values for the text of the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub error_reason_args: BTreeMap<String, String>,
}

/// Current snapshot of an alignment session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarSessionDto {
    /// Session identifier.
    pub id: Uuid,
    /// Job owning the camera and optional mount.
    pub job_id: Uuid,
    /// How the session finds the axis.
    #[serde(default)]
    pub method: PolarMethod,
    /// Lifecycle status.
    pub status: PolarSessionStatus,
    /// Current alignment step.
    pub step: PolarStep,
    /// Alignment step index.
    pub index: u32,
    /// Latest operator-facing progress.
    pub progress: Option<PolarProgressEvent>,
    /// Latest measurement.
    pub measurement: Option<PolarMeasurementEvent>,
    /// Latest frame.
    pub frame: Option<PolarFrameEvent>,
    /// Latest step of the motorized adjuster, when the session used one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjuster: Option<PolarAdjusterStepEvent>,
    /// Result after the session ends.
    pub ended: Option<PolarEndedEvent>,
}
