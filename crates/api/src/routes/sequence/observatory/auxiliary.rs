// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence commands for the dome, rotator, calibrator and switches.

use super::{AppHost, message};
use crate::routes::aux_devices::{self, DomeMotion};
use ferrosky_app::{CoreHandle, jobs::JobSnapshot};
use ferrosky_core::{
    error::{DeviceError, ErrorKind},
    kind::DeviceKind,
};
use ferrosky_proto::{AngleRequest, AzimuthRequest, BrightnessRequest, LightRequest};
use ferrosky_sequencer::Node;
use serde::Deserialize;

pub(super) fn supports(kind: &str) -> bool {
    matches!(
        kind,
        "dome.openDomeShutter"
            | "dome.closeDomeShutter"
            | "dome.parkDome"
            | "dome.findHomeDome"
            | "dome.slewDomeAzimuth"
            | "rotator.moveRotatorMechanical"
            | "flatDevice.openCover"
            | "flatDevice.closeCover"
            | "flatDevice.toggleLight"
            | "flatDevice.setBrightness"
            | "switch.setSwitchValue"
    )
}

pub(super) enum Operation {
    Dome(DomeMotion),
    Rotate(AngleRequest),
    Cover(bool),
    Light(bool),
    Brightness(u32),
    Switch(Channel),
}

#[derive(Deserialize)]
pub(super) struct Channel {
    channel: String,
    value: f64,
}

pub(super) fn parse(host: &AppHost, node: &Node) -> Result<Operation, String> {
    match node.kind.as_str() {
        "dome.openDomeShutter" => Ok(Operation::Dome(DomeMotion::Open)),
        "dome.closeDomeShutter" => Ok(Operation::Dome(DomeMotion::Close)),
        "dome.parkDome" => Ok(Operation::Dome(DomeMotion::Park)),
        "dome.findHomeDome" => Ok(Operation::Dome(DomeMotion::Home)),
        "dome.slewDomeAzimuth" => {
            let request = host.params::<AzimuthRequest>(node)?;
            validate_bearing(request.azimuth_deg)?;
            Ok(Operation::Dome(DomeMotion::Slew(request.azimuth_deg)))
        }
        "rotator.moveRotatorMechanical" => {
            let request = host.params::<AngleRequest>(node)?;
            validate_bearing(request.angle_deg)?;
            Ok(Operation::Rotate(request))
        }
        "flatDevice.openCover" => Ok(Operation::Cover(true)),
        "flatDevice.closeCover" => Ok(Operation::Cover(false)),
        "flatDevice.toggleLight" => {
            Ok(Operation::Light(host.params::<LightRequest>(node)?.enabled))
        }
        "flatDevice.setBrightness" => Ok(Operation::Brightness(
            host.params::<BrightnessRequest>(node)?.brightness,
        )),
        "switch.setSwitchValue" => {
            let request = host.params::<Channel>(node)?;
            if request.channel.trim().is_empty() || !request.value.is_finite() {
                return Err("switch requires a nonempty channel and a finite value".into());
            }
            Ok(Operation::Switch(request))
        }
        _ => Err(format!("unknown observatory sequence action {}", node.kind)),
    }
}

pub(super) fn submit(core: &CoreHandle, operation: Operation) -> Result<JobSnapshot, String> {
    match operation {
        Operation::Dome(motion) => aux_devices::dome_job(core, motion).map_err(message),
        Operation::Rotate(angle) => {
            aux_devices::rotator_mechanical_job(core, angle).map_err(message)
        }
        Operation::Cover(open) => aux_devices::cover_job(core, open).map_err(message),
        Operation::Light(enabled) => {
            let handle = aux_devices::flat_device(core).map_err(message)?;
            let supported = handle
                .state()
                .capabilities
                .is_some_and(|caps| caps.can_set_light);
            core.equipment_motion_job(
                DeviceKind::FlatDevice,
                "flat-device.light",
                move |_| async move {
                    if !supported {
                        return Err(DeviceError::new(
                            ErrorKind::NotSupported,
                            "calibrator power is unsupported",
                        )
                        .with_reason("flat-device-power-unsupported"));
                    }
                    handle.set_light(enabled).await
                },
            )
            .map_err(|error| error.to_string())
        }
        Operation::Brightness(brightness) => {
            let handle = aux_devices::flat_device(core).map_err(message)?;
            core.equipment_motion_job(
                DeviceKind::FlatDevice,
                "flat-device.brightness",
                move |_| async move { handle.set_brightness(brightness).await },
            )
            .map_err(|error| error.to_string())
        }
        Operation::Switch(request) => {
            let handle = aux_devices::switch(core).map_err(message)?;
            core.equipment_motion_job(
                DeviceKind::Switch,
                "switch.set-channel",
                move |_| async move { handle.set_channel(&request.channel, request.value).await },
            )
            .map_err(|error| error.to_string())
        }
    }
}

fn validate_bearing(value: f64) -> Result<(), String> {
    if (0.0..360.0).contains(&value) {
        Ok(())
    } else {
        Err("angle must be in [0, 360) degrees".into())
    }
}
