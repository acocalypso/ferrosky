// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationData.cs

//! Result of a calibration (port of PHD2 `Calibration` struct).
//!
//! `OrthogonalityErrorDeg` (C# computed property) needs `MountTransform`; it is
//! `CalibrationData::orthogonality_error_deg` in `mount_transform.rs`.
//!
//! JSON follows the C# store options: camelCase names, enums as strings, NaN and infinity as the
//! literals `"NaN"`, `"Infinity"` and `"-Infinity"`.

use serde::{Deserialize, Serialize};

use super::sanity_checker::CalibrationIssueType;
use crate::core::clock::Time;
use crate::core::directions::PierSide;
use crate::core::guide_point::GuidePoint;

/// Guide parity of an axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GuideParity {
    /// Unknown.
    #[default]
    Unknown,
    /// Even.
    Even,
    /// Odd.
    Odd,
    /// Unchanged.
    Unchanged,
}

/// Serde for `f64` fields that may be NaN or infinite (C# `AllowNamedFloatingPointLiterals`).
pub(crate) mod float_literals {
    use std::fmt;

    use serde::de::{self, Visitor};
    use serde::{Deserializer, Serializer};

    /// Writes a finite value as a number, anything else as a named literal.
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "signature fixed by serde `with`"
    )]
    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_finite() {
            s.serialize_f64(*v)
        } else if v.is_nan() {
            s.serialize_str("NaN")
        } else if *v > 0.0 {
            s.serialize_str("Infinity")
        } else {
            s.serialize_str("-Infinity")
        }
    }

    struct FloatVisitor;

    impl Visitor<'_> for FloatVisitor {
        type Value = f64;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a number or one of \"NaN\", \"Infinity\", \"-Infinity\"")
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<f64, E> {
            Ok(v)
        }

        #[allow(
            clippy::cast_precision_loss,
            reason = "JSON integers read as the nearest double"
        )]
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<f64, E> {
            Ok(v as f64)
        }

        #[allow(
            clippy::cast_precision_loss,
            reason = "JSON integers read as the nearest double"
        )]
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<f64, E> {
            Ok(v as f64)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<f64, E> {
            match v {
                "NaN" => Ok(f64::NAN),
                "Infinity" => Ok(f64::INFINITY),
                "-Infinity" => Ok(f64::NEG_INFINITY),
                _ => Err(E::custom(format!("invalid floating point literal {v:?}"))),
            }
        }
    }

    /// Reads a number or a named literal.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        d.deserialize_any(FloatVisitor)
    }
}

/// Result of a calibration (port of PHD2 `Calibration` struct).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CalibrationData {
    /// Camera angle of the RA axis, radians (PHD2 `xAngle`). Following PHD2 this is the direction
    /// the star moves on the sensor for an East pulse, i.e. opposite to the measured West
    /// calibration motion.
    #[serde(with = "float_literals")]
    pub x_angle: f64,
    /// Camera angle of the Dec axis, radians (PHD2 `yAngle`): direction the star moves for a North
    /// pulse.
    #[serde(with = "float_literals")]
    pub y_angle: f64,
    /// RA rate, pixels per millisecond of pulse at `binning`.
    #[serde(with = "float_literals")]
    pub x_rate: f64,
    /// Dec rate, pixels per millisecond; NaN/0 when Dec was not calibrated.
    #[serde(with = "float_literals")]
    pub y_rate: f64,
    /// Declination at calibration, radians; `None` when unknown.
    pub declination: Option<f64>,
    /// Pier side at calibration.
    pub pier_side: PierSide,
    /// Rotator angle at calibration, degrees.
    pub rotator_angle_deg: Option<f64>,
    /// Binning (C# default 1).
    pub binning: i32,
    /// RA guide parity.
    pub ra_guide_parity: GuideParity,
    /// Dec guide parity.
    pub dec_guide_parity: GuideParity,
    /// RA guide rate (× sidereal).
    pub guide_rate_ra: Option<f64>,
    /// Dec guide rate (× sidereal).
    pub guide_rate_dec: Option<f64>,
    /// Image scale, ″/px.
    #[serde(with = "float_literals")]
    pub pixel_scale: f64,
    /// Pixel size, µm.
    #[serde(with = "float_literals")]
    pub pixel_size_um: f64,
    /// Focal length, mm.
    #[serde(with = "float_literals")]
    pub focal_length_mm: f64,
    /// When the calibration was made. C# `default(DateTimeOffset)` maps to [`Time::UNIX_EPOCH`].
    pub timestamp: Time,
    /// Number of West steps used to measure the RA rate (PHD2 `CalibrationDetails.raStepCount`).
    pub ra_step_count: i32,
    /// Number of North steps used to measure the Dec rate; 0 when Dec was not calibrated.
    pub dec_step_count: i32,
    /// Star displacement (start - current, px) logged at each RA calibration step (West then
    /// East).
    pub ra_steps: Vec<GuidePoint>,
    /// Star displacement (start - current, px) logged at each Dec calibration step (North then
    /// South).
    pub dec_steps: Vec<GuidePoint>,
    /// Star position after every calibration step (camera px), in order: "Start", then "West",
    /// "East", "Backlash", "North", "South", `NudgeSouth` legs. For plotting the calibration like
    /// `KStars`; empty for older calibrations.
    pub points: Vec<CalibrationPoint>,
    /// Dec take-up after the reversal that ends the North leg (gear engaged North): South pulse
    /// time since the reversal and the Dec motion it produced, per frame of the South return and
    /// nudges. Empty when Dec was not calibrated or for older calibrations. The backlash play model
    /// measures the shape of the play from it.
    pub dec_take_up: Vec<DecTakeUpPoint>,
    /// Calibration pulse duration used, ms.
    pub calibration_step_ms: i32,
    /// Calibration distance used, px.
    pub calibration_distance_px: i32,
    /// Sanity issue flagged for this calibration (PHD2 `CalibrationDetails.lastIssue`).
    pub last_issue: CalibrationIssueType,
}

impl Default for CalibrationData {
    fn default() -> Self {
        Self {
            x_angle: 0.0,
            y_angle: 0.0,
            x_rate: 0.0,
            y_rate: 0.0,
            declination: None,
            pier_side: PierSide::Unknown,
            rotator_angle_deg: None,
            binning: 1,
            ra_guide_parity: GuideParity::Unknown,
            dec_guide_parity: GuideParity::Unknown,
            guide_rate_ra: None,
            guide_rate_dec: None,
            pixel_scale: 0.0,
            pixel_size_um: 0.0,
            focal_length_mm: 0.0,
            timestamp: Time::UNIX_EPOCH,
            ra_step_count: 0,
            dec_step_count: 0,
            ra_steps: Vec::new(),
            dec_steps: Vec::new(),
            points: Vec::new(),
            dec_take_up: Vec::new(),
            calibration_step_ms: 0,
            calibration_distance_px: 0,
            last_issue: CalibrationIssueType::None,
        }
    }
}

impl CalibrationData {
    /// RA rate positive and RA angle defined.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.x_rate > 0.0 && !self.x_angle.is_nan()
    }

    /// True when a Dec rate was measured (PHD2: `yRate != CALIBRATION_RATE_UNCALIBRATED`).
    #[must_use]
    pub fn has_dec_calibration(&self) -> bool {
        self.y_rate > 0.0 && !self.y_rate.is_nan() && !self.y_rate.is_infinite()
    }
}

/// Star position recorded after a calibration step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationPoint {
    /// Start, West, East, Backlash, North, South or `NudgeSouth`.
    pub direction: String,
    /// Step number within the leg.
    pub step: i32,
    /// Star x (camera px).
    pub x: f64,
    /// Star y (camera px).
    pub y: f64,
}

/// One point of the Dec take-up after a reversal: cumulative motor time since the reversal and the
/// star's motion.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecTakeUpPoint {
    /// Pulse time sent in the new direction since the reversal (ms).
    pub pulse_ms: f64,
    /// Star motion in that direction since the reversal (mount px).
    pub moved_px: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validity() {
        let mut c = CalibrationData::default();
        assert!(!c.is_valid());
        c.x_rate = 0.01;
        assert!(c.is_valid());
        assert!(!c.has_dec_calibration());
        c.y_rate = f64::INFINITY;
        assert!(!c.has_dec_calibration());
        c.y_rate = 0.02;
        assert!(c.has_dec_calibration());
    }
}
