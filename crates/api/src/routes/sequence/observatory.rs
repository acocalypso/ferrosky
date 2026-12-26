// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence adapters for filter wheels, focusers, camera controls and mount tracking.

mod auxiliary;

use super::host::{AppHost, message};
use crate::routes::{camera, filterwheel, focuser, mount};
use ferrosky_app::core::{FilterSelector, FocuserTarget};
use ferrosky_app::jobs::JobSnapshot;
use ferrosky_core::{CancellationToken, kind::DeviceKind};
use ferrosky_equipment::TrackingMode;
use ferrosky_proto::{
    CameraConfigPatch, CoolingRequest, FilterSelectRequest, FocuserMoveRequest, TrackingModeDto,
    TrackingRequest, WarmingRequest,
};
use ferrosky_sequencer::Node;
use serde::Deserialize;

pub(super) fn supports(kind: &str) -> bool {
    auxiliary::supports(kind)
        || matches!(
            kind,
            "camera.coolCamera"
                | "camera.warmCamera"
                | "camera.dewHeater"
                | "camera.setReadoutMode"
                | "camera.setUsbLimit"
                | "filterWheel.switchFilter"
                | "focuser.moveFocuserAbsolute"
                | "focuser.moveFocuserRelative"
                | "mount.tracking"
                | "equipment.connectEquipment"
                | "equipment.disconnectEquipment"
                | "equipment.connectAllEquipment"
                | "equipment.disconnectAllEquipment"
        )
}

enum Operation {
    Cool(CoolingRequest),
    Warm(WarmingRequest),
    Configure(CameraConfigPatch),
    Focus(FocuserTarget),
    Filter(FilterSelector, bool),
    Track(TrackingMode),
    Connect(DeviceKind, Option<String>),
    Disconnect(DeviceKind),
    Rig(bool),
    Auxiliary(auxiliary::Operation),
}

#[derive(Deserialize)]
struct DewHeater {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Readout {
    readout_mode: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsbLimit {
    usb_limit: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Equipment {
    kind: String,
    device_id: Option<String>,
}

fn parse(host: &AppHost, node: &Node) -> Result<Operation, String> {
    match node.kind.as_str() {
        "camera.coolCamera" => host.params(node).map(Operation::Cool),
        "camera.warmCamera" => host.params(node).map(Operation::Warm),
        "camera.dewHeater" => Ok(Operation::Configure(CameraConfigPatch {
            dew_heater_on: Some(host.params::<DewHeater>(node)?.enabled),
            ..CameraConfigPatch::default()
        })),
        "camera.setReadoutMode" => Ok(Operation::Configure(CameraConfigPatch {
            readout_mode: Some(host.params::<Readout>(node)?.readout_mode),
            ..CameraConfigPatch::default()
        })),
        "camera.setUsbLimit" => Ok(Operation::Configure(CameraConfigPatch {
            usb_limit: Some(host.params::<UsbLimit>(node)?.usb_limit),
            ..CameraConfigPatch::default()
        })),
        "focuser.moveFocuserAbsolute" | "focuser.moveFocuserRelative" => {
            let request = host.params::<FocuserMoveRequest>(node)?;
            let target = focuser::move_target(&request).map_err(message)?;
            if matches!(target, FocuserTarget::Absolute(_))
                != (node.kind == "focuser.moveFocuserAbsolute")
            {
                return Err("focuser action must use the matching move type".into());
            }
            Ok(Operation::Focus(target))
        }
        "filterWheel.switchFilter" => {
            if node.params.contains_key("useCurrent") {
                return Err(
                    "useCurrent must be true and cannot be combined with a filter selector".into(),
                );
            }
            let request = host.params::<FilterSelectRequest>(node)?;
            let offset = request.apply_focus_offset.unwrap_or(true);
            let target = filterwheel::filter_target(request).map_err(message)?;
            Ok(Operation::Filter(target, offset))
        }
        "equipment.connectEquipment" | "equipment.disconnectEquipment" => {
            let request = host.params::<Equipment>(node)?;
            let kind = DeviceKind::from_api_path(&request.kind)
                .ok_or_else(|| format!("unknown equipment kind {}", request.kind))?;
            if node.kind == "equipment.connectEquipment" {
                if request
                    .device_id
                    .as_deref()
                    .is_some_and(|id| id.trim().is_empty())
                {
                    return Err("deviceId must not be empty".into());
                }
                Ok(Operation::Connect(kind, request.device_id))
            } else {
                Ok(Operation::Disconnect(kind))
            }
        }
        "equipment.connectAllEquipment" => Ok(Operation::Rig(true)),
        "equipment.disconnectAllEquipment" => Ok(Operation::Rig(false)),
        "mount.tracking" => Ok(Operation::Track(
            match host.params::<TrackingRequest>(node)?.mode {
                TrackingModeDto::Sidereal => TrackingMode::Sidereal,
                TrackingModeDto::Lunar => TrackingMode::Lunar,
                TrackingModeDto::Solar => TrackingMode::Solar,
                TrackingModeDto::King => TrackingMode::King,
                TrackingModeDto::Stopped => TrackingMode::Stopped,
            },
        )),
        _ => auxiliary::parse(host, node).map(Operation::Auxiliary),
    }
}

pub(super) fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    if keeps_filter(node) {
        return Ok(());
    }
    parse(host, node).map(|_| ())
}

fn keeps_filter(node: &Node) -> bool {
    node.kind == "filterWheel.switchFilter"
        && node.params.len() == 1
        && node
            .params
            .get("useCurrent")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
}

pub(super) async fn execute(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if keeps_filter(node) {
        return Ok(());
    }
    let job = submit(host, parse(host, node)?)?;
    host.wait(job, cancel).await
}

fn submit(host: &AppHost, operation: Operation) -> Result<JobSnapshot, String> {
    let core = &host.core;
    match operation {
        Operation::Cool(request) => {
            camera::cooling_job(core, DeviceKind::Camera, &request).map_err(message)
        }
        Operation::Warm(request) => {
            camera::warming_job(core, DeviceKind::Camera, &request).map_err(message)
        }
        Operation::Configure(patch) => {
            let (camera, config) =
                camera::prepare_config(core, DeviceKind::Camera, &patch).map_err(message)?;
            core.equipment_motion_job(
                DeviceKind::Camera,
                "camera.configure",
                move |_| async move { camera.configure(config).await },
            )
            .map_err(|error| error.to_string())
        }
        Operation::Focus(target) => core
            .focuser_move_job(target)
            .map_err(|error| error.to_string()),
        Operation::Filter(target, offset) => core
            .filter_select_job(target, offset)
            .map_err(|error| error.to_string()),
        Operation::Track(mode) => {
            let mount = mount::mount(core).map_err(message)?;
            core.equipment_motion_job(DeviceKind::Mount, "mount.tracking", move |_| async move {
                mount.set_tracking(mode).await
            })
            .map_err(|error| error.to_string())
        }
        Operation::Connect(kind, device) => core
            .connect_job(kind, device)
            .map_err(|error| error.to_string()),
        Operation::Disconnect(kind) => {
            let equipment = core.equipment().clone();
            core.equipment_motion_job(kind, "device.disconnect", move |_| async move {
                equipment.disconnect(kind).await
            })
            .map_err(|error| error.to_string())
        }
        Operation::Rig(connect) => core
            .equipment_profile_job(core.profiles().active(), connect)
            .map_err(|error| error.to_string()),
        Operation::Auxiliary(operation) => auxiliary::submit(core, operation),
    }
}
