// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_ascom_model::DeviceType;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_camera, spawn_dome,
    spawn_filter_wheel, spawn_flat_device, spawn_focuser, spawn_mount, spawn_rotator,
    spawn_safety_monitor, spawn_switch, spawn_weather,
};
use futures::future::BoxFuture;

use crate::camera::Camera;
use crate::driver::Device;
use crate::focus::{FilterWheel, Focuser};
use crate::mount::Mount;
use crate::observatory::{Dome, FlatDevice, Switch};
use crate::remote::Helper;
use crate::rotator::Rotator;
use crate::sensors::{SafetyMonitor, Weather};
use crate::{ComDevice, registered_drivers};

const BACKEND: &str = "ascom";
const PREFIX: &str = "ascom:";

/// Local Windows ASCOM backend.
#[derive(Debug, Default)]
pub struct AscomProvider;

impl AscomProvider {
    /// Open the native setup dialog for a discovered driver on a dedicated apartment.
    pub async fn setup_device(&self, descriptor: &DeviceDescriptor) -> DeviceResult<()> {
        let device = ComDevice::open(prog_id(&descriptor.id)?.to_owned()).await?;
        let result = device.setup_dialog().await;
        let shutdown = device.shutdown().await;
        result.and(shutdown)
    }
}

impl DeviceProvider for AscomProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let Some(device_type) = DeviceType::for_slot(kind) else {
                return Ok(Vec::new());
            };
            let (registrations, no_helper) = tokio::task::spawn_blocking(|| {
                registered_drivers().map(|drivers| (drivers, Helper::installed().err()))
            })
            .await
            .map_err(|error| {
                DeviceError::new(ErrorKind::Internal, error.to_string()).with_source(error)
            })??;
            Ok(registrations
                .into_iter()
                .filter(|driver| driver.device_type == device_type)
                .map(|driver| {
                    let mut descriptor = DeviceDescriptor::new(
                        format!("{PREFIX}{}", driver.prog_id.to_ascii_lowercase()),
                        driver.name,
                        BACKEND,
                        kind,
                    );
                    descriptor.driver_info = match &no_helper {
                        Some(reason) if driver.needs_helper => {
                            format!("{} ({reason})", driver.prog_id)
                        }
                        _ => driver.prog_id,
                    };
                    descriptor.has_setup_dialog = true;
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        Some(format!(
            "{PREFIX}{}",
            prog_id(&descriptor.id).ok()?.to_ascii_lowercase()
        ))
    }

    fn setup_dialog<'a>(
        &'a self,
        descriptor: &'a DeviceDescriptor,
    ) -> BoxFuture<'a, DeviceResult<()>> {
        Box::pin(self.setup_device(descriptor))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        let result = (|| {
            let id = prog_id(&ctx.descriptor.id)?;
            let device_type = DeviceType::for_slot(ctx.kind)
                .ok_or_else(|| DeviceError::not_supported("this ASCOM equipment class"))?;
            let device = Device::new(id.to_owned(), device_type)?;
            match ctx.kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    let camera = Camera::new(device, ctx.clock.clone());
                    Ok(spawn_camera(camera, ctx).into())
                }
                DeviceKind::Mount => {
                    let mount = Mount::new(device, ctx.clock.clone());
                    Ok(spawn_mount(mount, ctx).into())
                }
                DeviceKind::Dome => Ok(spawn_dome(Dome::new(device), ctx).into()),
                DeviceKind::FlatDevice => {
                    Ok(spawn_flat_device(FlatDevice::new(device), ctx).into())
                }
                DeviceKind::Switch => Ok(spawn_switch(Switch(device), ctx).into()),
                DeviceKind::FilterWheel => {
                    Ok(spawn_filter_wheel(FilterWheel::new(device), ctx).into())
                }
                DeviceKind::Focuser => Ok(spawn_focuser(Focuser::new(device), ctx).into()),
                DeviceKind::Rotator => Ok(spawn_rotator(Rotator(device), ctx).into()),
                DeviceKind::Weather => Ok(spawn_weather(Weather::new(device), ctx).into()),
                DeviceKind::SafetyMonitor => {
                    Ok(spawn_safety_monitor(SafetyMonitor(device), ctx).into())
                }
                DeviceKind::Guider => Err(DeviceError::not_supported("this ASCOM equipment class")),
            }
        })();
        Box::pin(std::future::ready(result))
    }
}

fn prog_id(id: &str) -> DeviceResult<&str> {
    id.strip_prefix(PREFIX)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| DeviceError::invalid(format!("invalid ASCOM device ID {id:?}")))
}
