// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Command requests for observatory equipment.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A rotator position.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AngleRequest {
    /// Rotation angle in degrees in [0, 360).
    pub angle_deg: f64,
}

/// A dome azimuth.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AzimuthRequest {
    /// Azimuth in degrees in [0, 360).
    pub azimuth_deg: f64,
}

/// The rotator direction.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReverseRequest {
    /// Whether to reverse the direction of rotation.
    pub reversed: bool,
}

/// The flat device light setting.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LightRequest {
    /// Whether the calibrator is enabled.
    pub enabled: bool,
}

/// A flat device brightness setting.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrightnessRequest {
    /// Brightness on the device's integer scale.
    pub brightness: u32,
}

/// A switch channel setting.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwitchValueRequest {
    /// Value in the channel's advertised range.
    pub value: f64,
}

/// Body of `PUT /devices/dome/following`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomeFollowingRequest {
    /// Keep the slit in front of the telescope.
    pub enabled: bool,
}
