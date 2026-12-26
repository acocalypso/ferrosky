// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Logging/GuideLogRecords.cs

//! Port of `Logging/GuideLogRecords.cs`: the data the guide log prints.

use crate::calibration::calibration_data::CalibrationData;
use crate::core::directions::{DecGuideMode, GuideDirection, PierSide};
use crate::core::guide_point::GuidePoint;

use super::guiding_log::GuideLogAlgorithm;

/// Image noise reduction method as reported in the guide log header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuideLogNoiseReduction {
    /// None.
    #[default]
    None,
    /// 2x2 mean.
    Mean2x2,
    /// 3x3 median.
    Median3x3,
}

/// Global guider settings (PHD2 `MyFrame::GetSettingsSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogGlobalSettings {
    /// Dither in RA only.
    pub dither_ra_only: bool,
    /// Dither scale (default 1).
    pub dither_scale: f64,
    /// Noise reduction.
    pub noise_reduction: GuideLogNoiseReduction,
    /// Guide-frame time lapse, ms.
    pub time_lapse_ms: i32,
    /// PHD2 server enabled.
    pub server_enabled: bool,
    /// Image scale in arcsec/px; `None` = unspecified.
    pub pixel_scale: Option<f64>,
    /// Binning (default 1).
    pub binning: i32,
    /// Focal length in mm; `None` = unspecified.
    pub focal_length_mm: Option<i32>,
}

impl Default for GuideLogGlobalSettings {
    fn default() -> Self {
        Self {
            dither_ra_only: false,
            dither_scale: 1.0,
            noise_reduction: GuideLogNoiseReduction::None,
            time_lapse_ms: 0,
            server_enabled: false,
            pixel_scale: None,
            binning: 1,
            focal_length_mm: None,
        }
    }
}

/// Star tracking settings (PHD2 `GuiderMultiStar::GetSettingsSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogGuiderSettings {
    /// Search region, px (default 15).
    pub search_region_px: i32,
    /// Mass change threshold (0.5 = 50 %); `None` = mass change detection disabled (default 0.5).
    pub mass_change_threshold: Option<f64>,
    /// Multi-star mode (default true).
    pub multi_star: bool,
    /// Number of stars in the multi-star list (default 1).
    pub star_list_size: i32,
}

impl Default for GuideLogGuiderSettings {
    fn default() -> Self {
        Self {
            search_region_px: 15,
            mass_change_threshold: Some(0.5),
            multi_star: true,
            star_list_size: 1,
        }
    }
}

/// Guide camera settings (PHD2 `GuideCamera::GetSettingsSummary`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuideLogCameraSettings {
    /// Camera name.
    pub name: String,
    /// Camera gain; `None` when the camera has no gain control.
    pub gain: Option<i32>,
    /// Full frame width, px.
    pub full_width: i32,
    /// Full frame height, px.
    pub full_height: i32,
    /// Exposure of the dark frame in use (ms); `None` = no dark.
    pub dark_exposure_ms: Option<i32>,
    /// A defect map is in use.
    pub defect_map_in_use: bool,
    /// Pixel size in µm; `None` = unspecified.
    pub pixel_size_um: Option<f64>,
}

/// Dec backlash compensation settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuideLogBacklash {
    /// Compensation enabled.
    pub enabled: bool,
    /// Pulse, ms.
    pub pulse_ms: i32,
    /// The play model is in use.
    pub play_model: bool,
}

/// Mount settings (PHD2 `Mount`/`Scope::GetSettingsSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogMountSettings {
    /// Mount name.
    pub name: String,
    /// Connected (default true).
    pub is_connected: bool,
    /// Guiding enabled (default true).
    pub guiding_enabled: bool,
    /// Calibration in use; `None` or invalid = not calibrated.
    pub calibration: Option<CalibrationData>,
    /// Orthogonality error of the calibration in degrees; `None` = unknown.
    pub ortho_error_deg: Option<f64>,
    /// RA algorithm.
    pub x_algorithm: GuideLogAlgorithm,
    /// Dec algorithm.
    pub y_algorithm: GuideLogAlgorithm,
    /// Backlash compensation; `None` when the mount has none.
    pub backlash: Option<GuideLogBacklash>,
    /// Whether the pulse model sizes the pulses; `None` leaves the line out.
    pub pulse_model: Option<bool>,
    /// Largest RA pulse, ms (default 2500).
    pub max_ra_duration_ms: i32,
    /// Largest Dec pulse, ms (default 2500).
    pub max_dec_duration_ms: i32,
    /// Dec guide mode (default Auto).
    pub dec_guide_mode: DecGuideMode,
    /// RA guide speed in arcsec per second (e.g. 7.5 for 0.5x sidereal); `None` = unknown.
    pub ra_guide_speed_arcsec_per_sec: Option<f64>,
    /// Dec guide speed in arcsec per second; `None` = unknown.
    pub dec_guide_speed_arcsec_per_sec: Option<f64>,
    /// Issue flagged by the last calibration sanity check: None, Steps, Orthogonality, Rates,
    /// Difference (default "None").
    pub last_calibration_issue: String,
    /// Timestamp text of the last calibration.
    pub calibration_timestamp: String,
}

impl Default for GuideLogMountSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            is_connected: true,
            guiding_enabled: true,
            calibration: None,
            ortho_error_deg: None,
            x_algorithm: GuideLogAlgorithm::none(),
            y_algorithm: GuideLogAlgorithm::none(),
            backlash: None,
            pulse_model: None,
            max_ra_duration_ms: 2500,
            max_dec_duration_ms: 2500,
            dec_guide_mode: DecGuideMode::Auto,
            ra_guide_speed_arcsec_per_sec: None,
            dec_guide_speed_arcsec_per_sec: None,
            last_calibration_issue: "None".to_string(),
            calibration_timestamp: String::new(),
        }
    }
}

/// Calibration parameters (PHD2 `Scope::CalibrationSettingsSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideLogCalibrationSettings {
    /// Step, ms.
    pub step_ms: i32,
    /// Distance, px.
    pub distance_px: i32,
    /// Assume orthogonal axes.
    pub assume_orthogonal: bool,
}

/// Telescope pointing (PHD2 `PointingInfo`). `None` values print as Unknown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GuideLogPointing {
    /// RA, hours.
    pub ra_hours: Option<f64>,
    /// Dec, degrees.
    pub dec_deg: Option<f64>,
    /// Hour angle, hours.
    pub hour_angle_hours: Option<f64>,
    /// Pier side.
    pub pier_side: PierSide,
    /// Rotator position in degrees; `None` = no rotator ("N/A").
    pub rotator_deg: Option<f64>,
    /// Altitude, degrees.
    pub altitude_deg: Option<f64>,
    /// Azimuth, degrees.
    pub azimuth_deg: Option<f64>,
}

/// Everything written in the header of a guiding or calibration section.
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogHeader {
    /// Equipment profile name.
    pub equipment_profile: String,
    /// Global settings.
    pub global: GuideLogGlobalSettings,
    /// Star tracking settings.
    pub guider: GuideLogGuiderSettings,
    /// Camera settings; `None` leaves the camera lines out.
    pub camera: Option<GuideLogCameraSettings>,
    /// Exposure, ms.
    pub exposure_ms: i32,
    /// Mount settings; `None` leaves the mount lines out (calibration: an empty mount).
    pub mount: Option<GuideLogMountSettings>,
    /// Calibration step settings; used by the calibration section header.
    pub calibration_settings: Option<GuideLogCalibrationSettings>,
    /// Pointing.
    pub pointing: GuideLogPointing,
    /// Lock position (default invalid).
    pub lock_position: GuidePoint,
    /// Star position (default invalid).
    pub star_position: GuidePoint,
    /// HFD, px.
    pub hfd: f64,
}

impl Default for GuideLogHeader {
    fn default() -> Self {
        Self {
            equipment_profile: String::new(),
            global: GuideLogGlobalSettings::default(),
            guider: GuideLogGuiderSettings::default(),
            camera: None,
            exposure_ms: 0,
            mount: None,
            calibration_settings: None,
            pointing: GuideLogPointing::default(),
            lock_position: GuidePoint::INVALID,
            star_position: GuidePoint::INVALID,
            hfd: 0.0,
        }
    }
}

/// One guide step row (PHD2 `GuideStepInfo`). Distances in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GuideLogStep {
    /// Frame number.
    pub frame_number: i64,
    /// Seconds since guiding started.
    pub time_sec: f64,
    /// Camera-frame offset of the star from the lock position (dx).
    pub camera_dx: f64,
    /// Camera-frame offset (dy).
    pub camera_dy: f64,
    /// Offset transformed to mount coordinates (`RARawDistance`).
    pub ra_raw_distance: f64,
    /// `DECRawDistance`.
    pub dec_raw_distance: f64,
    /// Algorithm output (`RAGuideDistance`).
    pub ra_guide_distance: f64,
    /// `DECGuideDistance`.
    pub dec_guide_distance: f64,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// Direction of the RA pulse; printed only when the duration is positive.
    pub ra_direction: Option<GuideDirection>,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// Direction of the Dec pulse.
    pub dec_direction: Option<GuideDirection>,
    /// Star mass.
    pub star_mass: f64,
    /// SNR.
    pub snr: f64,
    /// PHD2 star error code (same numbering as `StarFindResult`).
    pub error_code: i32,
}

/// A frame on which the star was not found (PHD2 `FrameDroppedInfo`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuideLogFrameDropped {
    /// Frame number.
    pub frame_number: i64,
    /// Seconds since guiding started.
    pub time_sec: f64,
    /// Star mass.
    pub star_mass: f64,
    /// SNR.
    pub snr: f64,
    /// PHD2 error code.
    pub error_code: i32,
    /// Human-readable status, e.g. "Star lost - low SNR".
    pub status: String,
}

/// Calibration direction labels as used in PHD2 calibration step rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuideLogCalibrationDirection {
    /// West.
    West,
    /// East.
    East,
    /// Backlash.
    Backlash,
    /// North.
    North,
    /// South.
    South,
    /// Nudge south.
    NudgeSouth,
}

impl GuideLogCalibrationDirection {
    /// The label as printed (C# enum name).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::West => "West",
            Self::East => "East",
            Self::Backlash => "Backlash",
            Self::North => "North",
            Self::South => "South",
            Self::NudgeSouth => "NudgeSouth",
        }
    }

    /// Parses an exact label (C# `Enum.TryParse`, case-sensitive here).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::West,
            Self::East,
            Self::Backlash,
            Self::North,
            Self::South,
            Self::NudgeSouth,
        ]
        .into_iter()
        .find(|d| d.name() == s)
    }
}

/// One calibration step row (PHD2 `CalibrationStepInfo`). Distances in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuideLogCalibrationStep {
    /// Direction.
    pub direction: GuideLogCalibrationDirection,
    /// Step number.
    pub step: i32,
    /// dx.
    pub dx: f64,
    /// dy.
    pub dy: f64,
    /// Star x.
    pub x: f64,
    /// Star y.
    pub y: f64,
    /// Distance.
    pub distance: f64,
}
