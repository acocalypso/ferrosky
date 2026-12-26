// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Rotator, dome, flat device, switch, weather and safety monitor state DTOs.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::DeviceStateDto;

/// Rotator state.
pub type RotatorStateDto = DeviceStateDto<RotatorCapabilitiesDto, RotatorStatusDto>;
/// Dome state.
pub type DomeStateDto = DeviceStateDto<DomeCapabilitiesDto, DomeStatusDto>;
/// Flat device state.
pub type FlatDeviceStateDto = DeviceStateDto<FlatDeviceCapabilitiesDto, FlatDeviceStatusDto>;
/// Switch state.
pub type SwitchStateDto = DeviceStateDto<SwitchCapabilitiesDto, SwitchStatusDto>;
/// Weather state.
pub type WeatherStateDto = DeviceStateDto<WeatherCapabilitiesDto, WeatherStatusDto>;
/// Safety monitor state.
pub type SafetyMonitorStateDto =
    DeviceStateDto<SafetyMonitorCapabilitiesDto, SafetyMonitorStatusDto>;

/// Supported rotator operations.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent operations reported by the device.
pub struct RotatorCapabilitiesDto {
    /// Move to a logical angle.
    pub can_move: bool,
    /// Move to a mechanical angle.
    pub can_move_mechanical: bool,
    /// Sync the logical angle.
    pub can_sync: bool,
    /// Stop motion.
    pub can_halt: bool,
    /// Reverse the direction of rotation.
    pub can_reverse: bool,
}

/// Rotator position and motion.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RotatorStatusDto {
    /// Current logical angle in degrees.
    pub position_deg: f64,
    /// Current mechanical angle in degrees, when available.
    pub mechanical_position_deg: Option<f64>,
    /// Logical target angle in degrees, when available.
    pub target_position_deg: Option<f64>,
    /// Motion is active.
    pub moving: bool,
    /// The direction is reversed, when reported by the device.
    pub reversed: Option<bool>,
}

/// Supported dome operations.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent operations reported by the device.
pub struct DomeCapabilitiesDto {
    /// Open and close the shutter.
    pub can_set_shutter: bool,
    /// Slew to an azimuth.
    pub can_slew: bool,
    /// Sync the current azimuth.
    pub can_sync: bool,
    /// Park the dome.
    pub can_park: bool,
    /// Find the dome's home position.
    pub can_find_home: bool,
    /// Stop motion.
    pub can_halt: bool,
}

/// Dome shutter position or movement.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ShutterStateDto {
    /// Fully open.
    Open,
    /// Fully closed.
    Closed,
    /// Opening.
    Opening,
    /// Closing.
    Closing,
    /// The device reported a shutter error.
    Error,
}

/// Dome orientation and shutter position.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DomeStatusDto {
    /// Azimuth in degrees, when available.
    pub azimuth_deg: Option<f64>,
    /// Current shutter state, when available.
    pub shutter: Option<ShutterStateDto>,
    /// Azimuth, park or home motion is active.
    pub slewing: bool,
    /// The dome is parked, when reported by the device.
    pub at_park: Option<bool>,
    /// The dome is at home, when reported by the device.
    pub at_home: Option<bool>,
    /// Ferrosky keeps the slit in front of the telescope (`PUT /devices/dome/following`).
    #[serde(default)]
    pub following: bool,
}

/// Supported cover and flat panel operations.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FlatDeviceCapabilitiesDto {
    /// Open and close the cover.
    pub can_set_cover: bool,
    /// Stop cover movement.
    pub can_halt_cover: bool,
    /// Turn the flat panel light on and off.
    pub can_set_light: bool,
    /// Highest configurable light brightness, when available.
    pub max_brightness: Option<u32>,
}

/// Flat device cover position or movement.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CoverStateDto {
    /// Fully open.
    Open,
    /// Fully closed.
    Closed,
    /// Moving.
    Moving,
    /// The position is unknown.
    Unknown,
    /// The device reported a cover error.
    Error,
}

/// Flat panel illumination state.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CalibratorStateDto {
    /// The light is off.
    Off,
    /// The light level is stabilizing or switching off.
    NotReady,
    /// Illumination is ready.
    Ready,
    /// The state is unknown.
    Unknown,
    /// The device reported an illumination error.
    Error,
}

/// Flat device cover position and illumination.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FlatDeviceStatusDto {
    /// Current cover state, when available.
    pub cover: Option<CoverStateDto>,
    /// Current illumination state, when available.
    pub calibrator: Option<CalibratorStateDto>,
    /// Reported brightness on the device's integer scale, when available.
    pub brightness: Option<u32>,
}

/// Device-level switch capabilities. Individual channels describe their own constraints.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
pub struct SwitchCapabilitiesDto {}

/// A switch channel's identity, current setting, and constraints.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SwitchChannelDto {
    /// Stable channel ID within this switch device.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description supplied by the device.
    pub description: String,
    /// Current value.
    pub value: f64,
    /// Smallest accepted value.
    pub min: f64,
    /// Largest accepted value.
    pub max: f64,
    /// Configurable increment, when available.
    pub step: Option<f64>,
    /// Unit label, when applicable.
    pub unit: Option<String>,
    /// The channel accepts writes.
    pub writable: bool,
}

/// Switch channels and their current settings.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SwitchStatusDto {
    /// Available channels.
    pub channels: Vec<SwitchChannelDto>,
}

/// Measured observing condition.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WeatherSensorDto {
    /// Sky obscured by clouds.
    CloudCover,
    /// Dew point.
    DewPoint,
    /// Relative humidity.
    Humidity,
    /// Atmospheric pressure.
    Pressure,
    /// Precipitation rate.
    RainRate,
    /// Sky illuminance.
    SkyBrightness,
    /// Sky quality.
    SkyQuality,
    /// Sky temperature.
    SkyTemperature,
    /// Full width at half maximum of a star image.
    StarFwhm,
    /// Ambient temperature.
    Temperature,
    /// Direction from which the wind blows.
    WindDirection,
    /// Peak wind speed.
    WindGust,
    /// Mean wind speed.
    WindSpeed,
}

/// Unit of a measured observing condition.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WeatherUnitDto {
    /// Percent.
    Percent,
    /// Degrees Celsius.
    Celsius,
    /// Hectopascals.
    Hectopascal,
    /// Millimeters per hour.
    MillimeterPerHour,
    /// Lux.
    Lux,
    /// Magnitudes per square arcsecond.
    MagnitudePerSquareArcsecond,
    /// Arcseconds.
    Arcsecond,
    /// Degrees.
    Degree,
    /// Meters per second.
    MeterPerSecond,
}

/// Supported observing conditions.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WeatherCapabilitiesDto {
    /// Sensors supplied by the device.
    pub sensors: Vec<WeatherSensorDto>,
}

/// A reading from a weather sensor.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WeatherReadingDto {
    /// Sensor that supplied the reading.
    pub sensor: WeatherSensorDto,
    /// Latest value, when available.
    pub value: Option<f64>,
    /// Unit of the measurement.
    pub unit: WeatherUnitDto,
}

/// Weather sensor readings.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WeatherStatusDto {
    /// Readings and their units.
    pub readings: Vec<WeatherReadingDto>,
}

/// Device-level safety monitor capabilities.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
pub struct SafetyMonitorCapabilitiesDto {}

/// Current safety indication.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SafetyMonitorStatusDto {
    /// Conditions are safe, unsafe, or unknown when the field is null.
    pub safe: Option<bool>,
}
