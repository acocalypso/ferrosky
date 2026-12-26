// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEvent.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventAlert.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventAppState.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventCalibrationComplete.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventCalibrationDataFlipped.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventCalibrationFailed.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventGuideStep.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventGuidingDithered.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventGuidingStopped.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventLockPositionLost.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventLockPositionSet.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventLoopingExposures.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventLoopingExposuresStopped.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventPaused.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventResumed.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventSettleDone.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventSettling.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventStarLost.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventStarSelected.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventStartCalibration.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventStartGuiding.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdEvents/PhdEventVersion.cs

//! The PHD2 event-server events (port of `PhdEvents/*`).
//!
//! Every line PHD2 pushes with an `Event` field is parsed into a [`Phd2Event`]. The 21 PINS
//! events are typed; `SettleBegin`, `Calibrating` and `ConfigurationChange` (sent by PHD2 but
//! not modelled by PINS) are typed as well, and every other event name is kept as
//! [`Phd2Event::Unknown`] so newer PHD2 versions never break the client.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Fields every PHD2 event carries (PINS `PhdEvent`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phd2EventHeader {
    /// Event name.
    #[serde(rename = "Event")]
    pub event: String,
    /// Seconds since the Unix epoch, as sent by PHD2.
    #[serde(rename = "Timestamp")]
    pub timestamp: f64,
    /// Host name of the PHD2 machine.
    #[serde(rename = "Host")]
    pub host: String,
    /// PHD2 instance number.
    #[serde(rename = "Inst")]
    pub inst: i32,
}

/// `Version`: sent once right after connecting.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VersionEvent {
    /// PHD2 version, e.g. `2.6.13`.
    #[serde(rename = "PHDVersion")]
    pub phd_version: String,
    /// Sub-version (e.g. `dev4`).
    #[serde(rename = "PHDSubver")]
    pub phd_subver: String,
    /// Event-server message version.
    #[serde(rename = "MsgVersion")]
    pub msg_version: i32,
    /// The server supports overlapping requests.
    #[serde(rename = "OverlapSupport")]
    pub overlap_support: bool,
}

/// `AppState`: the current state, sent after `Version`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppStateEvent {
    /// State name (see [`super::app_state::Phd2AppState`]).
    #[serde(rename = "State")]
    pub state: String,
}

/// `LoopingExposures`: one looping frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopingExposuresEvent {
    /// Frame number.
    #[serde(rename = "Frame")]
    pub frame: u64,
}

/// A star or lock position (`StarSelected`, `LockPositionSet`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PositionEvent {
    /// X, pixels.
    #[serde(rename = "X")]
    pub x: f64,
    /// Y, pixels.
    #[serde(rename = "Y")]
    pub y: f64,
}

/// `StartCalibration`, `CalibrationComplete`, `CalibrationDataFlipped`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MountEvent {
    /// Mount (or AO) name.
    #[serde(rename = "Mount")]
    pub mount: String,
}

/// `Calibrating`: one calibration step (PHD2, not modelled by PINS).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibratingEvent {
    /// Mount name.
    #[serde(rename = "Mount")]
    pub mount: String,
    /// Direction (`West`, `East`, `North`, `South`, `Backlash`).
    pub dir: String,
    /// Distance from the start, pixels.
    pub dist: f64,
    /// X offset, pixels.
    pub dx: f64,
    /// Y offset, pixels.
    pub dy: f64,
    /// Star position `[x, y]`.
    pub pos: Vec<f64>,
    /// Step number.
    pub step: u32,
    /// Calibration state text.
    #[serde(rename = "State")]
    pub state: String,
}

/// `CalibrationFailed`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationFailedEvent {
    /// Reason.
    #[serde(rename = "Reason")]
    pub reason: String,
}

/// `GuideStep`: one guide frame (PINS `PhdEventGuideStep`). Values are kept as PHD2 sends
/// them; PINS negates `RADistanceRaw` in its getter for the graph display only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuideStepEvent {
    /// Frame number.
    #[serde(rename = "Frame")]
    pub frame: u64,
    /// Seconds since guiding started.
    #[serde(rename = "Time")]
    pub time: f64,
    /// Mount name.
    #[serde(rename = "Mount")]
    pub mount: String,
    /// Camera X offset, pixels.
    pub dx: f64,
    /// Camera Y offset, pixels.
    pub dy: f64,
    /// RA distance, pixels.
    #[serde(rename = "RADistanceRaw")]
    pub ra_distance_raw: f64,
    /// Dec distance, pixels.
    #[serde(rename = "DECDistanceRaw")]
    pub dec_distance_raw: f64,
    /// RA guide distance after the algorithm, pixels.
    #[serde(rename = "RADistanceGuide")]
    pub ra_distance_guide: f64,
    /// Dec guide distance after the algorithm, pixels.
    #[serde(rename = "DECDistanceGuide")]
    pub dec_distance_guide: f64,
    /// RA pulse, ms.
    #[serde(rename = "RADuration")]
    pub ra_duration: f64,
    /// RA direction (`East` / `West`), absent without a pulse.
    #[serde(rename = "RADirection")]
    pub ra_direction: Option<String>,
    /// Dec pulse, ms.
    #[serde(rename = "DECDuration")]
    pub dec_duration: f64,
    /// Dec direction (`North` / `South`).
    #[serde(rename = "DECDirection")]
    pub dec_direction: Option<String>,
    /// Star mass.
    #[serde(rename = "StarMass")]
    pub star_mass: f64,
    /// SNR.
    #[serde(rename = "SNR")]
    pub snr: f64,
    /// HFD, pixels.
    #[serde(rename = "HFD")]
    pub hfd: f64,
    /// Average distance, pixels.
    #[serde(rename = "AvgDist")]
    pub avg_dist: f64,
    /// RA pulse limited.
    #[serde(rename = "RALimited")]
    pub ra_limited: bool,
    /// Dec pulse limited.
    #[serde(rename = "DecLimited")]
    pub dec_limited: bool,
    /// Error code (0 = ok).
    #[serde(rename = "ErrorCode")]
    pub error_code: i32,
}

impl GuideStepEvent {
    /// RA pulse with sign (East negative), as PINS `RADuration`.
    #[must_use]
    pub fn signed_ra_duration(&self) -> f64 {
        if self.ra_direction.as_deref() == Some("East") {
            -self.ra_duration
        } else {
            self.ra_duration
        }
    }

    /// Dec pulse with sign (South negative), as PINS `DECDuration`.
    #[must_use]
    pub fn signed_dec_duration(&self) -> f64 {
        if self.dec_direction.as_deref() == Some("South") {
            -self.dec_duration
        } else {
            self.dec_duration
        }
    }
}

/// `StarLost`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StarLostEvent {
    /// Frame number.
    #[serde(rename = "Frame")]
    pub frame: u64,
    /// Seconds since guiding started.
    #[serde(rename = "Time")]
    pub time: f64,
    /// Star mass.
    #[serde(rename = "StarMass")]
    pub star_mass: f64,
    /// SNR.
    #[serde(rename = "SNR")]
    pub snr: f64,
    /// Average distance, pixels.
    #[serde(rename = "AvgDist")]
    pub avg_dist: f64,
    /// Error code.
    #[serde(rename = "ErrorCode")]
    pub error_code: i32,
    /// Status text.
    #[serde(rename = "Status")]
    pub status: String,
}

/// `GuidingDithered`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuidingDitheredEvent {
    /// X offset, pixels.
    pub dx: f64,
    /// Y offset, pixels.
    pub dy: f64,
}

/// `Settling`: settle progress.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettlingEvent {
    /// Distance from the lock position, pixels.
    #[serde(rename = "Distance")]
    pub distance: f64,
    /// Seconds settled so far.
    #[serde(rename = "Time")]
    pub time: f64,
    /// Required settle time, seconds.
    #[serde(rename = "SettleTime")]
    pub settle_time: f64,
    /// The star is locked.
    #[serde(rename = "StarLocked")]
    pub star_locked: bool,
}

/// `SettleDone`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettleDoneEvent {
    /// 0 = success.
    #[serde(rename = "Status")]
    pub status: i32,
    /// Error text when `status != 0`.
    #[serde(rename = "Error")]
    pub error: Option<String>,
    /// Frames during the settle.
    #[serde(rename = "TotalFrames")]
    pub total_frames: u32,
    /// Frames without a star.
    #[serde(rename = "DroppedFrames")]
    pub dropped_frames: u32,
}

/// `Alert`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertEvent {
    /// Message.
    #[serde(rename = "Msg")]
    pub msg: String,
    /// `info`, `question`, `warning` or `error`.
    #[serde(rename = "Type")]
    pub kind: String,
}

/// A parsed PHD2 event.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Phd2Event {
    /// `Version`.
    Version(VersionEvent),
    /// `AppState`.
    AppState(AppStateEvent),
    /// `LoopingExposures`.
    LoopingExposures(LoopingExposuresEvent),
    /// `LoopingExposuresStopped`.
    LoopingExposuresStopped,
    /// `StarSelected`.
    StarSelected(PositionEvent),
    /// `LockPositionSet`.
    LockPositionSet(PositionEvent),
    /// `LockPositionLost`.
    LockPositionLost,
    /// `StartCalibration`.
    StartCalibration(MountEvent),
    /// `Calibrating` (PHD2 extra).
    Calibrating(CalibratingEvent),
    /// `CalibrationComplete`.
    CalibrationComplete(MountEvent),
    /// `CalibrationFailed`.
    CalibrationFailed(CalibrationFailedEvent),
    /// `CalibrationDataFlipped`.
    CalibrationDataFlipped(MountEvent),
    /// `StartGuiding`.
    StartGuiding,
    /// `GuideStep`.
    GuideStep(Box<GuideStepEvent>),
    /// `StarLost`.
    StarLost(StarLostEvent),
    /// `GuidingStopped`.
    GuidingStopped,
    /// `Paused`.
    Paused,
    /// `Resumed`.
    Resumed,
    /// `GuidingDithered`.
    GuidingDithered(GuidingDitheredEvent),
    /// `SettleBegin` (PHD2 extra).
    SettleBegin,
    /// `Settling`.
    Settling(SettlingEvent),
    /// `SettleDone`.
    SettleDone(SettleDoneEvent),
    /// `Alert`.
    Alert(AlertEvent),
    /// `ConfigurationChange` (PHD2 extra; PINS refreshes the pixel scale on it).
    ConfigurationChange,
    /// Any other event, by name.
    Unknown(String),
}

/// A parsed event with its header.
#[derive(Clone, Debug, PartialEq)]
pub struct Phd2EventMessage {
    /// Common fields.
    pub header: Phd2EventHeader,
    /// The event.
    pub event: Phd2Event,
}

fn typed<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, serde_json::Error> {
    T::deserialize(v)
}

impl Phd2Event {
    /// PHD2 event name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Version(_) => "Version",
            Self::AppState(_) => "AppState",
            Self::LoopingExposures(_) => "LoopingExposures",
            Self::LoopingExposuresStopped => "LoopingExposuresStopped",
            Self::StarSelected(_) => "StarSelected",
            Self::LockPositionSet(_) => "LockPositionSet",
            Self::LockPositionLost => "LockPositionLost",
            Self::StartCalibration(_) => "StartCalibration",
            Self::Calibrating(_) => "Calibrating",
            Self::CalibrationComplete(_) => "CalibrationComplete",
            Self::CalibrationFailed(_) => "CalibrationFailed",
            Self::CalibrationDataFlipped(_) => "CalibrationDataFlipped",
            Self::StartGuiding => "StartGuiding",
            Self::GuideStep(_) => "GuideStep",
            Self::StarLost(_) => "StarLost",
            Self::GuidingStopped => "GuidingStopped",
            Self::Paused => "Paused",
            Self::Resumed => "Resumed",
            Self::GuidingDithered(_) => "GuidingDithered",
            Self::SettleBegin => "SettleBegin",
            Self::Settling(_) => "Settling",
            Self::SettleDone(_) => "SettleDone",
            Self::Alert(_) => "Alert",
            Self::ConfigurationChange => "ConfigurationChange",
            Self::Unknown(n) => n,
        }
    }

    /// Parse an event object (a line with an `Event` field). Returns `None` when `v` has no
    /// string `Event` field; malformed fields of a known event give an error.
    #[must_use]
    pub fn parse(v: &Value) -> Option<Result<Phd2EventMessage, serde_json::Error>> {
        let name = v.get("Event")?.as_str()?;
        Some(Self::parse_named(name, v).and_then(|event| {
            Ok(Phd2EventMessage {
                header: typed(v)?,
                event,
            })
        }))
    }

    fn parse_named(name: &str, v: &Value) -> Result<Self, serde_json::Error> {
        Ok(match name {
            "Version" => Self::Version(typed(v)?),
            "AppState" => Self::AppState(typed(v)?),
            "LoopingExposures" => Self::LoopingExposures(typed(v)?),
            "LoopingExposuresStopped" => Self::LoopingExposuresStopped,
            "StarSelected" => Self::StarSelected(typed(v)?),
            "LockPositionSet" => Self::LockPositionSet(typed(v)?),
            "LockPositionLost" => Self::LockPositionLost,
            "StartCalibration" => Self::StartCalibration(typed(v)?),
            "Calibrating" => Self::Calibrating(typed(v)?),
            "CalibrationComplete" => Self::CalibrationComplete(typed(v)?),
            "CalibrationFailed" => Self::CalibrationFailed(typed(v)?),
            "CalibrationDataFlipped" => Self::CalibrationDataFlipped(typed(v)?),
            "StartGuiding" => Self::StartGuiding,
            "GuideStep" => Self::GuideStep(Box::new(typed(v)?)),
            "StarLost" => Self::StarLost(typed(v)?),
            "GuidingStopped" => Self::GuidingStopped,
            "Paused" => Self::Paused,
            "Resumed" => Self::Resumed,
            "GuidingDithered" => Self::GuidingDithered(typed(v)?),
            "SettleBegin" => Self::SettleBegin,
            "Settling" => Self::Settling(typed(v)?),
            "SettleDone" => Self::SettleDone(typed(v)?),
            "Alert" => Self::Alert(typed(v)?),
            "ConfigurationChange" => Self::ConfigurationChange,
            other => Self::Unknown(other.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: &Value) -> Phd2Event {
        Phd2Event::parse(v).unwrap().unwrap().event
    }

    #[test]
    fn parses_all_events() {
        let base = |name: &str| json!({"Event": name, "Timestamp": 1.5e9, "Host": "h", "Inst": 1});
        let names = [
            "Version",
            "AppState",
            "LoopingExposures",
            "LoopingExposuresStopped",
            "StarSelected",
            "LockPositionSet",
            "LockPositionLost",
            "StartCalibration",
            "Calibrating",
            "CalibrationComplete",
            "CalibrationFailed",
            "CalibrationDataFlipped",
            "StartGuiding",
            "GuideStep",
            "StarLost",
            "GuidingStopped",
            "Paused",
            "Resumed",
            "GuidingDithered",
            "SettleBegin",
            "Settling",
            "SettleDone",
            "Alert",
            "ConfigurationChange",
        ];
        for n in names {
            let e = p(&base(n));
            assert_eq!(e.name(), n);
            assert!(!matches!(e, Phd2Event::Unknown(_)), "{n}");
        }
        assert_eq!(
            p(&base("GuideParamChange")),
            Phd2Event::Unknown("GuideParamChange".into())
        );
        assert!(Phd2Event::parse(&json!({"jsonrpc": "2.0", "id": 1})).is_none());
    }

    #[test]
    fn guide_step_fields() {
        let v = json!({"Event":"GuideStep","Timestamp":1.0,"Host":"h","Inst":1,"Frame":12,
            "Time":3.2,"Mount":"On-camera","dx":0.5,"dy":-0.25,"RADistanceRaw":0.4,
            "DECDistanceRaw":-0.3,"RADistanceGuide":0.35,"DECDistanceGuide":0.0,
            "RADuration":120,"RADirection":"East","DECDuration":0,"StarMass":5000.0,
            "SNR":40.1,"HFD":2.1,"AvgDist":0.4,"RALimited":false,"DecLimited":false,
            "ErrorCode":0});
        let msg = Phd2Event::parse(&v).unwrap().unwrap();
        assert_eq!(msg.header.inst, 1);
        let Phd2Event::GuideStep(s) = msg.event else {
            panic!("not a guide step")
        };
        assert_eq!(s.frame, 12);
        assert!((s.signed_ra_duration() + 120.0).abs() < 1e-9);
        assert!(s.dec_direction.is_none());
        assert!((s.snr - 40.1).abs() < 1e-9);
    }

    #[test]
    fn settle_done_with_error() {
        let v = json!({"Event":"SettleDone","Status":1,
            "Error":"timed-out waiting for guider to settle","TotalFrames":20,"DroppedFrames":2});
        let Phd2Event::SettleDone(d) = p(&v) else {
            panic!("not settle done")
        };
        assert_eq!(d.status, 1);
        assert_eq!(d.dropped_frames, 2);
        assert!(d.error.unwrap().contains("timed-out"));
    }
}
