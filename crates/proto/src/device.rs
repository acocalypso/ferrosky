// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Generic device DTOs.

use crate::{AnyJson, CameraCapabilitiesDto, CameraStatusDto};
use crate::{FilterWheelCapabilitiesDto, FilterWheelStatusDto};
use crate::{FocuserCapabilitiesDto, FocuserStatusDto, MountCapabilitiesDto, MountStatusDto};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Manually configured Alpaca servers belonging to an equipment profile.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlpacaHosts {
    /// Profile that supplies these entries.
    pub profile_id: crate::Uuid,
    /// Server host and port pairs or HTTP(S) base URLs.
    pub urls: Vec<String>,
}

/// Equipment slot kind (camelCase on the wire, kebab-case in URL paths).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKindDto {
    /// Main camera.
    Camera,
    /// Guide camera.
    GuideCamera,
    /// Mount.
    Mount,
    /// Focuser.
    Focuser,
    /// Filter wheel.
    FilterWheel,
    /// Rotator.
    Rotator,
    /// Dome.
    Dome,
    /// Flat device.
    FlatDevice,
    /// Guider.
    Guider,
    /// Safety monitor.
    SafetyMonitor,
    /// Switch.
    Switch,
    /// Weather station.
    Weather,
}

impl DeviceKindDto {
    /// All kinds.
    pub const ALL: [DeviceKindDto; 12] = [
        Self::Camera,
        Self::GuideCamera,
        Self::Mount,
        Self::Focuser,
        Self::FilterWheel,
        Self::Rotator,
        Self::Dome,
        Self::FlatDevice,
        Self::Guider,
        Self::SafetyMonitor,
        Self::Switch,
        Self::Weather,
    ];

    /// URL path segment (kebab-case): `guide-camera`.
    #[must_use]
    pub fn path(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::GuideCamera => "guide-camera",
            Self::Mount => "mount",
            Self::Focuser => "focuser",
            Self::FilterWheel => "filter-wheel",
            Self::Rotator => "rotator",
            Self::Dome => "dome",
            Self::FlatDevice => "flat-device",
            Self::Guider => "guider",
            Self::SafetyMonitor => "safety-monitor",
            Self::Switch => "switch",
            Self::Weather => "weather",
        }
    }

    /// Inverse of [`DeviceKindDto::path`].
    #[must_use]
    pub fn from_path(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.path() == s)
    }

    /// JSON (camelCase) name, e.g. `guideCamera`.
    #[must_use]
    pub fn json_name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

/// The daemon currently holding a physical device claim.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceClaimOwnerDto {
    /// Name of the daemon instance holding the claim.
    pub instance: String,
    /// Process ID on the daemon host.
    pub pid: u32,
}

/// A discoverable device.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescriptorDto {
    /// Backend-qualified id, e.g. `sim:camera`.
    pub id: String,
    /// Kind.
    pub kind: DeviceKindDto,
    /// Backend name (`sim`, `alpaca`, `indi`, ...).
    pub backend: String,
    /// Device name.
    pub name: String,
    /// Name for display: the user's own name for the device (`PUT /devices/names`), else the
    /// driver's.
    pub display_name: String,
    /// `display_name` is the user's own name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub renamed: bool,
    /// The driver offers this connection because one of its devices may sit behind it, but
    /// nothing says so. It is checked when the device is connected.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unverified: bool,
    /// Description.
    pub description: Option<String>,
    /// Driver info.
    pub driver_info: Option<String>,
    /// Driver version.
    pub driver_version: Option<String>,
    /// Device offers a native setup dialog.
    pub has_setup_dialog: bool,
    /// Supported custom actions.
    pub supported_actions: Vec<String>,
    /// Daemon holding the hardware claim, if any.
    #[serde(default)]
    pub claimed_by: Option<DeviceClaimOwnerDto>,
}

/// One entry of `GET /devices`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummaryDto {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Connected.
    pub connected: bool,
    /// Selected/connected device id.
    pub device_id: Option<String>,
    /// Device name as the driver reports it.
    pub name: Option<String>,
    /// Name for display: the user's own name for the device, else `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// `display_name` is the user's own name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub renamed: bool,
    /// Coarse state (`idle`, `exposing`, ...).
    pub state: Option<String>,
    /// Device is faulted.
    pub faulted: bool,
}

/// Body of `GET /devices`: one summary per kind.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DevicesSummaryDto {
    /// Camera.
    pub camera: DeviceSummaryDto,
    /// Guide camera.
    pub guide_camera: DeviceSummaryDto,
    /// Mount.
    pub mount: DeviceSummaryDto,
    /// Focuser.
    pub focuser: DeviceSummaryDto,
    /// Filter wheel.
    pub filter_wheel: DeviceSummaryDto,
    /// Rotator.
    pub rotator: DeviceSummaryDto,
    /// Dome.
    pub dome: DeviceSummaryDto,
    /// Flat device.
    pub flat_device: DeviceSummaryDto,
    /// Guider.
    pub guider: DeviceSummaryDto,
    /// Safety monitor.
    pub safety_monitor: DeviceSummaryDto,
    /// Switch.
    pub switch: DeviceSummaryDto,
    /// Weather.
    pub weather: DeviceSummaryDto,
}

/// Kind-specific device state.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStateDto<Caps, Status> {
    /// Kind.
    pub kind: DeviceKindDto,
    /// Connected.
    pub connected: bool,
    /// Faulted.
    pub faulted: bool,
    /// Last error message.
    pub last_error: Option<String>,
    /// Stable reason of the last error, as in a problem document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_reason: Option<String>,
    /// Values for the text of the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_error_reason_args: BTreeMap<String, String>,
    /// Connected device.
    pub device: Option<DeviceDescriptorDto>,
    /// Capabilities, `null` when disconnected.
    pub capabilities: Option<Caps>,
    /// Status, `null` when disconnected.
    pub status: Option<Status>,
}

/// Camera / guide camera state.
pub type CameraStateDto = DeviceStateDto<CameraCapabilitiesDto, CameraStatusDto>;
/// Mount state.
pub type MountStateDto = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>;
/// Focuser state.
pub type FocuserStateDto = DeviceStateDto<FocuserCapabilitiesDto, FocuserStatusDto>;
/// Filter wheel state.
pub type FilterWheelStateDto = DeviceStateDto<FilterWheelCapabilitiesDto, FilterWheelStatusDto>;
/// State of kinds without a typed schema in M1.
pub type GenericDeviceStateDto = DeviceStateDto<AnyJson, AnyJson>;

/// Property value type.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PropertyTypeDto {
    /// Text.
    String,
    /// Integer.
    Integer,
    /// Floating point.
    Number,
    /// Boolean.
    Boolean,
    /// One of `choices`.
    Choice,
}

/// Driver-specific device property.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DevicePropertyDto {
    /// Key.
    pub name: String,
    /// Label.
    pub label: String,
    /// Type.
    #[serde(rename = "type")]
    pub type_: PropertyTypeDto,
    /// Current value.
    #[schema(value_type = Object)]
    pub value: serde_json::Value,
    /// Writable.
    pub writable: bool,
    /// Minimum.
    pub min: Option<f64>,
    /// Maximum.
    pub max: Option<f64>,
    /// Step.
    pub step: Option<f64>,
    /// Allowed values for `choice`.
    #[schema(value_type = Option<Vec<Object>>)]
    pub choices: Option<Vec<serde_json::Value>>,
    /// Unit.
    pub unit: Option<String>,
}

/// `GET /devices/names`: the names a user gave to devices of this computer. All instances on the
/// computer share them.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceNamesDto {
    /// Own name by device id.
    pub names: BTreeMap<String, String>,
}

/// `PUT /devices/names`: name a device, or go back to the name of its driver.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceNameRequest {
    /// Id of the device.
    pub device_id: String,
    /// Own name, 1 to 64 characters. `null` forgets it.
    #[serde(default)]
    pub name: Option<String>,
}

/// Body of `PUT /devices/{kind}/connection`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    /// Device to connect; omitted selects the settings' device.
    pub device_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_paths() {
        for k in DeviceKindDto::ALL {
            assert_eq!(DeviceKindDto::from_path(k.path()), Some(k));
        }
        assert_eq!(DeviceKindDto::GuideCamera.path(), "guide-camera");
        assert_eq!(DeviceKindDto::FilterWheel.json_name(), "filterWheel");
    }
}
