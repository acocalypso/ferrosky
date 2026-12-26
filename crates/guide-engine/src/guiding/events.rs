// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/GuiderEvents.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachHooks.cs

//! Guider events (`GuiderEvents.cs`, `CalibrationUpdatedEvent` from `Guider.cs` and the coach
//! events of `CoachHooks.cs`).
//!
//! The C# record hierarchy becomes the [`GuiderEvent`] enum. [`GuiderEvent::phd2_name`] is the
//! PHD2 event-server name so hosts can map events 1:1 to PHD2 semantics (logs, UI markers,
//! sequencer expectations). The enum is `#[non_exhaustive]` so hosts keep a fallback arm. The
//! large payloads of the incident and coach events are boxed.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::guide_errors::{GuideErrorCode, GuideErrorSeverity};
use super::state::GuiderState;
use crate::algorithms::backlash_compensation::BacklashState;
use crate::algorithms::dec_direction_policy::DecDirectionNoteKind;
use crate::algorithms::periodic_error::PeriodicErrorModel;
use crate::algorithms::play_model_backlash::{PlayModelState, PlayModelValues};
use crate::algorithms::predictive::PredictiveNoteKind;
use crate::algorithms::pulse_model::{PulseModelState, PulseModelValues};
use crate::calibration::calibration_data::CalibrationData;
use crate::coach::models::{CoachFinding, CoachStatus};
use crate::core::clock::Time;
use crate::core::directions::{DecGuideDirection, GuideAxis, GuideDirection};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::incidents::model::{Incident, IncidentKind};

/// Per-star measurement for UI overlays (also recorded in incidents).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StarInfo {
    /// X, px.
    pub x: f64,
    /// Y, px.
    pub y: f64,
    /// SNR.
    pub snr: f64,
    /// Mass.
    pub mass: f64,
    /// HFD, px.
    pub hfd: f64,
    /// The primary star.
    pub is_primary: bool,
    /// Used for the offset.
    pub used: bool,
    /// Weight in the offset.
    pub weight: f64,
    /// Why the star was not used (`TrackedStarStatus` name), if not.
    pub reject_reason: Option<String>,
}

/// One command handed to the pulse output during a guide step.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidePulseTiming {
    /// Requested pulse duration in milliseconds.
    pub commanded_ms: u32,
    /// Milliseconds from issue to successful return, or `None` on output error.
    pub elapsed_ms: Option<f64>,
}

/// Timing measured for one guide step by the internal guider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideStepTiming {
    /// Time to preprocess and measure the frame and compute corrections, in milliseconds.
    pub processing_ms: f64,
    /// Time from frame arrival to the first issued command, in milliseconds.
    pub frame_to_pulse_ms: Option<f64>,
    /// Individual pulse measurements in command order.
    pub pulses: Vec<GuidePulseTiming>,
}

/// PHD2 `GuideStep` plus extensions (per-star data, estimation flag, arcsec values).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct GuideStepEvent {
    /// Event time.
    pub t: Time,
    /// Frame number.
    pub frame: i64,
    /// Seconds since guiding started.
    pub time: f64,
    /// Mount name (C# default "Mount").
    pub mount: String,
    /// Camera-axis offset from the lock position, px.
    pub dx: f64,
    /// Camera-axis offset from the lock position, px.
    pub dy: f64,
    /// Mount-axis error, px (PHD2 `RADistanceRaw`).
    pub ra_distance_raw: f64,
    /// Mount-axis error, px (PHD2 `DECDistanceRaw`).
    pub dec_distance_raw: f64,
    /// Algorithm output, px (PHD2 `RADistanceGuide`).
    pub ra_distance_guide: f64,
    /// Algorithm output, px (PHD2 `DECDistanceGuide`).
    pub dec_distance_guide: f64,
    /// RA pulse, ms.
    pub ra_duration: i32,
    /// RA pulse direction.
    pub ra_direction: Option<GuideDirection>,
    /// Dec pulse, ms.
    pub dec_duration: i32,
    /// Dec pulse direction.
    pub dec_direction: Option<GuideDirection>,
    /// RA pulse clamped by the max duration.
    pub ra_limited: bool,
    /// Dec pulse clamped by the max duration.
    pub dec_limited: bool,
    /// Star mass.
    pub star_mass: f64,
    /// Star SNR.
    pub snr: f64,
    /// Star HFD.
    pub hfd: f64,
    /// Smoothed distance (PHD2 `AvgDist`).
    pub avg_dist: f64,
    /// PHD2 error code.
    pub error_code: i32,
    /// Image scale used for arcsec conversion.
    pub pixel_scale: f64,
    /// Lock position.
    pub lock_position: GuidePoint,
    /// Star position.
    pub star_position: GuidePoint,
    /// Stars used.
    pub stars_used: i32,
    /// Primary position estimated from secondaries.
    pub primary_estimated: bool,
    /// Uncertainty of the measured position from the noise in the frame (centroid of the stars
    /// used), σ per axis in px; `None` when unknown.
    pub measurement_sigma_px: Option<f64>,
    /// Measurement variance of this frame relative to what the RA axis's Predictive algorithm
    /// learned (1 = a usual frame, larger = trusted less); `None` when the algorithm did not run
    /// or is a classic one.
    pub ra_noise_factor: Option<f64>,
    /// As `ra_noise_factor`, for the Dec axis.
    pub dec_noise_factor: Option<f64>,
    /// Settling.
    pub is_settling: bool,
    /// True for fast-recenter moves after dither (bypass algorithms).
    pub is_recenter_move: bool,
    /// Per-star data.
    pub stars: Vec<StarInfo>,
    /// Frame processing and pulse measurements.
    pub timing: GuideStepTiming,
    /// Guiding Coach measurement frame: guiding output off, excluded from statistics (M7).
    pub coach_measurement: bool,
}

impl GuideStepEvent {
    /// An event with the C# defaults.
    #[must_use]
    pub fn new(t: Time) -> Self {
        Self {
            t,
            frame: 0,
            time: 0.0,
            mount: "Mount".to_string(),
            dx: 0.0,
            dy: 0.0,
            ra_distance_raw: 0.0,
            dec_distance_raw: 0.0,
            ra_distance_guide: 0.0,
            dec_distance_guide: 0.0,
            ra_duration: 0,
            ra_direction: None,
            dec_duration: 0,
            dec_direction: None,
            ra_limited: false,
            dec_limited: false,
            star_mass: 0.0,
            snr: 0.0,
            hfd: 0.0,
            avg_dist: 0.0,
            error_code: 0,
            pixel_scale: 0.0,
            lock_position: GuidePoint::default(),
            star_position: GuidePoint::default(),
            stars_used: 0,
            primary_estimated: false,
            measurement_sigma_px: None,
            ra_noise_factor: None,
            dec_noise_factor: None,
            is_settling: false,
            is_recenter_move: false,
            stars: Vec::new(),
            timing: GuideStepTiming::default(),
            coach_measurement: false,
        }
    }
}

/// PHD2 `StarLost`.
#[derive(Debug, Clone, PartialEq)]
pub struct StarLostEvent {
    /// Event time.
    pub t: Time,
    /// Frame number.
    pub frame: i64,
    /// Seconds since guiding started.
    pub time: f64,
    /// Star mass.
    pub star_mass: f64,
    /// SNR.
    pub snr: f64,
    /// HFD.
    pub hfd: f64,
    /// Smoothed distance.
    pub avg_dist: f64,
    /// PHD2 error code.
    pub error_code: i32,
    /// Status text.
    pub status: String,
}

/// PHD2 `Calibrating`.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibratingEvent {
    /// Event time.
    pub t: Time,
    /// Mount name (C# default "Mount").
    pub mount: String,
    /// Direction name as PHD2 ("West", "East", "Backlash", "North", "South").
    pub direction: String,
    /// Distance from the start of the leg, px.
    pub distance: f64,
    /// Start - current, px.
    pub dx: f64,
    /// Start - current, px.
    pub dy: f64,
    /// Star position.
    pub position: GuidePoint,
    /// Step number.
    pub step: i32,
    /// Status text.
    pub state: String,
    /// Progress hint for the UI (0..1).
    pub progress: f64,
}

impl CalibratingEvent {
    /// An event with the C# defaults.
    #[must_use]
    pub fn new(t: Time) -> Self {
        Self {
            t,
            mount: "Mount".to_string(),
            direction: String::new(),
            distance: 0.0,
            dx: 0.0,
            dy: 0.0,
            position: GuidePoint::default(),
            step: 0,
            state: String::new(),
            progress: 0.0,
        }
    }
}

/// Alert with a stable error code (PHD2 `Alert` carries Msg + Type).
#[derive(Debug, Clone, PartialEq)]
pub struct AlertEvent {
    /// Event time.
    pub t: Time,
    /// Error code.
    pub code: GuideErrorCode,
    /// Severity.
    pub severity: GuideErrorSeverity,
    /// Message.
    pub message: String,
    /// Detail.
    pub detail: Option<String>,
    /// The incident this alert started or joined (flight recorder, M7), `None` when none.
    pub incident_id: Option<String>,
}

impl AlertEvent {
    /// PHD2 alert type: "info", "warning" or "error".
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self.severity {
            GuideErrorSeverity::Info => "info",
            GuideErrorSeverity::Warning => "warning",
            GuideErrorSeverity::Critical => "error",
        }
    }
}

/// A guider event. `t` is the event timestamp (C# `GuiderEvent.Timestamp`).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum GuiderEvent {
    /// PHD2 `GuideStep`.
    GuideStep(GuideStepEvent),
    /// PHD2 `StarLost`.
    StarLost(StarLostEvent),
    /// PHD2 `AppState`.
    AppState {
        /// Time.
        t: Time,
        /// New state.
        state: GuiderState,
        /// Previous state.
        previous: GuiderState,
    },
    /// PHD2 `LoopingExposures`.
    LoopingExposures {
        /// Time.
        t: Time,
        /// Frame number.
        frame: i64,
    },
    /// PHD2 `LoopingExposuresStopped`.
    LoopingExposuresStopped {
        /// Time.
        t: Time,
    },
    /// PHD2 `StarSelected`.
    StarSelected {
        /// Time.
        t: Time,
        /// X, px.
        x: f64,
        /// Y, px.
        y: f64,
    },
    /// PHD2 `LockPositionSet`.
    LockPositionSet {
        /// Time.
        t: Time,
        /// X, px.
        x: f64,
        /// Y, px.
        y: f64,
    },
    /// PHD2 `LockPositionLost`.
    LockPositionLost {
        /// Time.
        t: Time,
    },
    /// Settings were applied to a running guider (PHD2 `ConfigurationChange`); the guide log
    /// records what changed.
    SettingsChanged {
        /// Time.
        t: Time,
    },
    /// PHD2 `StartCalibration`.
    StartCalibration {
        /// Time.
        t: Time,
        /// Mount name.
        mount: String,
    },
    /// PHD2 `Calibrating`.
    Calibrating(CalibratingEvent),
    /// PHD2 `CalibrationComplete`.
    CalibrationComplete {
        /// Time.
        t: Time,
        /// Mount name.
        mount: String,
        /// The calibration.
        calibration: CalibrationData,
    },
    /// PHD2 `CalibrationFailed`.
    CalibrationFailed {
        /// Time.
        t: Time,
        /// Mount name.
        mount: String,
        /// Reason.
        reason: String,
        /// Error code.
        code: GuideErrorCode,
    },
    /// PHD2 `CalibrationDataFlipped`.
    CalibrationDataFlipped {
        /// Time.
        t: Time,
        /// Mount name.
        mount: String,
    },
    /// A calibration was created or changed (flip, Dec inversion); the host should persist it and
    /// the Dec-flip setting (C# `CalibrationUpdatedEvent` in `Guider.cs`).
    CalibrationUpdated {
        /// Time.
        t: Time,
        /// The calibration.
        calibration: CalibrationData,
        /// The Dec-flip setting to persist.
        dec_flip_required: bool,
    },
    /// PHD2 `StartGuiding`.
    StartGuiding {
        /// Time.
        t: Time,
    },
    /// PHD2 `GuidingStopped`.
    GuidingStopped {
        /// Time.
        t: Time,
    },
    /// PHD2 `Paused`.
    Paused {
        /// Time.
        t: Time,
        /// Reason.
        reason: String,
    },
    /// PHD2 `Resumed`.
    Resumed {
        /// Time.
        t: Time,
    },
    /// PHD2 `GuidingDithered`.
    GuidingDithered {
        /// Time.
        t: Time,
        /// Dither x, px.
        dx: f64,
        /// Dither y, px.
        dy: f64,
    },
    /// PHD2 `SettleBegin`.
    SettleBegin {
        /// Time.
        t: Time,
    },
    /// PHD2 `Settling`.
    Settling {
        /// Time.
        t: Time,
        /// Distance from the lock position, px.
        distance: f64,
        /// Settle time so far, s.
        time: f64,
        /// Required settle time, s.
        settle_time: f64,
        /// Star locked.
        star_locked: bool,
    },
    /// PHD2 `SettleDone`; `status` 0 = success.
    SettleDone {
        /// Time.
        t: Time,
        /// 0 = success.
        status: i32,
        /// Error text.
        error: Option<String>,
        /// Frames during settling.
        total_frames: i32,
        /// Frames dropped during settling.
        dropped_frames: i32,
    },
    /// PHD2 `Alert`.
    Alert(AlertEvent),
    /// The adaptive Dec backlash compensation changed its pulse (PHD2 `BacklashComp`). The host
    /// stores `state` for the next session (`Guider::restore_backlash`). Not part of PHD2's event
    /// set.
    BacklashPulseLearned {
        /// Time.
        t: Time,
        /// The learned pulse.
        state: BacklashState,
    },
    /// A processed frame is available (for the live view). Not part of PHD2's event set.
    FrameReady {
        /// Time.
        t: Time,
        /// The frame.
        frame: Arc<GuideFrame>,
        /// Star overlay data.
        stars: Vec<StarInfo>,
        /// Lock position.
        lock_position: GuidePoint,
    },
    /// An engine component failed and the guider carried on without it, at most one per source
    /// and minute; `suppressed` counts the faults of that source left out since its last report.
    /// A crash of the guide loop itself is reported too, every time and with `fatal` set: the
    /// guider stopped with an Internal alert. Hosts log it. Not part of PHD2's event set.
    EngineFault {
        /// Time.
        t: Time,
        /// The failed component.
        source: String,
        /// The error message.
        message: String,
        /// Faults of this source left out since its last report.
        suppressed: i32,
        /// The whole error (type, message, backtrace) for the host's log; `None` when unknown.
        /// (Extension of the contract: C# `Details`.)
        details: Option<String>,
        /// The guider stopped (the guide loop crashed) instead of carrying on. (Extension of the
        /// contract: C# `Fatal`.)
        fatal: bool,
    },
    /// Diagnostic note of the Predictive guide algorithm of one axis (takeover, jump, ...). Not
    /// part of PHD2's event set.
    AlgorithmNote {
        /// Time.
        t: Time,
        /// The axis.
        axis: GuideAxis,
        /// What happened.
        kind: PredictiveNoteKind,
        /// English text.
        message: String,
    },
    /// Dec guide mode Drift: a direction was picked or switched, the safety valve opened or
    /// closed, a reset or a summary. `direction` is the direction after it. Not part of PHD2's
    /// event set.
    DecDirectionNote {
        /// Time.
        t: Time,
        /// What happened.
        kind: DecDirectionNoteKind,
        /// The direction after it.
        direction: DecGuideDirection,
        /// English text.
        message: String,
    },
    /// The learned periodic error of the RA axis is worth storing (it helps). Not part of PHD2's
    /// event set.
    PeriodicErrorModel {
        /// Time.
        t: Time,
        /// The curve to store.
        model: PeriodicErrorModel,
    },
    /// The stored periodic error of the RA axis (`model`, as restored or last stored) no longer
    /// holds: its detected period stopped being stable or another period took over. The host
    /// deletes its stored copy if it is still this one. Not part of PHD2's event set.
    PeriodicErrorModelDiscarded {
        /// Time.
        t: Time,
        /// The curve that no longer holds.
        model: PeriodicErrorModel,
    },
    /// The pulse model learned from a dither; it learns with the pulse model setting off too.
    /// The host stores `state` for the next session. Not part of PHD2's event set.
    PulseModelLearned {
        /// Time.
        t: Time,
        /// What was learned.
        state: PulseModelState,
    },
    /// The pulse model's values in use while it is on: when guiding starts, when it is switched
    /// on, and whenever they change. Not part of PHD2's event set.
    PulseModelUpdated {
        /// Time.
        t: Time,
        /// The values (RA/Dec pulses are `1 / effect` times their calibrated length).
        values: PulseModelValues,
    },
    /// The Dec backlash play model learned (a calibration measured the shape of the play, or a
    /// reversal's take-up was measured). The host stores `state` for the next session. Not part
    /// of PHD2's event set.
    BacklashPlayModelLearned {
        /// Time.
        t: Time,
        /// What was learned.
        state: PlayModelState,
        /// The model's values now.
        values: PlayModelValues,
        /// True when the settings use the play model; while they don't, it learns only from
        /// calibrations (the shape of the play).
        in_use: bool,
    },
    /// Guiding started after the Dec play was measured again (`DecPlayProbe`), or after the
    /// measurement gave up. Not part of PHD2's event set.
    DecPlayProbe {
        /// Time.
        t: Time,
        /// True when the play model was seeded from the measurement.
        measured: bool,
        /// The guide-log line.
        message: String,
    },
    /// The flight recorder started recording an incident (or reopened one). Not part of PHD2's
    /// event set.
    IncidentStarted {
        /// Time.
        t: Time,
        /// Incident id.
        id: String,
        /// Kind of the trigger.
        kind: IncidentKind,
    },
    /// An incident was saved (also again after it was reopened); `summary` has no frames. Not
    /// part of PHD2's event set.
    IncidentSaved {
        /// Time.
        t: Time,
        /// The incident without frames.
        summary: Box<Incident>,
    },
    /// An incident was deleted (by request or by the budget rotation). Not part of PHD2's event
    /// set.
    IncidentDeleted {
        /// Time.
        t: Time,
        /// Incident id.
        id: String,
    },
    /// Guiding Coach status update (event type "coach"; not a PHD2 event).
    CoachStatus {
        /// Time.
        t: Time,
        /// The status snapshot.
        status: Box<CoachStatus>,
    },
    /// A new live coaching hint (event type "hint"; not a PHD2 event).
    CoachHint {
        /// Time.
        t: Time,
        /// The hint.
        hint: Box<CoachFinding>,
    },
}

impl GuiderEvent {
    /// The PHD2 event-server name.
    #[must_use]
    pub fn phd2_name(&self) -> &'static str {
        match self {
            Self::GuideStep(_) => "GuideStep",
            Self::StarLost(_) => "StarLost",
            Self::AppState { .. } => "AppState",
            Self::LoopingExposures { .. } => "LoopingExposures",
            Self::LoopingExposuresStopped { .. } => "LoopingExposuresStopped",
            Self::StarSelected { .. } => "StarSelected",
            Self::LockPositionSet { .. } => "LockPositionSet",
            Self::LockPositionLost { .. } => "LockPositionLost",
            Self::SettingsChanged { .. } => "ConfigurationChange",
            Self::StartCalibration { .. } => "StartCalibration",
            Self::Calibrating(_) => "Calibrating",
            Self::CalibrationComplete { .. } => "CalibrationComplete",
            Self::CalibrationFailed { .. } => "CalibrationFailed",
            Self::CalibrationDataFlipped { .. } => "CalibrationDataFlipped",
            Self::CalibrationUpdated { .. } => "CalibrationUpdated",
            Self::StartGuiding { .. } => "StartGuiding",
            Self::GuidingStopped { .. } => "GuidingStopped",
            Self::Paused { .. } => "Paused",
            Self::Resumed { .. } => "Resumed",
            Self::GuidingDithered { .. } => "GuidingDithered",
            Self::SettleBegin { .. } => "SettleBegin",
            Self::Settling { .. } => "Settling",
            Self::SettleDone { .. } => "SettleDone",
            Self::Alert(_) => "Alert",
            Self::BacklashPulseLearned { .. } => "BacklashPulseLearned",
            Self::FrameReady { .. } => "FrameReady",
            Self::EngineFault { .. } => "EngineFault",
            Self::AlgorithmNote { .. } => "AlgorithmNote",
            Self::DecDirectionNote { .. } => "DecDirectionNote",
            Self::PeriodicErrorModel { .. } => "PeriodicErrorModel",
            Self::PeriodicErrorModelDiscarded { .. } => "PeriodicErrorModelDiscarded",
            Self::PulseModelLearned { .. } => "PulseModelLearned",
            Self::PulseModelUpdated { .. } => "PulseModelUpdated",
            Self::BacklashPlayModelLearned { .. } => "BacklashPlayModelLearned",
            Self::DecPlayProbe { .. } => "DecPlayMeasured",
            Self::IncidentStarted { .. } => "IncidentStarted",
            Self::IncidentSaved { .. } => "IncidentSaved",
            Self::IncidentDeleted { .. } => "IncidentDeleted",
            Self::CoachStatus { .. } => "Coach",
            Self::CoachHint { .. } => "Hint",
        }
    }

    /// The event timestamp.
    #[must_use]
    pub fn timestamp(&self) -> Time {
        match self {
            Self::GuideStep(e) => e.t,
            Self::StarLost(e) => e.t,
            Self::Calibrating(e) => e.t,
            Self::Alert(e) => e.t,
            Self::AppState { t, .. }
            | Self::LoopingExposures { t, .. }
            | Self::LoopingExposuresStopped { t }
            | Self::StarSelected { t, .. }
            | Self::LockPositionSet { t, .. }
            | Self::LockPositionLost { t }
            | Self::SettingsChanged { t }
            | Self::StartCalibration { t, .. }
            | Self::CalibrationComplete { t, .. }
            | Self::CalibrationFailed { t, .. }
            | Self::CalibrationDataFlipped { t, .. }
            | Self::CalibrationUpdated { t, .. }
            | Self::StartGuiding { t }
            | Self::GuidingStopped { t }
            | Self::Paused { t, .. }
            | Self::Resumed { t }
            | Self::GuidingDithered { t, .. }
            | Self::SettleBegin { t }
            | Self::Settling { t, .. }
            | Self::SettleDone { t, .. }
            | Self::BacklashPulseLearned { t, .. }
            | Self::FrameReady { t, .. }
            | Self::EngineFault { t, .. }
            | Self::AlgorithmNote { t, .. }
            | Self::DecDirectionNote { t, .. }
            | Self::PeriodicErrorModel { t, .. }
            | Self::PeriodicErrorModelDiscarded { t, .. }
            | Self::PulseModelLearned { t, .. }
            | Self::PulseModelUpdated { t, .. }
            | Self::BacklashPlayModelLearned { t, .. }
            | Self::DecPlayProbe { t, .. }
            | Self::IncidentStarted { t, .. }
            | Self::IncidentSaved { t, .. }
            | Self::IncidentDeleted { t, .. }
            | Self::CoachStatus { t, .. }
            | Self::CoachHint { t, .. } => *t,
        }
    }

    /// For `SettleDone`: true when settling succeeded (`status == 0`); `None` for other events.
    #[must_use]
    pub fn settle_succeeded(&self) -> Option<bool> {
        match self {
            Self::SettleDone { status, .. } => Some(*status == 0),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_timestamps() {
        let t = Time::constant(1_768_507_200, 0);
        let e = GuiderEvent::SettingsChanged { t };
        assert_eq!(e.phd2_name(), "ConfigurationChange");
        assert_eq!(e.timestamp(), t);
        let g = GuiderEvent::GuideStep(GuideStepEvent::new(t));
        assert_eq!(g.phd2_name(), "GuideStep");
        assert_eq!(g.timestamp(), t);
        let a = AlertEvent {
            t,
            code: GuideErrorCode::StarLost,
            severity: GuideErrorSeverity::Critical,
            message: String::new(),
            detail: None,
            incident_id: None,
        };
        assert_eq!(a.type_name(), "error");
        let d = GuiderEvent::SettleDone {
            t,
            status: 0,
            error: None,
            total_frames: 3,
            dropped_frames: 0,
        };
        assert_eq!(d.settle_succeeded(), Some(true));
        assert_eq!(e.settle_succeeded(), None);
    }

    #[test]
    fn m7_event_names() {
        let t = Time::constant(1_768_507_200, 0);
        let probe = GuiderEvent::DecPlayProbe {
            t,
            measured: true,
            message: String::new(),
        };
        assert_eq!(probe.phd2_name(), "DecPlayMeasured");
        assert_eq!(probe.timestamp(), t);
        let coach = GuiderEvent::CoachStatus {
            t,
            status: Box::default(),
        };
        assert_eq!(coach.phd2_name(), "Coach");
        let hint = GuiderEvent::CoachHint {
            t,
            hint: Box::default(),
        };
        assert_eq!(hint.phd2_name(), "Hint");
        assert_eq!(hint.timestamp(), t);
        let deleted = GuiderEvent::IncidentDeleted { t, id: "x".into() };
        assert_eq!(deleted.phd2_name(), "IncidentDeleted");
    }
}
