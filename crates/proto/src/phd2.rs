// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PHD2 DTOs (`/phd2/*`): server connection, profiles, equipment, algorithm parameters,
//! calibration data, star image and the generic JSON-RPC passthrough.

use std::collections::BTreeMap;

use crate::AnyJson;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Body of `GET /phd2/connection`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Phd2ConnectionDto {
    /// Connected to the PHD2 event server.
    pub connected: bool,
    /// Host.
    pub host: String,
    /// TCP port (4400 + instance − 1).
    pub port: u16,
    /// PHD2 instance number.
    pub instance: u32,
    /// PHD2 version (`Version` event).
    pub version: Option<String>,
    /// PHD2 sub-version.
    pub subversion: Option<String>,
    /// PHD2 application state (`Stopped`, `Looping`, `Guiding`, ...).
    pub app_state: Option<String>,
    /// PHD2 equipment is connected.
    pub equipment_connected: bool,
    /// The daemon launched this PHD2 process.
    pub launched: bool,
    /// Last connection error.
    pub last_error: Option<String>,
}

/// Body of `POST /phd2/connection`; absent fields use `settings.guiding.phd2`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Phd2ConnectRequest {
    /// Host.
    #[serde(default)]
    pub host: Option<String>,
    /// Port.
    #[serde(default)]
    pub port: Option<u16>,
    /// Instance number.
    #[serde(default)]
    pub instance: Option<u32>,
    /// Launch PHD2 when it is not running (local host only).
    #[serde(default)]
    pub launch: Option<bool>,
}

/// A PHD2 equipment profile.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2ProfileDto {
    /// PHD2 profile id.
    pub id: i32,
    /// Name.
    pub name: String,
}

/// Body of `GET /phd2/profiles`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2ProfilesDto {
    /// Profiles.
    pub profiles: Vec<Phd2ProfileDto>,
    /// Selected profile.
    pub selected: Option<Phd2ProfileDto>,
}

/// Body of `PUT /phd2/profiles/selected`: by id or by name.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Phd2ProfileSelectRequest {
    /// Profile id.
    #[serde(default)]
    pub id: Option<i32>,
    /// Profile name.
    #[serde(default)]
    pub name: Option<String>,
}

/// One PHD2 equipment item.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2DeviceDto {
    /// Driver name.
    pub name: String,
    /// Connected.
    pub connected: bool,
}

/// Body of `GET /phd2/equipment` (PHD2 `get_current_equipment`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Phd2EquipmentDto {
    /// All equipment connected (`get_connected`).
    pub connected: bool,
    /// Camera.
    pub camera: Option<Phd2DeviceDto>,
    /// Mount.
    pub mount: Option<Phd2DeviceDto>,
    /// Auxiliary mount.
    pub aux_mount: Option<Phd2DeviceDto>,
    /// Adaptive optics.
    pub ao: Option<Phd2DeviceDto>,
    /// Rotator.
    pub rotator: Option<Phd2DeviceDto>,
}

/// Body of `PUT /phd2/equipment`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Phd2EquipmentRequest {
    /// Connect (`true`) or disconnect all equipment.
    pub connected: bool,
}

/// Guide axis for PHD2 algorithm parameters.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Phd2Axis {
    /// RA (`ra` / `x`).
    Ra,
    /// Dec (`dec` / `y`).
    Dec,
}

/// Body of `GET /phd2/algo-params/{axis}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2AlgoParamsDto {
    /// Axis.
    pub axis: Phd2Axis,
    /// Algorithm name reported by PHD2 (parameter `algorithmName`).
    pub algorithm: Option<String>,
    /// Parameter name → value (`get_algo_param_names` + `get_algo_param`).
    pub params: BTreeMap<String, f64>,
}

/// Body of `PUT /phd2/algo-params/{axis}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Phd2AlgoParamSetRequest {
    /// Parameter name.
    pub name: String,
    /// Value.
    pub value: f64,
}

/// Which calibration `GET /phd2/calibration` returns.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Phd2CalibrationTarget {
    /// The mount.
    #[default]
    Mount,
    /// The adaptive optics device.
    Ao,
}

/// Query of `GET /phd2/calibration`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct Phd2CalibrationQuery {
    /// Device (default `mount`).
    pub which: Option<Phd2CalibrationTarget>,
}

/// Body of `GET /phd2/calibration` (PHD2 `get_calibration_data`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2CalibrationDataDto {
    /// Calibrated (`get_calibrated`).
    pub calibrated: bool,
    /// X (RA) angle, degrees.
    pub x_angle_deg: Option<f64>,
    /// X rate, px/s.
    pub x_rate: Option<f64>,
    /// X parity (`+`, `-`, `?`).
    pub x_parity: Option<String>,
    /// Y (Dec) angle, degrees.
    pub y_angle_deg: Option<f64>,
    /// Y rate, px/s.
    pub y_rate: Option<f64>,
    /// Y parity.
    pub y_parity: Option<String>,
    /// Declination at calibration, degrees.
    pub declination_deg: Option<f64>,
}

/// Query of `GET /phd2/star-image`.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct Phd2StarImageQuery {
    /// Crop size (PHD2 minimum 15, default 32).
    pub size: Option<u32>,
}

/// Body of `GET /phd2/star-image` (PHD2 `get_star_image`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2StarImageDto {
    /// Frame number.
    pub frame: u64,
    /// Width, pixels.
    pub width: u32,
    /// Height, pixels.
    pub height: u32,
    /// Star X within the crop.
    pub star_x: f64,
    /// Star Y within the crop.
    pub star_y: f64,
    /// Base64 little-endian 16-bit pixels, as delivered by PHD2.
    pub pixels: String,
}

/// Body of `POST /phd2/rpc`: one PHD2 JSON-RPC call.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Phd2RpcRequest {
    /// Method name (e.g. `get_exposure`).
    pub method: String,
    /// Parameters (array or object; `null` = none).
    #[serde(default)]
    pub params: Option<AnyJson>,
}

/// A PHD2 JSON-RPC error.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2RpcErrorDto {
    /// Code.
    pub code: i64,
    /// Message.
    pub message: String,
}

/// Body of the `POST /phd2/rpc` response.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Phd2RpcResponse {
    /// Result (`null` on error).
    pub result: Option<AnyJson>,
    /// Error.
    pub error: Option<Phd2RpcErrorDto>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_round_trip() {
        let r: Phd2RpcRequest =
            serde_json::from_str(r#"{"method":"set_exposure","params":[2000]}"#).unwrap();
        assert_eq!(r.method, "set_exposure");
        assert_eq!(r.params.unwrap().0, serde_json::json!([2000]));
        let q: Phd2RpcRequest = serde_json::from_str(r#"{"method":"get_exposure"}"#).unwrap();
        assert!(q.params.is_none());
        assert_eq!(serde_json::to_value(Phd2Axis::Dec).unwrap(), "dec");
    }
}
