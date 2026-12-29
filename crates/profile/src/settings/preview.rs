// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Preview section.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range};

/// Auto-stretch parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct StretchSettings {
    /// Target median of the stretched image, (0, 1).
    #[schema(minimum = 0.001, maximum = 0.999)]
    pub target_median: f64,
    /// Shadow clipping point in MADs from the median (negative).
    #[schema(minimum = -20.0, maximum = 0.0)]
    pub shadow_clip_mad: f64,
    /// Stretch colour channels together. Off, each channel gets its own stretch, which removes the
    /// green cast of colour sensors.
    pub linked: bool,
}

impl Default for StretchSettings {
    fn default() -> Self {
        Self {
            target_median: 0.2,
            shadow_clip_mad: -2.8,
            linked: false,
        }
    }
}

/// Preview rendering settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PreviewSettings {
    /// Stretch parameters.
    pub stretch: StretchSettings,
    /// Debayer colour sensors for preview.
    pub debayer: bool,
}

impl Default for PreviewSettings {
    fn default() -> Self {
        Self {
            stretch: StretchSettings::default(),
            debayer: true,
        }
    }
}

impl PreviewSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        let sp = format!("{p}/stretch");
        check_range(
            out,
            &sp,
            "targetMedian",
            self.stretch.target_median,
            0.001,
            0.999,
        );
        check_range(
            out,
            &sp,
            "shadowClipMad",
            self.stretch.shadow_clip_mad,
            -20.0,
            0.0,
        );
    }
}
