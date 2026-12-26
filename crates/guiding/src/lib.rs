// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guider host layer: the [`Guider`] trait every guider source implements (internal engine,
//! PHD2, direct mount guiding, simulator) and the status, notification and record types the
//! application service and the API are built on.
//!
//! The internal guider wraps `ferrosky-guide-engine` (ARCHITECTURE §10.3); PHD2 is reached over
//! its JSON-RPC event server. Implementations are thread-safe and cheap to share behind an
//! `Arc<dyn Guider>`.

pub mod advanced;
pub mod direct;
pub mod dither_offset;
pub mod internal;
pub mod phd2;
pub mod rms;
pub mod sim;

pub use advanced::{
    AdvancedGuider, AdvancedGuiderStatus, DecBacklashStateInfo, DecDriftStateInfo,
    GuideAlgorithmStateInfo, GuideIncident, GuideIncidentAction, GuideIncidentDiagnosis,
    GuideIncidentEvent, GuideIncidentEvidence, GuideIncidentFrame, GuideIncidentImage,
    GuideIncidentList, GuideIncidentMarker, GuideIncidentRecorder, GuideIncidentSummary,
    GuideIncidentTags, GuideIncidentTrigger, GuideTimingInfo, GuiderSettingDescriptor,
    GuidingCoachApi, GuidingStatsInfo, PeriodicErrorStateInfo,
};
pub use ferrosky_core::meta::RmsMeta;
use ferrosky_guide_engine::guiding::events::GuideStepTiming;

use std::fmt;
use std::sync::Arc;

use ferrosky_core::CancellationToken;
use futures::future::BoxFuture;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

/// Which implementation drives the guider slot (`settings.guiding.source`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GuiderSource {
    /// The built-in engine (`ferrosky-guide-engine`) on the guide camera.
    #[default]
    Internal,
    /// An external PHD2 instance over its event server.
    Phd2,
    /// Direct guiding: dithers as mount pulses, no guide camera (PINS `DirectGuider`).
    Direct,
    /// The engine's simulator as guide-frame source.
    Simulator,
    /// A read-only mirror of the group leader's guider (`peer:guider`, M11 followers).
    Peer,
    /// A Lacerta MGEN-2 standalone autoguider on a serial port.
    Mgen2,
    /// A Lacerta MGEN-3 standalone autoguider through the vendor's library.
    Mgen3,
}

impl GuiderSource {
    /// All sources in declaration order.
    pub const ALL: [Self; 7] = [
        Self::Internal,
        Self::Phd2,
        Self::Direct,
        Self::Simulator,
        Self::Peer,
        Self::Mgen2,
        Self::Mgen3,
    ];

    /// Wire name (`internal`, `phd2`, `direct`, `simulator`, `peer`, `mgen2`, `mgen3`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Phd2 => "phd2",
            Self::Direct => "direct",
            Self::Simulator => "simulator",
            Self::Peer => "peer",
            Self::Mgen2 => "mgen2",
            Self::Mgen3 => "mgen3",
        }
    }
}

impl fmt::Display for GuiderSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Host-level guider state (PINS `AdvancedGuiderStates` plus the connection states).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GuiderState {
    /// Not connected.
    #[default]
    Disconnected,
    /// Connection in progress.
    Connecting,
    /// Connected and idle (no exposures).
    Stopped,
    /// Looping exposures without a selected star.
    Looping,
    /// Looping with a selected guide star.
    Selected,
    /// Calibrating.
    Calibrating,
    /// Guiding.
    Guiding,
    /// The guide star was lost while guiding.
    LostLock,
    /// Trying to find the guide star again.
    Reacquiring,
    /// Guiding is paused (exposures may continue).
    Paused,
    /// The guider failed and needs operator action.
    Failed,
}

impl GuiderState {
    /// Wire name (camelCase).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Stopped => "stopped",
            Self::Looping => "looping",
            Self::Selected => "selected",
            Self::Calibrating => "calibrating",
            Self::Guiding => "guiding",
            Self::LostLock => "lostLock",
            Self::Reacquiring => "reacquiring",
            Self::Paused => "paused",
            Self::Failed => "failed",
        }
    }

    /// True while exposures run (looping, selected, calibrating, guiding and the lost-star states).
    #[must_use]
    pub fn is_capturing(self) -> bool {
        matches!(
            self,
            Self::Looping
                | Self::Selected
                | Self::Calibrating
                | Self::Guiding
                | Self::LostLock
                | Self::Reacquiring
                | Self::Paused
        )
    }

    /// True while guide corrections are being issued or held (guiding and its sub-states).
    #[must_use]
    pub fn is_guiding(self) -> bool {
        matches!(
            self,
            Self::Guiding | Self::LostLock | Self::Reacquiring | Self::Paused
        )
    }
}

impl fmt::Display for GuiderState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Guide pulse direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PulseDirection {
    /// North (Dec +).
    North,
    /// South (Dec −).
    South,
    /// East (RA −).
    East,
    /// West (RA +).
    West,
}

/// A position on the guide frame, camera pixels (unbinned frame coordinates as delivered).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockPosition {
    /// X, pixels.
    pub x: f64,
    /// Y, pixels.
    pub y: f64,
}

/// The current guide star (PINS `AdvancedGuideStar`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarInfo {
    /// Centroid X, pixels.
    pub x: f64,
    /// Centroid Y, pixels.
    pub y: f64,
    /// Signal-to-noise ratio.
    pub snr: f64,
    /// Star mass (background-subtracted flux, ADU).
    pub mass: f64,
    /// Half-flux diameter, pixels.
    pub hfd: f64,
    /// Primary (guide) star.
    pub is_primary: bool,
    /// Used for the multi-star centroid.
    pub used: bool,
    /// Weight in the multi-star average.
    pub weight: f64,
    /// Why the star was rejected, if it was.
    pub reject_reason: Option<String>,
}

/// Progress of a running settle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleProgress {
    /// Current distance from the lock position, pixels.
    pub distance_px: f64,
    /// Seconds within tolerance so far.
    pub time_s: f64,
    /// Required seconds within tolerance.
    pub settle_time_s: f64,
    /// The star is locked.
    pub star_locked: bool,
}

/// Snapshot of the guider published on [`Guider::status`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiderStatus {
    /// State.
    pub state: GuiderState,
    /// Connected.
    pub connected: bool,
    /// Implementation.
    pub source: GuiderSource,
    /// Guide camera or PHD2 equipment name.
    pub camera_name: Option<String>,
    /// Guide exposure, seconds.
    pub exposure_s: Option<f64>,
    /// Image scale, arcseconds per guide pixel (`None` when unknown).
    pub pixel_scale_arcsec: Option<f64>,
    /// Number of the last processed frame.
    pub frame_number: u64,
    /// RMS over the current statistics window (px and arcsec, plus peaks).
    pub rms: Option<RmsMeta>,
    /// Number of steps used to calculate the current RMS.
    #[serde(default)]
    pub rms_samples: u32,
    /// A settle is in progress.
    pub settling: bool,
    /// Progress of the running settle.
    pub settle: Option<SettleProgress>,
    /// Lock position.
    pub lock_position: Option<LockPosition>,
    /// Current guide star.
    pub star: Option<StarInfo>,
    /// Stars used for the centroid (multi-star).
    pub stars_used: u32,
    /// A calibration is available.
    pub calibrated: bool,
    /// Last error or alert text.
    pub last_error: Option<String>,
}

/// Result of a settle (after start of guiding or a dither).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleReport {
    /// The star stayed within tolerance for the settle time before the timeout.
    pub success: bool,
    /// Failure reason.
    pub error: Option<String>,
    /// Frames during the settle.
    pub total_frames: u32,
    /// Frames without a star.
    pub dropped_frames: u32,
    /// Wall time of the settle, seconds.
    pub duration_s: f64,
}

/// Settle criteria (PHD2 `settle` object).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleSpec {
    /// Tolerance, guide pixels.
    pub pixels: f64,
    /// Seconds the star must stay within tolerance.
    pub time_s: f64,
    /// Give up after this many seconds.
    pub timeout_s: f64,
}

impl Default for SettleSpec {
    /// NINA defaults: 1.5 px, 10 s, 40 s.
    fn default() -> Self {
        Self {
            pixels: 1.5,
            time_s: 10.0,
            timeout_s: 40.0,
        }
    }
}

/// A dither request.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DitherSpec {
    /// Maximum dither amount, guide pixels.
    pub pixels: f64,
    /// Dither in RA only.
    pub ra_only: bool,
    /// Settle criteria after the dither.
    pub settle: SettleSpec,
}

/// Result of a star selection (PINS `AdvancedStarSelectionResult`, success case).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarSelection {
    /// Selected star.
    pub star: StarInfo,
    /// Secondary stars found around it (multi-star).
    pub secondary_stars: u32,
}

/// One calibration point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationPoint {
    /// Direction of the calibration move.
    pub direction: PulseDirection,
    /// Step index.
    pub step: u32,
    /// Star X, pixels.
    pub x: f64,
    /// Star Y, pixels.
    pub y: f64,
}

/// A calibration (PINS `AdvancedGuiderCalibration`; PHD2 `get_calibration_data`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationInfo {
    /// When it was taken.
    pub time: Option<Timestamp>,
    /// RA axis angle, degrees.
    pub ra_angle_deg: f64,
    /// Dec axis angle, degrees.
    pub dec_angle_deg: f64,
    /// RA rate, pixels per second.
    pub ra_rate_px_per_s: f64,
    /// Dec rate, pixels per second.
    pub dec_rate_px_per_s: f64,
    /// RA rate, arcseconds per second (`None` without pixel scale).
    pub ra_rate_arcsec_per_s: Option<f64>,
    /// Dec rate, arcseconds per second.
    pub dec_rate_arcsec_per_s: Option<f64>,
    /// Orthogonality error, degrees.
    pub orthogonality_error_deg: f64,
    /// Declination at calibration, degrees.
    pub declination_deg: Option<f64>,
    /// Pier side at calibration (`east`, `west`, `unknown`).
    pub pier_side: Option<String>,
    /// Binning at calibration.
    pub binning: u32,
    /// RA steps.
    pub ra_steps: u32,
    /// Dec steps.
    pub dec_steps: u32,
    /// Last calibration issue (PHD2 sanity check), if any.
    pub last_issue: Option<String>,
    /// Dec must be reversed after a meridian flip.
    pub dec_flip_required: bool,
    /// Recorded points.
    pub points: Vec<CalibrationPoint>,
}

/// One guide step (PINS `AdvancedGuideStep`, PHD2 `GuideStep` event).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideStepRecord {
    /// Step sequence, strictly increasing per guider session (assigned by the host).
    pub seq: u64,
    /// Time of the frame.
    pub time: Timestamp,
    /// Seconds since guiding started.
    pub elapsed_s: f64,
    /// Frame number.
    pub frame: u64,
    /// Camera X offset from the lock position, pixels.
    pub dx: f64,
    /// Camera Y offset from the lock position, pixels.
    pub dy: f64,
    /// RA distance before the algorithm, pixels.
    pub ra_distance_raw: f64,
    /// Dec distance before the algorithm, pixels.
    pub dec_distance_raw: f64,
    /// Arcseconds per guide pixel at this measurement, if known.
    #[serde(default)]
    pub pixel_scale_arcsec: Option<f64>,
    /// RA distance after the algorithm (the correction requested), pixels.
    pub ra_distance_guide: f64,
    /// Dec distance after the algorithm, pixels.
    pub dec_distance_guide: f64,
    /// RA pulse direction (`None` = no pulse).
    pub ra_direction: Option<PulseDirection>,
    /// RA pulse duration, ms.
    pub ra_duration_ms: u32,
    /// The RA pulse hit the maximum duration.
    pub ra_limited: bool,
    /// Dec pulse direction.
    pub dec_direction: Option<PulseDirection>,
    /// Dec pulse duration, ms.
    pub dec_duration_ms: u32,
    /// The Dec pulse hit the maximum duration.
    pub dec_limited: bool,
    /// Star mass.
    pub star_mass: f64,
    /// Star SNR.
    pub snr: f64,
    /// Star HFD, pixels.
    pub hfd: f64,
    /// Stars used in the centroid.
    pub stars_used: u32,
    /// Recorded while settling.
    pub settling: bool,
    /// Engine or PHD2 error code (`None` = ok).
    pub error_code: Option<i32>,
    /// Per-step timing from the internal guider.
    #[serde(default)]
    pub timing: Option<GuideStepTiming>,
}

/// The latest processed guide frame (PINS `AdvancedGuiderFrame`).
#[derive(Clone, Debug, PartialEq)]
pub struct GuideFrameSnapshot {
    /// Frame number.
    pub frame: u64,
    /// Exposure start.
    pub time: Timestamp,
    /// Width, pixels.
    pub width: u32,
    /// Height, pixels.
    pub height: u32,
    /// Significant bits per pixel.
    pub bit_depth: u32,
    /// Row-major pixels (shared, never copied per subscriber).
    pub pixels: Arc<[u16]>,
    /// Lock position.
    pub lock_position: Option<LockPosition>,
    /// Detected stars with overlays.
    pub stars: Vec<StarInfo>,
}

/// Alert severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertSeverity {
    /// Informational.
    Info,
    /// Warning.
    Warning,
    /// Critical: guiding is not working.
    Critical,
}

/// A guider alert (PINS `AdvancedGuiderAlert`, PHD2 `Alert` event).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiderAlert {
    /// Time.
    pub time: Timestamp,
    /// Severity.
    pub severity: AlertSeverity,
    /// Numeric code (engine `GuideErrorCode`, 0 for PHD2).
    pub code: i32,
    /// Code name.
    pub code_name: Option<String>,
    /// Short title or the PHD2 message.
    pub title: String,
    /// Explanation.
    pub explanation: Option<String>,
    /// Suggested fix.
    pub fix: Option<String>,
    /// Detail.
    pub detail: Option<String>,
}

/// The guide star was lost (PHD2 `StarLost`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarLostInfo {
    /// Time.
    pub time: Timestamp,
    /// Frame number.
    pub frame: u64,
    /// Star mass of the failed measurement.
    pub star_mass: f64,
    /// SNR of the failed measurement.
    pub snr: f64,
    /// Average distance before the loss, pixels.
    pub avg_dist: f64,
    /// Error code.
    pub error_code: i32,
    /// Diagnosis text.
    pub status: String,
}

/// Events pushed on [`Guider::notifications`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum GuiderNotification {
    /// A guide step was processed.
    Step(GuideStepRecord),
    /// The state changed.
    StateChanged {
        /// New state.
        state: GuiderState,
        /// Previous state.
        previous: GuiderState,
    },
    /// A settle started.
    SettleBegin {
        /// Time.
        time: Timestamp,
    },
    /// Settle progress.
    SettleProgress(SettleProgress),
    /// A settle ended.
    SettleDone(SettleReport),
    /// An alert.
    Alert(GuiderAlert),
    /// The star was lost.
    StarLost(StarLostInfo),
    /// A new guide frame is available through [`Guider::latest_frame`].
    FrameAvailable {
        /// Frame number.
        frame: u64,
        /// Time.
        time: Timestamp,
    },
    /// Guiding dithered by an offset.
    Dithered {
        /// X offset, pixels.
        dx: f64,
        /// Y offset, pixels.
        dy: f64,
    },
    /// Calibration started.
    CalibrationStarted {
        /// Time.
        time: Timestamp,
    },
    /// One calibration step.
    CalibrationStep {
        /// Calibration phase description (e.g. `west`, `backlash`, `north`).
        phase: String,
        /// The point recorded.
        point: CalibrationPoint,
    },
    /// Calibration completed.
    CalibrationComplete(CalibrationInfo),
    /// Calibration failed.
    CalibrationFailed {
        /// Reason.
        reason: String,
    },
    /// Guiding Coach status update (PINS event type `coach`).
    Coach(Box<advanced::CoachStatus>),
    /// A new live coaching hint (PINS event type `hint`).
    Hint(Box<advanced::CoachFinding>),
    /// An incident started recording, was saved or deleted (PINS event type `incident`).
    Incident(Box<GuideIncidentEvent>),
    /// A note of a learning part of the guider: Predictive, the periodic error, the Dec
    /// direction of guide mode Drift, the pulse model or the Dec play probe (PINS logs them).
    Note(GuiderNote),
}

/// A note of a learning part of the guider ([`GuiderNotification::Note`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuiderNote {
    /// Time.
    pub time: Timestamp,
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

/// Errors of guider operations.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GuiderError {
    /// The guider is not connected.
    #[error("guider not connected")]
    NotConnected,
    /// The operation is not allowed in the current state.
    #[error("invalid guider state: {0}")]
    InvalidState(String),
    /// Another operation is running.
    #[error("guider busy")]
    Busy,
    /// Cancelled.
    #[error("cancelled")]
    Cancelled,
    /// Timed out.
    #[error("timed out: {0}")]
    Timeout(String),
    /// The source does not support the operation.
    #[error("not supported: {0}")]
    Unsupported(String),
    /// The guider is a read-only mirror of the group leader's guider (`409 peer-read-only`).
    #[error("the guider is read-only on this instance")]
    PeerReadOnly,
    /// The operation failed.
    #[error("{0}")]
    Failed(String),
}

/// A guider source in the guider slot.
///
/// All futures are `Send`; long-running operations take a [`CancellationToken`]. Status is a
/// latest-wins `watch`, events are a lossy `broadcast` (subscribers that lag lose events; the
/// step history is the lossless path via [`Guider::steps_after`]).
pub trait Guider: Send + Sync {
    /// Implementation kind.
    fn source(&self) -> GuiderSource;
    /// Latest status.
    fn status(&self) -> watch::Receiver<GuiderStatus>;
    /// Event stream.
    fn notifications(&self) -> broadcast::Receiver<GuiderNotification>;
    /// Connect (PHD2: connect to the server and its equipment; internal: claim the guide camera).
    fn connect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>>;
    /// Disconnect, stopping exposures first.
    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Start looping exposures without guiding.
    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Stop looping and guiding.
    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Select the best star automatically.
    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Select the star nearest `(x, y)` (frame pixels).
    fn select_star(&self, x: f64, y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>>;
    /// Start guiding (calibrating first when needed or forced) and wait for the settle.
    fn start_guiding<'a>(
        &'a self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>>;
    /// Stop guiding (looping continues where the source supports it).
    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Pause or resume guiding.
    fn set_paused(&self, paused: bool) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Dither and wait for the settle.
    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>>;
    /// Forget the calibration.
    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>>;
    /// Current calibration.
    fn calibration(&self) -> Option<CalibrationInfo>;
    /// Steps with `seq > seq`, oldest first, at most `limit`.
    fn steps_after(&self, seq: u64, limit: usize) -> Vec<GuideStepRecord>;
    /// RMS of the steps between `from` and `to` (an exposure window); `None` without steps.
    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta>;
    /// Latest processed guide frame.
    fn latest_frame(&self) -> Option<GuideFrameSnapshot>;
    /// Rich live data for sources running in-process.
    fn advanced(&self) -> Option<&dyn AdvancedGuider> {
        None
    }
    /// The Guiding Coach of sources that have one (the internal guider).
    fn coach(&self) -> Option<&dyn GuidingCoachApi> {
        None
    }
    /// The incident flight recorder of sources that have one (the internal guider).
    fn incident_recorder(&self) -> Option<&dyn GuideIncidentRecorder> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_and_state_wire_names_match_serde() {
        for s in GuiderSource::ALL {
            assert_eq!(
                serde_json::to_value(s).unwrap(),
                serde_json::Value::from(s.as_str())
            );
        }
        for s in [GuiderState::LostLock, GuiderState::Disconnected] {
            assert_eq!(
                serde_json::to_value(s).unwrap(),
                serde_json::Value::from(s.as_str())
            );
        }
        assert!(GuiderState::Paused.is_guiding() && !GuiderState::Looping.is_guiding());
        assert!(GuiderState::Looping.is_capturing() && !GuiderState::Stopped.is_capturing());
    }

    #[test]
    fn settle_defaults_match_nina() {
        let s = SettleSpec::default();
        assert!((s.pixels - 1.5).abs() < f64::EPSILON);
        assert!((s.time_s - 10.0).abs() < f64::EPSILON);
        assert!((s.timeout_s - 40.0).abs() < f64::EPSILON);
    }

    struct Dummy {
        status: watch::Sender<GuiderStatus>,
        events: broadcast::Sender<GuiderNotification>,
    }

    impl Guider for Dummy {
        fn source(&self) -> GuiderSource {
            GuiderSource::Simulator
        }
        fn status(&self) -> watch::Receiver<GuiderStatus> {
            self.status.subscribe()
        }
        fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
            self.events.subscribe()
        }
        fn connect<'a>(
            &'a self,
            _ct: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Err(GuiderError::NotConnected) })
        }
        fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn select_star(
            &self,
            _x: f64,
            _y: f64,
        ) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
            Box::pin(async { Err(GuiderError::Unsupported("select".into())) })
        }
        fn start_guiding<'a>(
            &'a self,
            _force: bool,
            _settle: SettleSpec,
            _ct: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
            Box::pin(async { Ok(SettleReport::default()) })
        }
        fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn set_paused(&self, _paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn dither<'a>(
            &'a self,
            _d: DitherSpec,
            _ct: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
            Box::pin(async { Err(GuiderError::Cancelled) })
        }
        fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
            Box::pin(async { Ok(()) })
        }
        fn calibration(&self) -> Option<CalibrationInfo> {
            None
        }
        fn steps_after(&self, _seq: u64, _limit: usize) -> Vec<GuideStepRecord> {
            Vec::new()
        }
        fn rms_window(&self, _from: Timestamp, _to: Timestamp) -> Option<RmsMeta> {
            None
        }
        fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
            None
        }
    }

    #[tokio::test]
    async fn trait_is_object_safe() {
        let (status, _) = watch::channel(GuiderStatus::default());
        let (events, _) = broadcast::channel(4);
        let g: Arc<dyn Guider> = Arc::new(Dummy { status, events });
        assert_eq!(g.source(), GuiderSource::Simulator);
        assert_eq!(g.start_looping().await, Err(GuiderError::NotConnected));
        assert!(g.advanced().is_none());
        assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
    }
}
