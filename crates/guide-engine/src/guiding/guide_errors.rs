// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/GuideErrors.cs

//! Stable error codes with human-readable explanations and fixes.

use serde::{Deserialize, Serialize};

/// Severity of a guide error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GuideErrorSeverity {
    /// Informational.
    Info,
    /// Warning.
    #[default]
    Warning,
    /// Stops guiding (triggers a push notification in the host).
    Critical,
}

/// A catalogued error: code, severity and English texts (the UI translates by code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideErrorInfo {
    /// Code.
    pub code: GuideErrorCode,
    /// Severity.
    pub severity: GuideErrorSeverity,
    /// Short title.
    pub title: String,
    /// What happened.
    pub explanation: String,
    /// What to do.
    pub fix: String,
}

/// Stable error codes shared by logs, API and UI. Never renumber; append only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(i32)]
pub enum GuideErrorCode {
    /// `None` (0).
    #[default]
    None = 0,
    /// `StarLost` (100).
    StarLost = 100,
    /// `StarReacquireTimeout` (101).
    StarReacquireTimeout = 101,
    /// `StarSaturated` (102).
    StarSaturated = 102,
    /// `StarLowSnr` (103).
    StarLowSnr = 103,
    /// `StarMassChanged` (104).
    StarMassChanged = 104,
    /// `NoStarFound` (105).
    NoStarFound = 105,
    /// `LockPositionNearEdge` (106).
    LockPositionNearEdge = 106,
    /// `PrimaryEstimatedFromSecondaries` (107).
    PrimaryEstimatedFromSecondaries = 107,
    /// `StarReacquired` (108).
    StarReacquired = 108,
    /// `SecondaryStarsRefreshed` (109).
    SecondaryStarsRefreshed = 109,
    /// `CalibrationFailedRaNoMove` (200).
    CalibrationFailedRaNoMove = 200,
    /// `CalibrationFailedDecNoMove` (201).
    CalibrationFailedDecNoMove = 201,
    /// `CalibrationFailedBacklash` (202).
    CalibrationFailedBacklash = 202,
    /// `CalibrationFailedStarLost` (203).
    CalibrationFailedStarLost = 203,
    /// `CalibrationFewSteps` (210).
    CalibrationFewSteps = 210,
    /// `CalibrationNotOrthogonal` (211).
    CalibrationNotOrthogonal = 211,
    /// `CalibrationRateRatio` (212).
    CalibrationRateRatio = 212,
    /// `CalibrationDecRateChanged` (213).
    CalibrationDecRateChanged = 213,
    /// `CalibrationInvalidated` (220).
    CalibrationInvalidated = 220,
    /// `CalibrationHighDeclination` (221).
    CalibrationHighDeclination = 221,
    /// `CalibrationGuideRateChanged` (222).
    CalibrationGuideRateChanged = 222,
    /// `NotCalibrated` (223).
    NotCalibrated = 223,
    /// `CalibrationFlipped` (224).
    CalibrationFlipped = 224,
    /// `DecFlipCorrected` (225).
    DecFlipCorrected = 225,
    /// `CalibrationReturnIncomplete` (226).
    CalibrationReturnIncomplete = 226,
    /// `RotatorTurnedGuideCamera` (227).
    RotatorTurnedGuideCamera = 227,
    /// `CalibrationRotatorUnknown` (228).
    CalibrationRotatorUnknown = 228,
    /// `PulseLimitReached` (300).
    PulseLimitReached = 300,
    /// `RunawayDetected` (301).
    RunawayDetected = 301,
    /// `MountNotResponding` (302).
    MountNotResponding = 302,
    /// `MountSlewing` (303).
    MountSlewing = 303,
    /// `MountParked` (304).
    MountParked = 304,
    /// `MountTrackingOff` (305).
    MountTrackingOff = 305,
    /// `MountDisconnected` (306).
    MountDisconnected = 306,
    /// `PulseOutputFailed` (307).
    PulseOutputFailed = 307,
    /// `PierSideUnknown` (308).
    PierSideUnknown = 308,
    /// `PulseRejected` (309).
    PulseRejected = 309,
    /// `CameraCaptureFailed` (400).
    CameraCaptureFailed = 400,
    /// `CameraReconnecting` (401).
    CameraReconnecting = 401,
    /// `CameraFailed` (402).
    CameraFailed = 402,
    /// `CameraDisconnected` (403).
    CameraDisconnected = 403,
    /// `FrameProcessingSlow` (404).
    FrameProcessingSlow = 404,
    /// `SlowGuideFrame` (405).
    SlowGuideFrame = 405,
    /// `SettleTimeout` (500).
    SettleTimeout = 500,
    /// `DitherFailed` (501).
    DitherFailed = 501,
    /// `Internal` (900).
    Internal = 900,
}

impl GuideErrorCode {
    /// Every code in declaration order.
    pub const ALL: [Self; 47] = [
        Self::None,
        Self::StarLost,
        Self::StarReacquireTimeout,
        Self::StarSaturated,
        Self::StarLowSnr,
        Self::StarMassChanged,
        Self::NoStarFound,
        Self::LockPositionNearEdge,
        Self::PrimaryEstimatedFromSecondaries,
        Self::StarReacquired,
        Self::SecondaryStarsRefreshed,
        Self::CalibrationFailedRaNoMove,
        Self::CalibrationFailedDecNoMove,
        Self::CalibrationFailedBacklash,
        Self::CalibrationFailedStarLost,
        Self::CalibrationFewSteps,
        Self::CalibrationNotOrthogonal,
        Self::CalibrationRateRatio,
        Self::CalibrationDecRateChanged,
        Self::CalibrationInvalidated,
        Self::CalibrationHighDeclination,
        Self::CalibrationGuideRateChanged,
        Self::NotCalibrated,
        Self::CalibrationFlipped,
        Self::DecFlipCorrected,
        Self::CalibrationReturnIncomplete,
        Self::RotatorTurnedGuideCamera,
        Self::CalibrationRotatorUnknown,
        Self::PulseLimitReached,
        Self::RunawayDetected,
        Self::MountNotResponding,
        Self::MountSlewing,
        Self::MountParked,
        Self::MountTrackingOff,
        Self::MountDisconnected,
        Self::PulseOutputFailed,
        Self::PierSideUnknown,
        Self::PulseRejected,
        Self::CameraCaptureFailed,
        Self::CameraReconnecting,
        Self::CameraFailed,
        Self::CameraDisconnected,
        Self::FrameProcessingSlow,
        Self::SlowGuideFrame,
        Self::SettleTimeout,
        Self::DitherFailed,
        Self::Internal,
    ];

    /// The C# enum name (`ToString()`).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::StarLost => "StarLost",
            Self::StarReacquireTimeout => "StarReacquireTimeout",
            Self::StarSaturated => "StarSaturated",
            Self::StarLowSnr => "StarLowSnr",
            Self::StarMassChanged => "StarMassChanged",
            Self::NoStarFound => "NoStarFound",
            Self::LockPositionNearEdge => "LockPositionNearEdge",
            Self::PrimaryEstimatedFromSecondaries => "PrimaryEstimatedFromSecondaries",
            Self::StarReacquired => "StarReacquired",
            Self::SecondaryStarsRefreshed => "SecondaryStarsRefreshed",
            Self::CalibrationFailedRaNoMove => "CalibrationFailedRaNoMove",
            Self::CalibrationFailedDecNoMove => "CalibrationFailedDecNoMove",
            Self::CalibrationFailedBacklash => "CalibrationFailedBacklash",
            Self::CalibrationFailedStarLost => "CalibrationFailedStarLost",
            Self::CalibrationFewSteps => "CalibrationFewSteps",
            Self::CalibrationNotOrthogonal => "CalibrationNotOrthogonal",
            Self::CalibrationRateRatio => "CalibrationRateRatio",
            Self::CalibrationDecRateChanged => "CalibrationDecRateChanged",
            Self::CalibrationInvalidated => "CalibrationInvalidated",
            Self::CalibrationHighDeclination => "CalibrationHighDeclination",
            Self::CalibrationGuideRateChanged => "CalibrationGuideRateChanged",
            Self::NotCalibrated => "NotCalibrated",
            Self::CalibrationFlipped => "CalibrationFlipped",
            Self::DecFlipCorrected => "DecFlipCorrected",
            Self::CalibrationReturnIncomplete => "CalibrationReturnIncomplete",
            Self::RotatorTurnedGuideCamera => "RotatorTurnedGuideCamera",
            Self::CalibrationRotatorUnknown => "CalibrationRotatorUnknown",
            Self::PulseLimitReached => "PulseLimitReached",
            Self::RunawayDetected => "RunawayDetected",
            Self::MountNotResponding => "MountNotResponding",
            Self::MountSlewing => "MountSlewing",
            Self::MountParked => "MountParked",
            Self::MountTrackingOff => "MountTrackingOff",
            Self::MountDisconnected => "MountDisconnected",
            Self::PulseOutputFailed => "PulseOutputFailed",
            Self::PierSideUnknown => "PierSideUnknown",
            Self::PulseRejected => "PulseRejected",
            Self::CameraCaptureFailed => "CameraCaptureFailed",
            Self::CameraReconnecting => "CameraReconnecting",
            Self::CameraFailed => "CameraFailed",
            Self::CameraDisconnected => "CameraDisconnected",
            Self::FrameProcessingSlow => "FrameProcessingSlow",
            Self::SlowGuideFrame => "SlowGuideFrame",
            Self::SettleTimeout => "SettleTimeout",
            Self::DitherFailed => "DitherFailed",
            Self::Internal => "Internal",
        }
    }
}

/// `(code, severity, title, explanation, fix)` in C# catalog order.
const ENTRIES: &[(GuideErrorCode, GuideErrorSeverity, &str, &str, &str)] = &[
    (
        GuideErrorCode::StarLost,
        GuideErrorSeverity::Warning,
        "Guide star lost",
        "The guide star could not be found in the last frame. No corrections are sent while it is lost.",
        "Check for clouds, obstructions or dew. The guider keeps searching automatically.",
    ),
    (
        GuideErrorCode::StarReacquireTimeout,
        GuideErrorSeverity::Critical,
        "Guide star could not be reacquired",
        "The star stayed lost longer than the reacquire timeout. The guider keeps searching and guides on once it finds the star again, unless it is set to stop at the timeout.",
        "Check the sky and optics, then restart guiding (the sequencer's Restore Guiding trigger can do this).",
    ),
    (
        GuideErrorCode::StarSaturated,
        GuideErrorSeverity::Warning,
        "Guide star saturated",
        "The guide star's peak is saturated, which degrades centroid precision.",
        "Reduce exposure or gain, or let auto-selection choose a fainter star.",
    ),
    (
        GuideErrorCode::StarLowSnr,
        GuideErrorSeverity::Warning,
        "Low star SNR",
        "The guide star's signal-to-noise ratio is low; centroids become noisy.",
        "Increase exposure or gain, or check focus of the guide camera.",
    ),
    (
        GuideErrorCode::StarMassChanged,
        GuideErrorSeverity::Warning,
        "Star brightness changed abruptly",
        "The star's brightness changed more than the mass-change threshold; the frame was ignored.",
        "Usually passing clouds. If it persists, raise the mass-change threshold.",
    ),
    (
        GuideErrorCode::NoStarFound,
        GuideErrorSeverity::Warning,
        "No suitable guide star",
        "Automatic star selection found no star meeting the SNR and saturation criteria.",
        "Increase exposure/gain, check focus and that the guide scope isn't covered.",
    ),
    (
        GuideErrorCode::LockPositionNearEdge,
        GuideErrorSeverity::Warning,
        "Lock position too close to the edge",
        "The requested lock position is too close to the frame edge for the search region.",
        "Choose a star further from the edge or reduce the dither amount.",
    ),
    (
        GuideErrorCode::PrimaryEstimatedFromSecondaries,
        GuideErrorSeverity::Info,
        "Primary star estimated",
        "The primary star was not measurable; its position was estimated from the secondary stars.",
        "No action needed. Frequent occurrences suggest choosing a different primary.",
    ),
    (
        GuideErrorCode::StarReacquired,
        GuideErrorSeverity::Info,
        "Guide star reacquired",
        "The guide star was found again and guiding resumed.",
        "No action needed.",
    ),
    (
        GuideErrorCode::SecondaryStarsRefreshed,
        GuideErrorSeverity::Info,
        "Secondary stars found again",
        "The secondary guide stars were no longer where they were expected (the guide star may have changed to a neighbouring star, or the field moved), so they were found again around the guide star.",
        "No action needed. If it happens often, check for clouds and that the guide star is not lost.",
    ),
    (
        GuideErrorCode::CalibrationFailedRaNoMove,
        GuideErrorSeverity::Critical,
        "Calibration failed: RA did not move",
        "The star did not move far enough in RA during calibration.",
        "Check the guide output connection (mount/ST4), the guide rate, and that the mount is tracking and unparked.",
    ),
    (
        GuideErrorCode::CalibrationFailedDecNoMove,
        GuideErrorSeverity::Critical,
        "Calibration failed: Dec did not move",
        "The star did not move far enough in Dec during calibration.",
        "Check Dec backlash, balance, cable snags; or calibrate/guide RA-only.",
    ),
    (
        GuideErrorCode::CalibrationFailedBacklash,
        GuideErrorSeverity::Critical,
        "Calibration failed: Dec backlash not cleared",
        "Dec backlash could not be cleared before the Dec calibration move.",
        "Reduce Dec backlash (gear mesh, balance slightly east-heavy in Dec) and recalibrate.",
    ),
    (
        GuideErrorCode::CalibrationFailedStarLost,
        GuideErrorSeverity::Critical,
        "Calibration failed: star lost",
        "The calibration star was lost too often during calibration.",
        "Choose a brighter star away from the edge and retry.",
    ),
    (
        GuideErrorCode::CalibrationFewSteps,
        GuideErrorSeverity::Warning,
        "Calibration used few steps",
        "Calibration completed with fewer than 4 steps on an axis, so it may be inaccurate.",
        "Reduce the calibration step size and recalibrate.",
    ),
    (
        GuideErrorCode::CalibrationNotOrthogonal,
        GuideErrorSeverity::Warning,
        "Calibration axes not perpendicular",
        "The measured RA and Dec axes are more than 12.5° from perpendicular.",
        "Check for Dec backlash, cable snag or wind during calibration; recalibrate.",
    ),
    (
        GuideErrorCode::CalibrationRateRatio,
        GuideErrorSeverity::Warning,
        "Unexpected RA/Dec rate ratio",
        "The ratio of RA to Dec calibration rates doesn't match the declination.",
        "Check the mount's reported declination and guide rates; recalibrate near Dec 0 if possible.",
    ),
    (
        GuideErrorCode::CalibrationDecRateChanged,
        GuideErrorSeverity::Warning,
        "Dec rate differs from last calibration",
        "The Dec rate differs by more than 20% from the previous calibration with the same setup.",
        "Recalibrate; check for backlash or a mechanical problem.",
    ),
    (
        GuideErrorCode::CalibrationInvalidated,
        GuideErrorSeverity::Info,
        "Calibration invalidated",
        "The stored calibration no longer matches the camera, binning or focal length.",
        "A new calibration will run when guiding starts.",
    ),
    (
        GuideErrorCode::CalibrationHighDeclination,
        GuideErrorSeverity::Warning,
        "Calibration taken at high declination",
        "The calibration was made above |60°| declination, so declination compensation is unreliable.",
        "Recalibrate closer to the celestial equator for best results.",
    ),
    (
        GuideErrorCode::CalibrationGuideRateChanged,
        GuideErrorSeverity::Warning,
        "Guide rate changed",
        "The mount's guide rate differs by more than 5% from the calibration.",
        "Recalibrate, or restore the previous guide rate.",
    ),
    (
        GuideErrorCode::NotCalibrated,
        GuideErrorSeverity::Warning,
        "Not calibrated",
        "Guiding requires a calibration.",
        "Start guiding with calibration.",
    ),
    (
        GuideErrorCode::CalibrationFlipped,
        GuideErrorSeverity::Info,
        "Calibration flipped for pier side",
        "The calibration was adjusted for the new pier side after a meridian flip.",
        "No action needed.",
    ),
    (
        GuideErrorCode::DecFlipCorrected,
        GuideErrorSeverity::Warning,
        "Dec direction corrected after flip",
        "Dec corrections increased the error after the meridian flip, so the Dec direction was inverted and the mount setting saved.",
        "No action needed; recalibrating is recommended if guiding looks unstable.",
    ),
    (
        GuideErrorCode::CalibrationReturnIncomplete,
        GuideErrorSeverity::Warning,
        "Calibration return move incomplete",
        "The star did not return near its starting point during calibration; this may indicate backlash or a slipping clutch.",
        "Check the mount mechanics and recalibrate.",
    ),
    (
        GuideErrorCode::RotatorTurnedGuideCamera,
        GuideErrorSeverity::Info,
        "Rotator turned the guide camera",
        "The rotator turns the guide camera. After a rotation the guide star is gone and the calibration no longer fits, and frames taken while it turns are smeared. Guiding waits until the rotator has stopped, then starts with a new guide star and the calibration turned with the rotator.",
        "No action needed. If guiding pushes the star away after a rotator move, switch the setting 'Rotator turns the guide camera' between Yes and Reversed, or set it to No when the guide camera does not turn with the rotator, and calibrate again. If the rotator never reports that it stopped, check its driver; guiding starts anyway after 2 minutes.",
    ),
    (
        GuideErrorCode::CalibrationRotatorUnknown,
        GuideErrorSeverity::Warning,
        "Calibration without rotator angle",
        "The kept calibration has no rotator angle (it was made before the guider recorded one, or without a rotator), so the guider can't tell whether the rotator turned the guide camera since. The current angle is taken as the calibration's.",
        "Calibrate again if the guide camera was turned since this calibration. After that, rotations are followed.",
    ),
    (
        GuideErrorCode::PulseLimitReached,
        GuideErrorSeverity::Warning,
        "Correction limited by max pulse",
        "Several consecutive corrections were clamped to the maximum pulse length.",
        "Check for a large drift (polar alignment, cable snag) or increase the max pulse duration.",
    ),
    (
        GuideErrorCode::RunawayDetected,
        GuideErrorSeverity::Critical,
        "Runaway guiding detected",
        "Corrections kept growing without reducing the error (e.g. wrong calibration sign). Guiding was stopped to protect the session.",
        "Clear the calibration and recalibrate; verify the pier-side/Dec-flip mount setting.",
    ),
    (
        GuideErrorCode::MountNotResponding,
        GuideErrorSeverity::Critical,
        "Mount not responding to corrections",
        "Several large corrections produced no star movement.",
        "Check the guide output connection (mount driver/ST4 cable) and that the mount is tracking.",
    ),
    (
        GuideErrorCode::MountSlewing,
        GuideErrorSeverity::Info,
        "Mount slewing — guiding paused",
        "Guiding pauses automatically while the mount slews.",
        "Guiding resumes after the slew. If this appears while the mount is not slewing, turn off the guider setting 'Pause while mount slews'.",
    ),
    (
        GuideErrorCode::MountParked,
        GuideErrorSeverity::Warning,
        "Mount parked — guiding paused",
        "The mount reports parked; no corrections are sent.",
        "Unpark the mount and restart guiding.",
    ),
    (
        GuideErrorCode::MountTrackingOff,
        GuideErrorSeverity::Warning,
        "Tracking off — guiding paused",
        "The mount is not tracking; no corrections are sent.",
        "Enable tracking; guiding resumes automatically. If the mount is tracking but its driver cannot report it, turn off the guider setting 'Pause when tracking is off'.",
    ),
    (
        GuideErrorCode::MountDisconnected,
        GuideErrorSeverity::Critical,
        "Mount disconnected",
        "The mount or guide output disconnected.",
        "Reconnect the mount and restart guiding.",
    ),
    (
        GuideErrorCode::PulseOutputFailed,
        GuideErrorSeverity::Warning,
        "Guide pulse failed",
        "A guide pulse could not be sent.",
        "Check the mount/guide port connection.",
    ),
    (
        GuideErrorCode::PulseRejected,
        GuideErrorSeverity::Warning,
        "Guide pulse rejected",
        "The mount driver reported that it did not carry out a guide pulse; the guider counts it as not sent.",
        "Check the driver log; a driver that rejects long pulses may need a smaller max pulse or backlash pulse.",
    ),
    (
        GuideErrorCode::PierSideUnknown,
        GuideErrorSeverity::Warning,
        "Pier side unknown",
        "The mount does not report its pier side; meridian flips cannot be compensated automatically.",
        "Recalibrate after each meridian flip, or use a driver that reports pier side.",
    ),
    (
        GuideErrorCode::CameraCaptureFailed,
        GuideErrorSeverity::Warning,
        "Guide exposure failed",
        "A guide camera exposure failed or timed out; retrying.",
        "Check the guide camera USB connection and power.",
    ),
    (
        GuideErrorCode::CameraReconnecting,
        GuideErrorSeverity::Warning,
        "Reconnecting guide camera",
        "Repeated exposure failures; reconnecting the guide camera.",
        "Check the guide camera USB connection and power.",
    ),
    (
        GuideErrorCode::CameraFailed,
        GuideErrorSeverity::Critical,
        "Guide camera failed",
        "The guide camera could not deliver frames after retries and a reconnect. Guiding was stopped.",
        "Check cables/power, reconnect the guide camera and restart guiding.",
    ),
    (
        GuideErrorCode::CameraDisconnected,
        GuideErrorSeverity::Critical,
        "Guide camera disconnected",
        "The guide camera is not connected.",
        "Connect the guide camera.",
    ),
    (
        GuideErrorCode::FrameProcessingSlow,
        GuideErrorSeverity::Warning,
        "Frame processing slow",
        "Over the last minute, at least half of the guide frames took too long to process, so the corrections reached the mount late. A single slow frame now and then is normal and only gets a note in the alert history and the log.",
        "Check what else keeps the computer busy, such as live stacking or other programs. Otherwise lower \"Max guide stars\", use binning or a subframe, or turn off noise reduction.",
    ),
    (
        GuideErrorCode::SlowGuideFrame,
        GuideErrorSeverity::Info,
        "Slow guide frame",
        "One guide frame took longer than usual to process, so any correction for it came a little late. This happens now and then when the computer is busy with other work, such as saving, plate solving or stacking an image of the main camera, and does no harm.",
        "No action needed. The guider warns when frames stay slow for a minute.",
    ),
    (
        GuideErrorCode::SettleTimeout,
        GuideErrorSeverity::Warning,
        "Settling timed out",
        "Guiding did not settle within the timeout.",
        "Increase settle tolerance/timeout, or check guiding performance.",
    ),
    (
        GuideErrorCode::DitherFailed,
        GuideErrorSeverity::Warning,
        "Dither failed",
        "Dither requires active, calibrated guiding.",
        "Start guiding before dithering.",
    ),
    (
        GuideErrorCode::Internal,
        GuideErrorSeverity::Critical,
        "Internal guider error",
        "An unexpected error occurred in the guider.",
        "See the log for details and report the issue.",
    ),
];

/// Human-readable explanation and suggested fix per error code (English; UI translates by code).
pub struct GuideErrorCatalog;

impl GuideErrorCatalog {
    /// The entry for `code`; codes without an entry get a warning whose title and explanation
    /// are the code name.
    #[must_use]
    pub fn get(code: GuideErrorCode) -> GuideErrorInfo {
        ENTRIES.iter().find(|e| e.0 == code).map_or_else(
            || GuideErrorInfo {
                code,
                severity: GuideErrorSeverity::Warning,
                title: code.name().to_string(),
                explanation: code.name().to_string(),
                fix: String::new(),
            },
            |&(code, severity, title, explanation, fix)| GuideErrorInfo {
                code,
                severity,
                title: title.to_string(),
                explanation: explanation.to_string(),
                fix: fix.to_string(),
            },
        )
    }

    /// All catalogued entries in catalog order.
    #[must_use]
    pub fn all() -> Vec<GuideErrorInfo> {
        ENTRIES.iter().map(|e| Self::get(e.0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lookup() {
        let e = GuideErrorCatalog::get(GuideErrorCode::RunawayDetected);
        assert_eq!(e.severity, GuideErrorSeverity::Critical);
        assert_eq!(e.title, "Runaway guiding detected");
        let none = GuideErrorCatalog::get(GuideErrorCode::None);
        assert_eq!(none.title, "None");
        assert_eq!(none.severity, GuideErrorSeverity::Warning);
        assert_eq!(GuideErrorCatalog::all().len(), 46);
        assert_eq!(GuideErrorCode::SlowGuideFrame as i32, 405);
        assert_eq!(GuideErrorCode::ALL.len(), 47);
    }
}
