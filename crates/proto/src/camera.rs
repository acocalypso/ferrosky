// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera DTOs.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Range of an integer camera setting.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NumericCapsDto {
    /// Settable.
    pub can_set: bool,
    /// Minimum.
    pub min: i32,
    /// Maximum.
    pub max: i32,
    /// Default.
    pub default: i32,
    /// Named presets.
    pub presets: Vec<String>,
}

/// Camera capabilities.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct CameraCapabilitiesDto {
    /// Width in pixels.
    pub width_px: u32,
    /// Height in pixels.
    pub height_px: u32,
    /// Pixel size, micrometres.
    pub pixel_size_um: Option<f64>,
    /// ADC bit depth.
    pub bit_depth: u8,
    /// Sensor type (`mono`, `rggb`, ...).
    pub sensor_type: String,
    /// Bayer offset.
    pub bayer_offset_px: Option<[u32; 2]>,
    /// Maximum binning.
    pub max_bin: u32,
    /// Supported binning modes.
    pub binning_modes: Vec<u32>,
    /// Has a mechanical shutter.
    pub has_shutter: bool,
    /// Cooler set point supported.
    pub can_set_temperature: bool,
    /// Has a dew heater.
    pub has_dew_heater: bool,
    /// Gain range.
    pub gain: NumericCapsDto,
    /// Offset range.
    pub offset: NumericCapsDto,
    /// USB limit range.
    pub usb_limit: NumericCapsDto,
    /// Readout mode names.
    pub readout_modes: Vec<String>,
    /// Shortest exposure, seconds.
    pub exposure_min_s: f64,
    /// Longest exposure, seconds.
    pub exposure_max_s: f64,
    /// Electrons per ADU.
    pub electrons_per_adu: Option<f64>,
    /// Sub-frames supported.
    pub can_subframe: bool,
    /// Pulse guiding supported.
    pub can_pulse_guide: bool,
    /// Sensor name.
    pub sensor_name: Option<String>,
}

/// Camera state machine.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CameraStateKind {
    /// Idle.
    Idle,
    /// Waiting (trigger/delay).
    Waiting,
    /// Exposing.
    Exposing,
    /// Reading out.
    Reading,
    /// Downloading.
    Download,
    /// Error.
    Error,
    /// A state this version does not know. Ferrosky never sends it.
    #[serde(other)]
    Unknown,
}

/// Cooler ramp progress.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TemperatureRampDto {
    /// Ramp active.
    pub active: bool,
    /// Ramp target, deg C.
    pub target_c: Option<f64>,
    /// Ramp end.
    pub ends_at: Option<Timestamp>,
}

/// Running exposure.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExposureInfoDto {
    /// Start.
    pub started_at: Timestamp,
    /// Duration, seconds.
    pub duration_s: f64,
    /// Expected end.
    pub ends_at: Timestamp,
    /// Owning job.
    pub job_id: Option<Uuid>,
}

/// Camera status.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CameraStatusDto {
    /// State.
    pub state: CameraStateKind,
    /// Sensor temperature, deg C.
    pub temperature_c: Option<f64>,
    /// Cooler on.
    pub cooler_on: Option<bool>,
    /// Cooler power, percent.
    pub cooler_power_pct: Option<f64>,
    /// Target temperature, deg C.
    pub target_temperature_c: Option<f64>,
    /// At target.
    pub at_target_temperature: Option<bool>,
    /// Ramp.
    pub temperature_ramp: TemperatureRampDto,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// USB limit.
    pub usb_limit: Option<i32>,
    /// Binning.
    pub binning: u32,
    /// Readout mode index.
    pub readout_mode: Option<i32>,
    /// Dew heater on.
    pub dew_heater_on: Option<bool>,
    /// Battery, percent.
    pub battery_pct: Option<f64>,
    /// Running exposure.
    pub exposure: Option<ExposureInfoDto>,
}

/// Body of `PATCH /devices/camera/config` (all fields optional).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CameraConfigPatch {
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Binning.
    pub binning: Option<u32>,
    /// Readout mode.
    pub readout_mode: Option<i32>,
    /// USB limit.
    pub usb_limit: Option<i32>,
    /// Dew heater.
    pub dew_heater_on: Option<bool>,
    /// Cooler.
    pub cooler_on: Option<bool>,
}

/// Body of `POST /devices/camera/cooling`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CoolingRequest {
    /// Target, deg C.
    pub target_c: f64,
    /// Ramp duration, seconds.
    pub duration_s: Option<f64>,
}

/// Body of `POST /devices/camera/warming`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct WarmingRequest {
    /// Ramp duration, seconds.
    pub duration_s: Option<f64>,
}
