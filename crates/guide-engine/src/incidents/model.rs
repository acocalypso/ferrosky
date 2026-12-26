// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Incidents/IncidentModel.cs

//! A recorded incident: triggers, timeline, per-frame telemetry and the diagnosis.
//!
//! Serialized like the C# store (`IncidentStore.Json`: `camelCase`, enums as strings, named
//! floating-point literals). C# `Dictionary<string, object?>` parameters are [`ParamMap`]s. The
//! private `net_json` helpers reproduce the C# `System.Text.Json` output: `NaN`, `Infinity` and
//! `-Infinity` as strings, integral doubles without a fraction (`2000`, not `2000.0`),
//! `DateTimeOffset` as `2026-09-26T02:13:00+00:00`, the `GuidePoint` and `MountSnapshot` shapes in
//! `camelCase` (with the computed `isMoving`) and the computed `ongoing` of [`Incident`].

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::core::clock::Time;
use crate::core::directions::GuideDirection;
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::MountSnapshot;
use crate::core::param_value::ParamMap;
use crate::guiding::events::StarInfo;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::state::GuiderState;

/// What started (or joined) an incident. Order matters only for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum IncidentKind {
    /// The guide star was lost.
    #[default]
    StarLost,
    /// The star ran away.
    Runaway,
    /// The mount did not respond to pulses.
    MountNotResponding,
    /// Settling timed out.
    SettleTimeout,
    /// The camera failed.
    CameraFailure,
    /// The mount paused guiding (slew, tracking off).
    MountPaused,
    /// Calibration failed.
    CalibrationFailed,
    /// Pulses hit the max duration.
    PulseLimited,
    /// The pulse output failed.
    PulseOutputFailed,
    /// A wrong Dec flip was corrected.
    DecFlipCorrected,
    /// A guide error spike.
    Spike,
    /// A manual mark.
    Manual,
}

/// How an incident ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum IncidentEndReason {
    /// Still open.
    #[default]
    Recording,
    /// Star found again and the error calm for 10 frames, plus the 30 s tail.
    Recovered,
    /// Guiding or calibration ended (stopped, failed) before it recovered.
    Stopped,
    /// The 5-minute limit was reached.
    Cap,
    /// A manual mark's fixed window.
    Manual,
}

/// Timeline marker types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum IncidentMarkerType {
    /// A trigger.
    #[default]
    Trigger,
    /// Recovered.
    Recovered,
    /// A note.
    Note,
    /// Frames between repeats of an ongoing incident whose images were not kept (telemetry is
    /// complete).
    Gap,
    /// The end.
    End,
}

/// Why the frame images of an incident are missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum IncidentFramesOmitted {
    /// Not omitted.
    #[default]
    None,
    /// Saving them would have left less than the minimum free disk space.
    DiskSpace,
    /// Only kept incidents were left to rotate out and they fill the budget.
    Budget,
}

/// Likely cause found by the incident diagnoser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IncidentCause {
    /// Clouds.
    Clouds,
    /// Dew.
    Dew,
    /// The field jumped.
    FieldJump,
    /// Only the guide star was affected.
    GuideStarOnly,
    /// The drift was too fast.
    DriftTooFast,
    /// The mount did not move.
    MountNotMoving,
    /// The calibration does not match the mount.
    CalibrationMismatch,
    /// The mount moved.
    MountMoved,
    /// The camera.
    Camera,
    /// A periodic spike.
    PeriodicSpike,
    /// Unclear.
    Unclear,
}

/// One trigger of an incident.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentTrigger {
    /// When it happened.
    #[serde(with = "net_json::time")]
    pub time: Time,
    /// Its kind.
    pub kind: IncidentKind,
    /// The alert code, if an alert triggered it.
    pub code: Option<GuideErrorCode>,
    /// Message.
    pub message: String,
    /// Detail.
    pub detail: Option<String>,
    /// Frame number.
    pub frame: Option<i64>,
}

/// A timeline marker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentMarker {
    /// When.
    #[serde(with = "net_json::time")]
    pub time: Time,
    /// Frame number.
    pub frame: Option<i64>,
    /// Marker type (C# `Type`).
    #[serde(rename = "type")]
    pub marker_type: IncidentMarkerType,
    /// Text.
    pub text: Option<String>,
}

/// Where an incident was recorded.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IncidentTags {
    /// Profile id.
    pub profile_id: Option<String>,
    /// Profile name.
    pub profile_name: Option<String>,
    /// Guide camera.
    pub guide_camera: Option<String>,
    /// Mount.
    pub mount: Option<String>,
    /// Recorded with simulated equipment.
    pub simulator: bool,
    /// Guide camera scale, arcsec/px (0 when unknown).
    #[serde(with = "net_json::f64_named")]
    pub pixel_scale: f64,
    /// Imaging camera scale, arcsec/px, `None` when unknown.
    #[serde(with = "net_json::opt_f64")]
    pub imaging_scale: Option<f64>,
}

/// What the diagnosis needs to know about the guider beyond the frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IncidentContext {
    /// Star search region half-size, px.
    pub search_region_px: i32,
    /// RA max pulse duration, ms.
    pub max_ra_duration_ms: i32,
    /// Dec max pulse duration, ms.
    pub max_dec_duration_ms: i32,
    /// Calibrated RA guide rate, px per ms of pulse, `None` when not calibrated.
    #[serde(with = "net_json::opt_f64")]
    pub ra_rate_px_per_ms: Option<f64>,
    /// Calibrated Dec guide rate, px per ms of pulse.
    #[serde(with = "net_json::opt_f64")]
    pub dec_rate_px_per_ms: Option<f64>,
    /// Camera angle of the RA axis (degrees), `None` when not calibrated.
    #[serde(with = "net_json::opt_f64")]
    pub ra_angle_deg: Option<f64>,
    /// Camera angle of the Dec axis (degrees).
    #[serde(with = "net_json::opt_f64")]
    pub dec_angle_deg: Option<f64>,
    /// Worm period of the Predictive RA algorithm's periodic-error prediction (seconds) when it is
    /// the worm's (tooth count set or snapped), `None` otherwise.
    #[serde(with = "net_json::opt_f64")]
    pub worm_period_seconds: Option<f64>,
    /// Times of the earlier spike triggers of the same guiding session (for periodic spikes).
    #[serde(with = "net_json::vec_time")]
    pub earlier_spikes: Vec<Time>,
}

impl Default for IncidentContext {
    fn default() -> Self {
        Self {
            search_region_px: 15,
            max_ra_duration_ms: 0,
            max_dec_duration_ms: 0,
            ra_rate_px_per_ms: None,
            dec_rate_px_per_ms: None,
            ra_angle_deg: None,
            dec_angle_deg: None,
            worm_period_seconds: None,
            earlier_spikes: Vec::new(),
        }
    }
}

/// Telemetry of one frame of an incident. Positions are in sensor pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct IncidentFrameRecord {
    /// Frame number.
    pub frame: i64,
    /// Frame time.
    #[serde(with = "net_json::time")]
    pub time: Time,
    /// Exposure, ms.
    #[serde(with = "net_json::f64_named")]
    pub exposure_ms: f64,
    /// Guider state.
    pub state: GuiderState,
    /// Settling.
    pub settling: bool,
    /// Dithering.
    pub dithering: bool,
    /// A Coach measurement frame (guiding output off or deliberate moves).
    pub coach_measurement: bool,
    /// The star was found.
    pub star_found: bool,
    /// The primary was estimated from the secondaries.
    pub primary_estimated: bool,
    /// Tracker status when the star was not found (`StarLostEvent::status`), else `None`.
    pub lost_status: Option<String>,
    /// Lock position.
    #[serde(with = "net_json::opt_point")]
    pub lock: Option<GuidePoint>,
    /// Star position.
    #[serde(with = "net_json::opt_point")]
    pub star: Option<GuidePoint>,
    /// Offset X, px.
    #[serde(with = "net_json::opt_f64")]
    pub dx: Option<f64>,
    /// Offset Y, px.
    #[serde(with = "net_json::opt_f64")]
    pub dy: Option<f64>,
    /// Raw RA distance, px.
    #[serde(with = "net_json::opt_f64")]
    pub ra_distance_raw: Option<f64>,
    /// Raw Dec distance, px.
    #[serde(with = "net_json::opt_f64")]
    pub dec_distance_raw: Option<f64>,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// RA pulse direction.
    pub ra_direction: Option<GuideDirection>,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// Dec pulse direction.
    pub dec_direction: Option<GuideDirection>,
    /// The RA pulse was limited.
    pub ra_limited: bool,
    /// The Dec pulse was limited.
    pub dec_limited: bool,
    /// Star SNR.
    #[serde(with = "net_json::opt_f64")]
    pub snr: Option<f64>,
    /// Star mass.
    #[serde(with = "net_json::opt_f64")]
    pub star_mass: Option<f64>,
    /// Star HFD.
    #[serde(with = "net_json::opt_f64")]
    pub hfd: Option<f64>,
    /// Uncertainty of the measured position from the noise in the frame, σ per axis in px;
    /// `None` when unknown.
    #[serde(with = "net_json::opt_f64")]
    pub measurement_sigma_px: Option<f64>,
    /// All tracked stars of the frame (primary and secondaries), as the tracker reported them.
    #[serde(with = "net_json::stars")]
    pub stars: Vec<StarInfo>,
    /// Mount state when the frame was taken, `None` when unknown.
    #[serde(with = "net_json::opt_mount")]
    pub mount: Option<MountSnapshot>,
    /// Calibration step direction (West, East, Backlash, North, South, ...), `None` when not
    /// calibrating.
    pub calibration_direction: Option<String>,
    /// Calibration step.
    pub calibration_step: Option<i32>,
    /// A context image was kept.
    pub has_context: bool,
    /// A key image was kept.
    pub has_key: bool,
    /// Star crops kept.
    pub crops: i32,
}

impl Default for IncidentFrameRecord {
    fn default() -> Self {
        Self {
            frame: 0,
            time: Time::UNIX_EPOCH,
            exposure_ms: 0.0,
            state: GuiderState::default(),
            settling: false,
            dithering: false,
            coach_measurement: false,
            star_found: false,
            primary_estimated: false,
            lost_status: None,
            lock: None,
            star: None,
            dx: None,
            dy: None,
            ra_distance_raw: None,
            dec_distance_raw: None,
            ra_duration_ms: 0,
            ra_direction: None,
            dec_duration_ms: 0,
            dec_direction: None,
            ra_limited: false,
            dec_limited: false,
            snr: None,
            star_mass: None,
            hfd: None,
            measurement_sigma_px: None,
            stars: Vec::new(),
            mount: None,
            calibration_direction: None,
            calibration_step: None,
            has_context: false,
            has_key: false,
            crops: 0,
        }
    }
}

/// One piece of evidence of a diagnosis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentEvidence {
    /// Stable code.
    pub code: String,
    /// English text.
    pub message: String,
    /// Parameters of the text.
    #[serde(with = "net_json::params")]
    pub parameters: ParamMap,
    /// Frame number.
    pub frame: Option<i64>,
}

/// The likely cause of an incident with its evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentDiagnosis {
    /// Likely cause.
    pub cause: IncidentCause,
    /// English text.
    pub message: String,
    /// Parameters of the text.
    #[serde(with = "net_json::params")]
    pub parameters: ParamMap,
    /// Evidence.
    pub evidence: Vec<IncidentEvidence>,
}

/// A recorded incident: triggers, timeline, per-frame telemetry and the diagnosis. Images are
/// stored beside it.
///
/// Serialized like the C# record: the computed `ongoing` follows `occurrences` (ignored when
/// read).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Incident {
    /// Id `yyyyMMdd-HHmmss-Kind` (C# `required`).
    pub id: String,
    /// Start.
    #[serde(with = "net_json::time")]
    pub start: Time,
    /// End.
    #[serde(with = "net_json::time")]
    pub end: Time,
    /// Kind of the first trigger.
    pub kind: IncidentKind,
    /// Triggers.
    #[serde(deserialize_with = "net_json::null_default")]
    pub triggers: Vec<IncidentTrigger>,
    /// Timeline markers.
    #[serde(deserialize_with = "net_json::null_default")]
    pub markers: Vec<IncidentMarker>,
    /// How often the first kind happened; above 1 the incident is ongoing.
    pub occurrences: i32,
    /// How it ended.
    pub end_reason: IncidentEndReason,
    /// Kept (excluded from the budget rotation).
    pub kept: bool,
    /// Note.
    pub note: Option<String>,
    /// Where it was recorded.
    #[serde(deserialize_with = "net_json::null_default")]
    pub tags: IncidentTags,
    /// Guider context.
    #[serde(deserialize_with = "net_json::null_default")]
    pub context: IncidentContext,
    /// Diagnosis.
    pub diagnosis: Option<IncidentDiagnosis>,
    /// Sensor width, px.
    pub sensor_width: i32,
    /// Sensor height, px.
    pub sensor_height: i32,
    /// Binning of the context images.
    pub context_binning: i32,
    /// Why images are missing.
    pub frames_omitted: IncidentFramesOmitted,
    /// Bytes on disk (telemetry and images).
    pub size_bytes: i64,
    /// Guider settings at the start of the incident, as JSON.
    pub settings_json: Option<String>,
    /// Per-frame telemetry (empty in summaries).
    pub frames: Vec<IncidentFrameRecord>,
    /// Number of frames (also set in summaries, whose `frames` are empty).
    pub frame_count: i32,
}

impl Default for Incident {
    fn default() -> Self {
        Self {
            id: String::new(),
            start: Time::UNIX_EPOCH,
            end: Time::UNIX_EPOCH,
            kind: IncidentKind::default(),
            triggers: Vec::new(),
            markers: Vec::new(),
            occurrences: 1,
            end_reason: IncidentEndReason::Recording,
            kept: false,
            note: None,
            tags: IncidentTags::default(),
            context: IncidentContext::default(),
            diagnosis: None,
            sensor_width: 0,
            sensor_height: 0,
            context_binning: 1,
            frames_omitted: IncidentFramesOmitted::None,
            size_bytes: 0,
            settings_json: None,
            frames: Vec::new(),
            frame_count: 0,
        }
    }
}

impl Incident {
    /// Above one occurrence the incident is ongoing.
    #[must_use]
    pub fn ongoing(&self) -> bool {
        self.occurrences > 1
    }
}

impl Serialize for Incident {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut st = s.serialize_struct("Incident", 22)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("start", &net_json::NetTime(&self.start))?;
        st.serialize_field("end", &net_json::NetTime(&self.end))?;
        st.serialize_field("kind", &self.kind)?;
        st.serialize_field("triggers", &self.triggers)?;
        st.serialize_field("markers", &self.markers)?;
        st.serialize_field("occurrences", &self.occurrences)?;
        st.serialize_field("ongoing", &self.ongoing())?;
        st.serialize_field("endReason", &self.end_reason)?;
        st.serialize_field("kept", &self.kept)?;
        st.serialize_field("note", &self.note)?;
        st.serialize_field("tags", &self.tags)?;
        st.serialize_field("context", &self.context)?;
        st.serialize_field("diagnosis", &self.diagnosis)?;
        st.serialize_field("sensorWidth", &self.sensor_width)?;
        st.serialize_field("sensorHeight", &self.sensor_height)?;
        st.serialize_field("contextBinning", &self.context_binning)?;
        st.serialize_field("framesOmitted", &self.frames_omitted)?;
        st.serialize_field("sizeBytes", &self.size_bytes)?;
        st.serialize_field("settingsJson", &self.settings_json)?;
        st.serialize_field("frames", &self.frames)?;
        st.serialize_field("frameCount", &self.frame_count)?;
        st.end()
    }
}

/// Serde helpers that write and read JSON like the C# `IncidentStore.Json` options
/// (`System.Text.Json`, `camelCase`, `JsonStringEnumConverter`,
/// `AllowNamedFloatingPointLiterals`).
pub(crate) mod net_json {
    use std::fmt;

    use serde::de::{self, Visitor};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::core::clock::Time;
    use crate::core::directions::PierSide;
    use crate::core::hardware::MountSnapshot;
    use crate::core::param_value::ParamValue;
    use crate::imaging::fits_writer;

    /// Null lists and context objects from older or incomplete incident telemetry use defaults.
    pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de> + Default,
    {
        Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
    }

    /// Writes a double as `System.Text.Json` does: `NaN`, `Infinity` and `-Infinity` as strings,
    /// integral values without a fraction, others as the shortest round-trip number.
    pub(crate) fn write_f64<S: Serializer>(v: f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_nan() {
            return s.serialize_str("NaN");
        }
        if v.is_infinite() {
            return s.serialize_str(if v > 0.0 { "Infinity" } else { "-Infinity" });
        }
        let text = fits_writer::number(v);
        let negative_zero = v == 0.0 && v.is_sign_negative();
        if !negative_zero
            && !text.contains(['.', 'E'])
            && let Ok(i) = text.parse::<i64>()
        {
            return s.serialize_i64(i);
        }
        s.serialize_f64(v)
    }

    struct F64Visitor;

    impl Visitor<'_> for F64Visitor {
        type Value = f64;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a number, \"NaN\", \"Infinity\" or \"-Infinity\"")
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<f64, E> {
            Ok(v)
        }

        #[allow(clippy::cast_precision_loss, reason = "JSON numbers read as doubles")]
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<f64, E> {
            Ok(v as f64)
        }

        #[allow(clippy::cast_precision_loss, reason = "JSON numbers read as doubles")]
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<f64, E> {
            Ok(v as f64)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<f64, E> {
            match v {
                "NaN" => Ok(f64::NAN),
                "Infinity" => Ok(f64::INFINITY),
                "-Infinity" => Ok(f64::NEG_INFINITY),
                _ => Err(E::invalid_value(de::Unexpected::Str(v), &self)),
            }
        }
    }

    /// Reads a double, also from the named literals.
    pub(crate) fn read_f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        d.deserialize_any(F64Visitor)
    }

    /// A double field.
    pub(crate) mod f64_named {
        use serde::{Deserializer, Serializer};

        #[allow(clippy::trivially_copy_pass_by_ref, reason = "serde `with` signature")]
        pub(crate) fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
            super::write_f64(*v, s)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
            super::read_f64(d)
        }
    }

    /// A nullable double field.
    pub(crate) mod opt_f64 {
        use serde::{Deserialize, Deserializer, Serializer};

        #[allow(clippy::ref_option, reason = "serde `with` signature")]
        pub(crate) fn serialize<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
            match v {
                Some(x) => super::write_f64(*x, s),
                None => s.serialize_none(),
            }
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<f64>, D::Error> {
            Ok(Option::<super::NetF64>::deserialize(d)?.map(|v| v.0))
        }
    }

    /// A double that reads and writes the named literals.
    pub(crate) struct NetF64(pub(crate) f64);

    impl<'de> Deserialize<'de> for NetF64 {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            read_f64(d).map(NetF64)
        }
    }

    impl Serialize for NetF64 {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            write_f64(self.0, s)
        }
    }

    /// A `DateTimeOffset` as `System.Text.Json` writes it (UTC): `2026-09-26T02:13:00+00:00`,
    /// fractional seconds only when not zero.
    pub(crate) struct NetTime<'a>(pub(crate) &'a Time);

    impl Serialize for NetTime<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let text = jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%S%.f", *self.0)
                .map_err(serde::ser::Error::custom)?;
            s.serialize_str(&format!("{text}+00:00"))
        }
    }

    /// A `DateTimeOffset` field (reads any RFC 3339 offset).
    pub(crate) mod time {
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        use crate::core::clock::Time;

        pub(crate) fn serialize<S: Serializer>(v: &Time, s: S) -> Result<S::Ok, S::Error> {
            super::NetTime(v).serialize(s)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Time, D::Error> {
            Time::deserialize(d)
        }
    }

    /// A list of `DateTimeOffset`s.
    pub(crate) mod vec_time {
        use serde::ser::SerializeSeq;
        use serde::{Deserialize, Deserializer, Serializer};

        use crate::core::clock::Time;

        pub(crate) fn serialize<S: Serializer>(v: &[Time], s: S) -> Result<S::Ok, S::Error> {
            let mut seq = s.serialize_seq(Some(v.len()))?;
            for t in v {
                seq.serialize_element(&super::NetTime(t))?;
            }
            seq.end()
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Time>, D::Error> {
            Ok(Option::<Vec<Time>>::deserialize(d)?.unwrap_or_default())
        }
    }

    /// C# `GuidePoint(X, Y, IsValid = true)`.
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PointJson {
        #[serde(with = "f64_named", default)]
        x: f64,
        #[serde(with = "f64_named", default)]
        y: f64,
        #[serde(default = "valid_by_default")]
        is_valid: bool,
    }

    fn valid_by_default() -> bool {
        true
    }

    /// A nullable `GuidePoint` (`{"x":…,"y":…,"isValid":…}`).
    pub(crate) mod opt_point {
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        use super::PointJson;
        use crate::core::guide_point::GuidePoint;

        #[allow(clippy::ref_option, reason = "serde `with` signature")]
        pub(crate) fn serialize<S: Serializer>(
            v: &Option<GuidePoint>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            v.map(|p| PointJson {
                x: p.x,
                y: p.y,
                is_valid: p.is_valid,
            })
            .serialize(s)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<GuidePoint>, D::Error> {
            Ok(Option::<PointJson>::deserialize(d)?.map(|p| GuidePoint {
                x: p.x,
                y: p.y,
                is_valid: p.is_valid,
            }))
        }
    }

    /// C# `MountSnapshot` with its computed `IsMoving`.
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[allow(clippy::struct_excessive_bools, reason = "1:1 shape of the C# record")]
    struct MountJson {
        is_connected: bool,
        #[serde(with = "opt_f64")]
        declination_deg: Option<f64>,
        #[serde(with = "opt_f64")]
        right_ascension_hours: Option<f64>,
        #[serde(with = "opt_f64")]
        sidereal_time_hours: Option<f64>,
        pier_side: PierSide,
        is_slewing: bool,
        is_parked: bool,
        is_homing: bool,
        is_tracking: bool,
        #[serde(with = "opt_f64")]
        guide_rate_ra: Option<f64>,
        #[serde(with = "opt_f64")]
        guide_rate_dec: Option<f64>,
        #[serde(with = "opt_f64")]
        rotator_angle_deg: Option<f64>,
        rotator_moving: bool,
        rotator_turning: bool,
        #[serde(skip_deserializing)]
        is_moving: bool,
    }

    impl Default for MountJson {
        fn default() -> Self {
            MountSnapshot::default().into()
        }
    }

    impl From<MountSnapshot> for MountJson {
        fn from(m: MountSnapshot) -> Self {
            Self {
                is_connected: m.is_connected,
                declination_deg: m.declination_deg,
                right_ascension_hours: m.right_ascension_hours,
                sidereal_time_hours: m.sidereal_time_hours,
                pier_side: m.pier_side,
                is_slewing: m.is_slewing,
                is_parked: m.is_parked,
                is_homing: m.is_homing,
                is_tracking: m.is_tracking,
                guide_rate_ra: m.guide_rate_ra,
                guide_rate_dec: m.guide_rate_dec,
                rotator_angle_deg: m.rotator_angle_deg,
                rotator_moving: m.rotator_moving,
                rotator_turning: m.rotator_turning,
                is_moving: m.is_slewing || m.is_homing,
            }
        }
    }

    impl From<MountJson> for MountSnapshot {
        fn from(m: MountJson) -> Self {
            Self {
                is_connected: m.is_connected,
                declination_deg: m.declination_deg,
                right_ascension_hours: m.right_ascension_hours,
                sidereal_time_hours: m.sidereal_time_hours,
                pier_side: m.pier_side,
                is_slewing: m.is_slewing,
                is_parked: m.is_parked,
                is_homing: m.is_homing,
                is_tracking: m.is_tracking,
                guide_rate_ra: m.guide_rate_ra,
                guide_rate_dec: m.guide_rate_dec,
                rotator_angle_deg: m.rotator_angle_deg,
                rotator_moving: m.rotator_moving,
                rotator_turning: m.rotator_turning,
            }
        }
    }

    /// A nullable `MountSnapshot` in the C# shape.
    pub(crate) mod opt_mount {
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        use super::MountJson;
        use crate::core::hardware::MountSnapshot;

        #[allow(clippy::ref_option, reason = "serde `with` signature")]
        pub(crate) fn serialize<S: Serializer>(
            v: &Option<MountSnapshot>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            v.map(MountJson::from).serialize(s)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<MountSnapshot>, D::Error> {
            Ok(Option::<MountJson>::deserialize(d)?.map(MountSnapshot::from))
        }
    }

    /// C# `StarInfo(X, Y, Snr, Mass, Hfd, IsPrimary, Used, Weight, RejectReason)`.
    #[derive(Serialize, Deserialize, Default)]
    #[serde(rename_all = "camelCase", default)]
    struct StarJson {
        #[serde(with = "f64_named")]
        x: f64,
        #[serde(with = "f64_named")]
        y: f64,
        #[serde(with = "f64_named")]
        snr: f64,
        #[serde(with = "f64_named")]
        mass: f64,
        #[serde(with = "f64_named")]
        hfd: f64,
        is_primary: bool,
        used: bool,
        #[serde(with = "f64_named")]
        weight: f64,
        reject_reason: Option<String>,
    }

    /// The star list of a frame (a JSON `null` reads as empty).
    pub(crate) mod stars {
        use serde::ser::SerializeSeq;
        use serde::{Deserialize, Deserializer, Serializer};

        use super::StarJson;
        use crate::guiding::events::StarInfo;

        pub(crate) fn serialize<S: Serializer>(v: &[StarInfo], s: S) -> Result<S::Ok, S::Error> {
            let mut seq = s.serialize_seq(Some(v.len()))?;
            for st in v {
                seq.serialize_element(&StarJson {
                    x: st.x,
                    y: st.y,
                    snr: st.snr,
                    mass: st.mass,
                    hfd: st.hfd,
                    is_primary: st.is_primary,
                    used: st.used,
                    weight: st.weight,
                    reject_reason: st.reject_reason.clone(),
                })?;
            }
            seq.end()
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Vec<StarInfo>, D::Error> {
            let list = Option::<Vec<StarJson>>::deserialize(d)?.unwrap_or_default();
            Ok(list
                .into_iter()
                .map(|s| StarInfo {
                    x: s.x,
                    y: s.y,
                    snr: s.snr,
                    mass: s.mass,
                    hfd: s.hfd,
                    is_primary: s.is_primary,
                    used: s.used,
                    weight: s.weight,
                    reject_reason: s.reject_reason,
                })
                .collect())
        }
    }

    /// One parameter value as C# writes the boxed value.
    struct NetParam<'a>(&'a ParamValue);

    impl Serialize for NetParam<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            match self.0 {
                ParamValue::Double(d) => write_f64(*d, s),
                other => other.serialize(s),
            }
        }
    }

    /// Diagnosis parameters (C# `Dictionary<string, object?>`): numbers read back as doubles,
    /// like C# `IncidentStore.Normalize`.
    pub(crate) mod params {
        use serde::ser::SerializeMap;
        use serde::{Deserialize, Deserializer, Serializer};

        use super::NetParam;
        use crate::core::param_value::ParamMap;

        pub(crate) fn serialize<S: Serializer>(v: &ParamMap, s: S) -> Result<S::Ok, S::Error> {
            let mut map = s.serialize_map(Some(v.len()))?;
            for (k, value) in v {
                map.serialize_entry(k, &NetParam(value))?;
            }
            map.end()
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ParamMap, D::Error> {
            Ok(Option::<ParamMap>::deserialize(d)?.unwrap_or_default())
        }
    }
}
