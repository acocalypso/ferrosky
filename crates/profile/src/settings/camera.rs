// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera default sections (`camera` and `guideCamera`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range, push};

/// Default camera configuration applied on connect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct CameraDefaults {
    /// Gain; `null` = camera default.
    #[schema(minimum = 0)]
    pub gain: Option<i32>,
    /// Offset; `null` = camera default.
    #[schema(minimum = 0)]
    pub offset: Option<i32>,
    /// Binning factor (1 to 16).
    #[schema(minimum = 1, maximum = 16)]
    pub binning: u8,
    /// Readout mode index; `null` = camera default.
    pub readout_mode: Option<u32>,
    /// Cooling target in degrees Celsius.
    #[schema(minimum = -80.0, maximum = 40.0)]
    pub cooling_target_c: f64,
    /// Cooling ramp duration in seconds.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub cooling_duration_s: f64,
    /// Warming ramp duration in seconds.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub warming_duration_s: f64,
    /// Image download timeout in seconds.
    #[schema(minimum = 1.0, maximum = 3600.0)]
    pub download_timeout_s: f64,
    /// Bayer pattern override (`rggb`, `bggr`, `grbg`, `gbrg`); `null` = sensor-reported.
    pub bayer_override: Option<String>,
}

impl Default for CameraDefaults {
    fn default() -> Self {
        Self {
            gain: None,
            offset: None,
            binning: 1,
            readout_mode: None,
            cooling_target_c: -10.0,
            cooling_duration_s: 300.0,
            warming_duration_s: 300.0,
            download_timeout_s: 60.0,
            bayer_override: None,
        }
    }
}

impl CameraDefaults {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        if self.gain.is_some_and(|g| g < 0) {
            push(out, &format!("{p}/gain"), "must be >= 0".into());
        }
        if self.offset.is_some_and(|g| g < 0) {
            push(out, &format!("{p}/offset"), "must be >= 0".into());
        }
        check_range(out, p, "binning", f64::from(self.binning), 1.0, 16.0);
        check_range(out, p, "coolingTargetC", self.cooling_target_c, -80.0, 40.0);
        check_range(
            out,
            p,
            "coolingDurationS",
            self.cooling_duration_s,
            0.0,
            3600.0,
        );
        check_range(
            out,
            p,
            "warmingDurationS",
            self.warming_duration_s,
            0.0,
            3600.0,
        );
        check_range(
            out,
            p,
            "downloadTimeoutS",
            self.download_timeout_s,
            1.0,
            3600.0,
        );
        if let Some(b) = &self.bayer_override
            && !["rggb", "bggr", "grbg", "gbrg"].contains(&b.as_str())
        {
            push(
                out,
                &format!("{p}/bayerOverride"),
                "must be rggb, bggr, grbg or gbrg".into(),
            );
        }
    }
}
