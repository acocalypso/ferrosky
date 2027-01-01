// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.WPF.Base/ViewModel/Equipment/Rotator/RotatorVM.cs

//! Limits of the camera rotator.

use ferrosky_core::units::Angle;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Violation, push};

/// How far the rotator may turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RotatorRange {
    /// Every angle.
    #[default]
    Full,
    /// Half a turn. Other angles are reached upside down, which frames the same field.
    Half,
    /// A quarter turn, for square sensors.
    Quarter,
}

/// Limits of the camera rotator, for cables that must not wind up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RotatorSettings {
    /// How far the rotator may turn.
    pub range: RotatorRange,
    /// Mechanical angle where the range starts, in degrees.
    #[schema(minimum = 0.0, exclusive_maximum = 360.0)]
    pub range_start_deg: f64,
}

impl RotatorSettings {
    /// The mechanical angle inside the range that frames the same field as `mechanical_deg`.
    #[must_use]
    pub fn reachable(&self, mechanical_deg: f64) -> f64 {
        let sector = match self.range {
            RotatorRange::Full => return full_circle(mechanical_deg),
            RotatorRange::Half => 180.0,
            RotatorRange::Quarter => 90.0,
        };
        let from_start = (mechanical_deg - self.range_start_deg).rem_euclid(sector);
        full_circle(self.range_start_deg + from_start)
    }

    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        if !(0.0..360.0).contains(&self.range_start_deg) {
            push(
                out,
                &format!("{p}/rangeStartDeg"),
                "must be in [0, 360) degrees".into(),
            );
        }
    }
}

/// `degrees` in `[0, 360)`, also for a tiny negative angle, which `rem_euclid` rounds up to 360.
fn full_circle(degrees: f64) -> f64 {
    Angle::from_deg(degrees).wrap_0_360().deg()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cases of N.I.N.A.'s RotatorVMTest.
    #[test]
    fn a_tiny_negative_angle_is_zero_and_not_360() {
        for range in [
            RotatorRange::Full,
            RotatorRange::Half,
            RotatorRange::Quarter,
        ] {
            let settings = RotatorSettings {
                range,
                ..RotatorSettings::default()
            };
            let angle = settings.reachable(-1e-15);
            assert!((0.0..360.0).contains(&angle), "{range:?}: {angle}");
        }
    }

    #[test]
    fn a_limited_range_frames_the_same_field() {
        for (range, start, angle, expected) in [
            (RotatorRange::Full, 0.0, 359.0, 359.0),
            (RotatorRange::Full, 90.0, -1.0, 359.0),
            (RotatorRange::Half, 0.0, 179.0, 179.0),
            (RotatorRange::Half, 0.0, 181.0, 1.0),
            (RotatorRange::Half, 270.0, 100.0, 280.0),
            (RotatorRange::Half, 270.0, 10.0, 10.0),
            (RotatorRange::Quarter, 0.0, 100.0, 10.0),
            (RotatorRange::Quarter, 0.0, 190.0, 10.0),
            (RotatorRange::Quarter, 0.0, 280.0, 10.0),
            (RotatorRange::Quarter, 315.0, 60.0, 330.0),
        ] {
            let settings = RotatorSettings {
                range,
                range_start_deg: start,
            };
            let reached = settings.reachable(angle);
            assert!(
                (reached - expected).abs() < 1e-9,
                "{range:?} from {start}: {angle} became {reached}"
            );
        }
    }
}
