// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Localize stable guide error names without modifying the daemon diagnostics.
//!
//! `guiding.ftl` holds `guiding-alert-<code name>` (title), `guiding-alert-explanation-<code
//! name>` and `guiding-alert-fix-<code name>`.

use crate::ui_preferences::Language;
use ferrosky_proto::GuiderAlertDto;

/// Message id prefix of the alert titles: `guiding-alert-<code name>` in `guiding.ftl`.
pub(crate) const ALERT_PREFIX: &str = "guiding-alert-";
const EXPLANATION_PREFIX: &str = "guiding-alert-explanation-";
const FIX_PREFIX: &str = "guiding-alert-fix-";

/// The localized title for the alert's code name; the provider title for unknown codes.
pub(crate) fn alert_title(alert: &GuiderAlertDto, language: Language) -> &str {
    alert
        .code_name
        .as_deref()
        .and_then(|code| language.t_dynamic(ALERT_PREFIX, code))
        .unwrap_or(&alert.title)
}

/// The localized explanation and fix; the daemon's texts for unknown codes. A text the daemon
/// does not send stays absent.
pub(crate) fn alert_advice(alert: &GuiderAlertDto, language: Language) -> [Option<&str>; 2] {
    let translated = |prefix| {
        let code = alert.code_name.as_deref()?;
        language.t_dynamic(prefix, code)
    };
    [
        alert
            .explanation
            .as_deref()
            .map(|original| translated(EXPLANATION_PREFIX).unwrap_or(original)),
        alert
            .fix
            .as_deref()
            .map(|original| translated(FIX_PREFIX).unwrap_or(original)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `GuideErrorCode` of the guide engine, without `None`.
    const CODES: &str = "StarLost StarReacquireTimeout StarSaturated StarLowSnr StarMassChanged \
        NoStarFound LockPositionNearEdge PrimaryEstimatedFromSecondaries StarReacquired \
        SecondaryStarsRefreshed CalibrationFailedRaNoMove CalibrationFailedDecNoMove \
        CalibrationFailedBacklash CalibrationFailedStarLost CalibrationFewSteps \
        CalibrationNotOrthogonal CalibrationRateRatio CalibrationDecRateChanged \
        CalibrationInvalidated CalibrationHighDeclination CalibrationGuideRateChanged \
        NotCalibrated CalibrationFlipped DecFlipCorrected CalibrationReturnIncomplete \
        RotatorTurnedGuideCamera CalibrationRotatorUnknown PulseLimitReached RunawayDetected \
        MountNotResponding MountSlewing MountParked MountTrackingOff MountDisconnected \
        PulseOutputFailed PierSideUnknown PulseRejected CameraCaptureFailed CameraReconnecting \
        CameraFailed CameraDisconnected FrameProcessingSlow SlowGuideFrame SettleTimeout \
        DitherFailed Internal";

    #[test]
    fn every_alert_code_has_all_texts_in_both_languages() {
        for language in Language::ALL {
            for code in CODES.split_whitespace() {
                for prefix in [ALERT_PREFIX, EXPLANATION_PREFIX, FIX_PREFIX] {
                    assert!(language.t_dynamic(prefix, code).is_some(), "{prefix}{code}");
                }
            }
        }
    }

    #[test]
    fn unknown_alerts_keep_the_daemon_advice() {
        let mut alert = GuiderAlertDto {
            at: ferrosky_proto::Timestamp::now(),
            severity: ferrosky_proto::GuiderAlertSeverity::Warning,
            code: 100,
            code_name: Some("StarLost".into()),
            title: "Guide star lost".into(),
            explanation: Some("daemon explanation".into()),
            fix: None,
            detail: None,
        };
        let [explanation, fix] = alert_advice(&alert, Language::German);
        assert!(explanation.is_some_and(|t| t.contains("Leitstern")) && fix.is_none());
        alert.code_name = None;
        assert_eq!(
            alert_advice(&alert, Language::German),
            [Some("daemon explanation"), None]
        );
    }
}
