// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PHD2Methods.cs

//! PHD2 JSON-RPC methods (port of `PHD2Methods.cs`): parameter and result types plus typed
//! calls on [`Phd2Client`]. Methods without a typed wrapper go through [`Phd2Client::rpc`].

use std::collections::BTreeMap;
use std::time::Duration;

use ferrosky_proto::AnyJson;
use ferrosky_proto::phd2::{
    Phd2AlgoParamsDto, Phd2Axis, Phd2CalibrationDataDto, Phd2CalibrationTarget, Phd2DeviceDto,
    Phd2EquipmentDto, Phd2RpcErrorDto, Phd2RpcResponse, Phd2StarImageDto,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::app_state::Phd2AppState;
use super::client::{Phd2Client, Phd2Error};
use super::profile::Phd2Profile;
use crate::{LockPosition, PulseDirection, SettleSpec};

/// `stop_capture` timeout (PINS: "reported deadlock hanging of phd2+nina - 10s timeout").
pub const STOP_CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// Settle criteria (`Phd2Settle`; PHD2 takes whole seconds for `time` and `timeout`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Phd2Settle {
    /// Tolerance, pixels.
    pub pixels: f64,
    /// Seconds within tolerance.
    pub time: u32,
    /// Timeout, seconds.
    pub timeout: u32,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn secs(v: f64) -> u32 {
    v.max(0.0).round().min(f64::from(u32::MAX)) as u32
}

impl From<SettleSpec> for Phd2Settle {
    fn from(s: SettleSpec) -> Self {
        Self {
            pixels: s.pixels,
            time: secs(s.time_s),
            timeout: secs(s.timeout_s),
        }
    }
}

/// Which calibration `clear_calibration` clears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phd2ClearCalibration {
    /// The mount.
    Mount,
    /// The AO.
    Ao,
    /// Both.
    Both,
}

impl Phd2ClearCalibration {
    /// Wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mount => "mount",
            Self::Ao => "ao",
            Self::Both => "both",
        }
    }
}

/// One equipment item of `get_current_equipment`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phd2Device {
    /// Driver name.
    pub name: String,
    /// Connected.
    pub connected: bool,
}

/// Result of `get_current_equipment`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phd2Equipment {
    /// Camera.
    pub camera: Option<Phd2Device>,
    /// Mount.
    pub mount: Option<Phd2Device>,
    /// Auxiliary mount.
    pub aux_mount: Option<Phd2Device>,
    /// AO.
    #[serde(rename = "AO")]
    pub ao: Option<Phd2Device>,
    /// Rotator.
    pub rotator: Option<Phd2Device>,
}

impl Phd2Equipment {
    /// Proto DTO; `connected` is the `get_connected` result.
    #[must_use]
    pub fn into_dto(self, connected: bool) -> Phd2EquipmentDto {
        let d = |x: Option<Phd2Device>| {
            x.map(|d| Phd2DeviceDto {
                name: d.name,
                connected: d.connected,
            })
        };
        Phd2EquipmentDto {
            connected,
            camera: d(self.camera),
            mount: d(self.mount),
            aux_mount: d(self.aux_mount),
            ao: d(self.ao),
            rotator: d(self.rotator),
        }
    }
}

/// Result of `get_calibration_data`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Phd2CalibrationData {
    /// X (RA) angle, degrees.
    pub x_angle: Option<f64>,
    /// X rate, px/s.
    pub x_rate: Option<f64>,
    /// X parity.
    pub x_parity: Option<String>,
    /// Y (Dec) angle, degrees.
    pub y_angle: Option<f64>,
    /// Y rate, px/s.
    pub y_rate: Option<f64>,
    /// Y parity.
    pub y_parity: Option<String>,
    /// Declination at calibration, degrees.
    pub declination: Option<f64>,
}

impl Phd2CalibrationData {
    /// Proto DTO.
    #[must_use]
    pub fn into_dto(self, calibrated: bool) -> Phd2CalibrationDataDto {
        Phd2CalibrationDataDto {
            calibrated,
            x_angle_deg: self.x_angle,
            x_rate: self.x_rate,
            x_parity: self.x_parity,
            y_angle_deg: self.y_angle,
            y_rate: self.y_rate,
            y_parity: self.y_parity,
            declination_deg: self.declination,
        }
    }
}

/// Result of `get_star_image` (`PhdImageResult`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phd2StarImage {
    /// Frame number.
    pub frame: u64,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Star position `[x, y]` within the crop.
    pub star_pos: Vec<f64>,
    /// Base64 little-endian 16-bit pixels.
    pub pixels: String,
}

impl From<Phd2StarImage> for Phd2StarImageDto {
    fn from(i: Phd2StarImage) -> Self {
        Self {
            frame: i.frame,
            width: i.width,
            height: i.height,
            star_x: i.star_pos.first().copied().unwrap_or(0.0),
            star_y: i.star_pos.get(1).copied().unwrap_or(0.0),
            pixels: i.pixels,
        }
    }
}

/// Axis name of the algorithm-parameter methods.
#[must_use]
pub fn axis_str(axis: Phd2Axis) -> &'static str {
    match axis {
        Phd2Axis::Ra => "ra",
        Phd2Axis::Dec => "dec",
    }
}

fn dir_str(d: PulseDirection) -> &'static str {
    match d {
        PulseDirection::North => "N",
        PulseDirection::South => "S",
        PulseDirection::East => "E",
        PulseDirection::West => "W",
    }
}

/// Wrap a passthrough result as the `/phd2/rpc` response DTO.
#[must_use]
pub fn rpc_response(r: Result<Value, Phd2Error>) -> Phd2RpcResponse {
    match r {
        Ok(v) => Phd2RpcResponse {
            result: Some(AnyJson(v)),
            error: None,
        },
        Err(Phd2Error::Rpc { code, message }) => Phd2RpcResponse {
            result: None,
            error: Some(Phd2RpcErrorDto { code, message }),
        },
        Err(e) => Phd2RpcResponse {
            result: None,
            error: Some(Phd2RpcErrorDto {
                code: -1,
                message: e.to_string(),
            }),
        },
    }
}

fn unit(v: Result<Value, Phd2Error>) -> Result<(), Phd2Error> {
    v.map(|_| ())
}

fn pair(v: &Value) -> Option<(f64, f64)> {
    let a = v.as_array()?;
    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
}

impl Phd2Client {
    /// `guide`: start guiding (calibrating when needed or `recalibrate`).
    pub async fn guide(
        &self,
        settle: Phd2Settle,
        recalibrate: bool,
        roi: Option<[i32; 4]>,
    ) -> Result<(), Phd2Error> {
        let mut p = json!({ "settle": settle, "recalibrate": recalibrate });
        if let Some(r) = roi {
            p["roi"] = json!(r);
        }
        unit(self.rpc("guide", p).await)
    }

    /// `dither`.
    pub async fn dither(
        &self,
        amount: f64,
        ra_only: bool,
        settle: Phd2Settle,
    ) -> Result<(), Phd2Error> {
        unit(
            self.rpc(
                "dither",
                json!({ "amount": amount, "raOnly": ra_only, "settle": settle }),
            )
            .await,
        )
    }

    /// `loop`: start looping exposures.
    pub async fn loop_exposures(&self) -> Result<(), Phd2Error> {
        unit(self.rpc("loop", Value::Null).await)
    }

    /// `stop_capture` (10 s timeout as PINS).
    pub async fn stop_capture(&self) -> Result<(), Phd2Error> {
        unit(
            self.call("stop_capture", Value::Null, STOP_CAPTURE_TIMEOUT)
                .await,
        )
    }

    /// `find_star`: auto-select a star; returns its position.
    pub async fn find_star(&self, roi: Option<[i32; 4]>) -> Result<(f64, f64), Phd2Error> {
        let p = roi.map_or(Value::Null, |r| json!({ "roi": r }));
        let v = self.rpc("find_star", p).await?;
        pair(&v).ok_or_else(|| Phd2Error::Protocol(format!("find_star returned {v}")))
    }

    /// `set_paused`; `full` also pauses looping exposures.
    pub async fn set_paused(&self, paused: bool, full: bool) -> Result<(), Phd2Error> {
        let p = if paused && full {
            json!([true, "full"])
        } else {
            json!([paused])
        };
        unit(self.rpc("set_paused", p).await)
    }

    /// `get_paused`.
    pub async fn get_paused(&self) -> Result<bool, Phd2Error> {
        self.call_as("get_paused", Value::Null).await
    }

    /// `get_app_state`.
    pub async fn get_app_state(&self) -> Result<Phd2AppState, Phd2Error> {
        let s: String = self.call_as("get_app_state", Value::Null).await?;
        let st = Phd2AppState::parse(&s)
            .ok_or_else(|| Phd2Error::Protocol(format!("unknown app state `{s}`")))?;
        self.set_cached_app_state(st);
        Ok(st)
    }

    /// `get_connected`: all equipment connected.
    pub async fn get_connected(&self) -> Result<bool, Phd2Error> {
        self.call_as("get_connected", Value::Null).await
    }

    /// `set_connected`.
    pub async fn set_connected(&self, connected: bool) -> Result<(), Phd2Error> {
        unit(self.rpc("set_connected", json!([connected])).await)
    }

    /// `get_profiles`.
    pub async fn get_profiles(&self) -> Result<Vec<Phd2Profile>, Phd2Error> {
        self.call_as("get_profiles", Value::Null).await
    }

    /// `get_profile`: the active profile.
    pub async fn get_profile(&self) -> Result<Phd2Profile, Phd2Error> {
        self.call_as("get_profile", Value::Null).await
    }

    /// `set_profile` (equipment must be disconnected).
    pub async fn set_profile(&self, id: i32) -> Result<(), Phd2Error> {
        unit(self.rpc("set_profile", json!([id])).await)
    }

    /// `get_current_equipment`.
    pub async fn get_current_equipment(&self) -> Result<Phd2Equipment, Phd2Error> {
        self.call_as("get_current_equipment", Value::Null).await
    }

    /// `get_pixel_scale`, arcsec/px; `None` when PHD2 does not know it.
    pub async fn get_pixel_scale(&self) -> Result<Option<f64>, Phd2Error> {
        let v = self.rpc("get_pixel_scale", Value::Null).await?;
        Ok(v.as_f64().filter(|s| *s > 0.0))
    }

    /// `get_exposure`, ms.
    pub async fn get_exposure(&self) -> Result<u32, Phd2Error> {
        self.call_as("get_exposure", Value::Null).await
    }

    /// `set_exposure`, ms.
    pub async fn set_exposure(&self, ms: u32) -> Result<(), Phd2Error> {
        unit(self.rpc("set_exposure", json!([ms])).await)
    }

    /// `get_exposure_durations`, ms.
    pub async fn get_exposure_durations(&self) -> Result<Vec<u32>, Phd2Error> {
        self.call_as("get_exposure_durations", Value::Null).await
    }

    /// `get_lock_position`; `None` without a lock position.
    pub async fn get_lock_position(&self) -> Result<Option<LockPosition>, Phd2Error> {
        let v = self
            .call("get_lock_position", Value::Null, Duration::from_secs(5))
            .await?;
        Ok(pair(&v).map(|(x, y)| LockPosition { x, y }))
    }

    /// `set_lock_position`; `exact = false` moves to the star nearest `(x, y)`.
    pub async fn set_lock_position(&self, x: f64, y: f64, exact: bool) -> Result<(), Phd2Error> {
        unit(self.rpc("set_lock_position", json!([x, y, exact])).await)
    }

    /// `clear_calibration`.
    pub async fn clear_calibration(&self, which: Phd2ClearCalibration) -> Result<(), Phd2Error> {
        unit(
            self.call(
                "clear_calibration",
                json!([which.as_str()]),
                Duration::from_secs(10),
            )
            .await,
        )
    }

    /// `flip_calibration`.
    pub async fn flip_calibration(&self) -> Result<(), Phd2Error> {
        unit(self.rpc("flip_calibration", Value::Null).await)
    }

    /// `get_calibration_data`.
    pub async fn get_calibration_data(
        &self,
        which: Phd2CalibrationTarget,
    ) -> Result<Phd2CalibrationData, Phd2Error> {
        let w = match which {
            Phd2CalibrationTarget::Mount => "Mount",
            Phd2CalibrationTarget::Ao => "AO",
        };
        self.call_as("get_calibration_data", json!([w])).await
    }

    /// `get_calibrated`.
    pub async fn get_calibrated(&self) -> Result<bool, Phd2Error> {
        self.call_as("get_calibrated", Value::Null).await
    }

    /// `get_star_image` (crop size ≥ 15, PHD2 default 32).
    pub async fn get_star_image(&self, size: Option<u32>) -> Result<Phd2StarImage, Phd2Error> {
        let p = size.map_or(Value::Null, |s| json!([s.max(15)]));
        self.call_as("get_star_image", p).await
    }

    /// `get_camera_frame_size`: `(width, height)`.
    pub async fn get_camera_frame_size(&self) -> Result<(u32, u32), Phd2Error> {
        let v: Vec<u32> = self.call_as("get_camera_frame_size", Value::Null).await?;
        match v.as_slice() {
            [w, h] => Ok((*w, *h)),
            _ => Err(Phd2Error::Protocol(format!(
                "get_camera_frame_size returned {v:?}"
            ))),
        }
    }

    /// `capture_single_frame` (optional exposure ms and subframe `[x, y, w, h]`).
    pub async fn capture_single_frame(
        &self,
        exposure_ms: Option<u32>,
        subframe: Option<[i32; 4]>,
    ) -> Result<(), Phd2Error> {
        let mut p = serde_json::Map::new();
        if let Some(e) = exposure_ms {
            p.insert("exposure".into(), json!(e));
        }
        if let Some(s) = subframe {
            p.insert("subframe".into(), json!(s));
        }
        let p = if p.is_empty() {
            Value::Null
        } else {
            Value::Object(p)
        };
        unit(self.rpc("capture_single_frame", p).await)
    }

    /// `guide_pulse`: `amount_ms` in `direction`; `ao = true` targets the AO.
    pub async fn guide_pulse(
        &self,
        amount_ms: i32,
        direction: PulseDirection,
        ao: bool,
    ) -> Result<(), Phd2Error> {
        let which = if ao { "AO" } else { "Mount" };
        unit(
            self.rpc("guide_pulse", json!([amount_ms, dir_str(direction), which]))
                .await,
        )
    }

    /// `get_algo_param_names`.
    pub async fn get_algo_param_names(&self, axis: Phd2Axis) -> Result<Vec<String>, Phd2Error> {
        self.call_as("get_algo_param_names", json!([axis_str(axis)]))
            .await
    }

    /// `get_algo_param` (a number, or a string for `algorithmName`).
    pub async fn get_algo_param(&self, axis: Phd2Axis, name: &str) -> Result<Value, Phd2Error> {
        self.rpc("get_algo_param", json!([axis_str(axis), name]))
            .await
    }

    /// `set_algo_param`.
    pub async fn set_algo_param(
        &self,
        axis: Phd2Axis,
        name: &str,
        value: f64,
    ) -> Result<(), Phd2Error> {
        unit(
            self.rpc("set_algo_param", json!([axis_str(axis), name, value]))
                .await,
        )
    }

    /// All algorithm parameters of an axis (`get_algo_param_names` + `get_algo_param`);
    /// parameters PHD2 refuses are skipped.
    pub async fn algo_params(&self, axis: Phd2Axis) -> Result<Phd2AlgoParamsDto, Phd2Error> {
        let names = self.get_algo_param_names(axis).await?;
        let mut params = BTreeMap::new();
        let mut algorithm = None;
        for n in names {
            match self.get_algo_param(axis, &n).await {
                Ok(Value::String(s)) if n == "algorithmName" => algorithm = Some(s),
                Ok(v) => {
                    if let Some(f) = v.as_f64() {
                        params.insert(n, f);
                    }
                }
                Err(Phd2Error::Rpc { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Phd2AlgoParamsDto {
            axis,
            algorithm,
            params,
        })
    }

    /// `get_dec_guide_mode` (`Off`, `Auto`, `North`, `South`).
    pub async fn get_dec_guide_mode(&self) -> Result<String, Phd2Error> {
        self.call_as("get_dec_guide_mode", Value::Null).await
    }

    /// `set_dec_guide_mode`.
    pub async fn set_dec_guide_mode(&self, mode: &str) -> Result<(), Phd2Error> {
        unit(self.rpc("set_dec_guide_mode", json!([mode])).await)
    }

    /// `get_search_region`, pixels.
    pub async fn get_search_region(&self) -> Result<u32, Phd2Error> {
        self.call_as("get_search_region", Value::Null).await
    }

    /// `shutdown`: close PHD2.
    pub async fn shutdown(&self) -> Result<(), Phd2Error> {
        unit(
            self.call("shutdown", Value::Null, Duration::from_secs(10))
                .await,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_rounds_to_seconds() {
        let s = Phd2Settle::from(SettleSpec {
            pixels: 1.5,
            time_s: 9.6,
            timeout_s: 60.0,
        });
        assert_eq!(s.time, 10);
        assert_eq!(
            serde_json::to_value(s).unwrap(),
            json!({"pixels":1.5,"time":10,"timeout":60})
        );
    }

    #[test]
    fn equipment_and_calibration_dto() {
        let e: Phd2Equipment = serde_json::from_value(json!({
            "camera": {"name": "Simulator", "connected": true},
            "mount": {"name": "On-camera", "connected": true}
        }))
        .unwrap();
        let dto = e.into_dto(true);
        assert_eq!(dto.camera.unwrap().name, "Simulator");
        assert!(dto.ao.is_none());
        let c: Phd2CalibrationData = serde_json::from_value(
            json!({"xAngle": 1.0, "xRate": 2.0, "xParity": "+", "yAngle": 91.0, "yRate": 2.1, "yParity": "-"}),
        )
        .unwrap();
        let d = c.into_dto(true);
        assert_eq!(d.y_parity.as_deref(), Some("-"));
        assert!(d.declination_deg.is_none());
    }

    #[test]
    fn rpc_response_dto() {
        let r = rpc_response(Err(Phd2Error::Rpc {
            code: 2,
            message: "x".into(),
        }));
        assert_eq!(r.error.unwrap().code, 2);
        let r = rpc_response(Ok(json!(5)));
        assert_eq!(r.result.unwrap().0, json!(5));
    }
}
