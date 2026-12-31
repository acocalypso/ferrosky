// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `DeviceProvider` for the `sim` backend.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_camera, spawn_dome,
    spawn_filter_wheel, spawn_flat_device, spawn_focuser, spawn_mount, spawn_rotator,
    spawn_safety_monitor, spawn_switch, spawn_weather,
};
use futures::future::BoxFuture;

use crate::auxiliary::{
    SimDome, SimFlatDevice, SimRotator, SimSafetyMonitor, SimSwitch, SimWeather,
};
use crate::camera::SimCamera;
use crate::config::SimConfig;
use crate::filterwheel::SimFilterWheel;
use crate::focuser::SimFocuser;
use crate::mount::SimMount;
use crate::world::SimWorld;

/// Backend key.
pub const BACKEND: &str = "sim";
/// Main camera ID.
pub const CAMERA_ID: &str = "sim:camera";
/// Guide camera ID.
pub const GUIDE_CAMERA_ID: &str = "sim:guide-camera";
/// Mount ID.
pub const MOUNT_ID: &str = "sim:mount";
/// Focuser ID.
pub const FOCUSER_ID: &str = "sim:focuser";
/// Filter wheel ID.
pub const FILTER_WHEEL_ID: &str = "sim:filter-wheel";
/// Rotator ID.
pub const ROTATOR_ID: &str = "sim:rotator";
/// Dome ID.
pub const DOME_ID: &str = "sim:dome";
/// Flat-device ID.
pub const FLAT_DEVICE_ID: &str = "sim:flat-device";
/// Switch-bank ID.
pub const SWITCH_ID: &str = "sim:switch";
/// Weather station ID.
pub const WEATHER_ID: &str = "sim:weather";
/// Safety monitor ID.
pub const SAFETY_MONITOR_ID: &str = "sim:safety-monitor";

/// Provider of the simulated devices; all share one [`SimWorld`].
pub struct SimProvider {
    world: Arc<SimWorld>,
    unsafe_flag_file: Option<std::path::PathBuf>,
    rotator: SimRotator,
    dome: SimDome,
    flat_device: SimFlatDevice,
    switch: SimSwitch,
}

impl SimProvider {
    /// Provider with the given configuration.
    #[must_use]
    pub fn new(cfg: SimConfig) -> Self {
        let dome = SimDome::new(cfg.dome.roll_off_roof);
        Self {
            unsafe_flag_file: cfg.safety.unsafe_flag_file.clone(),
            world: Arc::new(SimWorld::new(cfg)),
            rotator: SimRotator::default(),
            dome,
            flat_device: SimFlatDevice::default(),
            switch: SimSwitch::default(),
        }
    }

    /// The shared world (for tests and tools that want to inspect or steer the simulation).
    #[must_use]
    pub fn world(&self) -> &Arc<SimWorld> {
        &self.world
    }

    fn descriptor(id: &str, name: &str, description: &str, kind: DeviceKind) -> DeviceDescriptor {
        let mut d = DeviceDescriptor::new(id, name, BACKEND, kind);
        d.description = description.into();
        d.driver_info = "Ferrosky device simulator".into();
        d.driver_version = env!("CARGO_PKG_VERSION").into();
        d
    }
}

impl Default for SimProvider {
    fn default() -> Self {
        Self::new(SimConfig::default())
    }
}

impl DeviceProvider for SimProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        let d = match kind {
            DeviceKind::Camera => Some(Self::descriptor(
                CAMERA_ID,
                "Simulator Camera",
                "Simulated cooled CMOS camera with a synthetic star field",
                kind,
            )),
            DeviceKind::GuideCamera => Some(Self::descriptor(
                GUIDE_CAMERA_ID,
                "Simulator Guide Camera",
                "Simulated guide camera",
                kind,
            )),
            DeviceKind::Mount => {
                let mut mount = Self::descriptor(
                    MOUNT_ID,
                    "Simulator Mount",
                    "Simulated German equatorial mount",
                    kind,
                );
                mount.read_only = self.world.cfg.mount.read_only;
                Some(mount)
            }
            DeviceKind::Focuser => Some(Self::descriptor(
                FOCUSER_ID,
                "Simulator Focuser",
                "Simulated absolute focuser",
                kind,
            )),
            DeviceKind::FilterWheel => Some(Self::descriptor(
                FILTER_WHEEL_ID,
                "Simulator Filter Wheel",
                "Simulated filter wheel",
                kind,
            )),
            DeviceKind::Rotator => Some(Self::descriptor(
                ROTATOR_ID,
                "Simulator Rotator",
                "Simulated camera rotator",
                kind,
            )),
            DeviceKind::Dome => Some(Self::descriptor(
                DOME_ID,
                "Simulator Dome",
                "Simulated dome with a shutter",
                kind,
            )),
            DeviceKind::FlatDevice => Some(Self::descriptor(
                FLAT_DEVICE_ID,
                "Simulator Flat Device",
                "Simulated cover and flat light",
                kind,
            )),
            DeviceKind::Switch => Some(Self::descriptor(
                SWITCH_ID,
                "Simulator Switch",
                "Simulated accessory switch bank",
                kind,
            )),
            DeviceKind::Weather => Some(Self::descriptor(
                WEATHER_ID,
                "Simulator Weather",
                "Simulated local weather station",
                kind,
            )),
            DeviceKind::SafetyMonitor => Some(Self::descriptor(
                SAFETY_MONITOR_ID,
                "Simulator Safety Monitor",
                "Simulated observatory safety monitor",
                kind,
            )),
            DeviceKind::Guider => None,
        };
        Box::pin(async move { Ok(d.into_iter().collect()) })
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        let world = self.world.clone();
        Box::pin(async move {
            let id = ctx.descriptor.id.clone();
            let handle: AnyHandle = match id.as_str() {
                CAMERA_ID => spawn_camera(
                    SimCamera::new(world, false)
                        .with_clock(ctx.clock.clone())
                        .with_panel(self.flat_device.clone()),
                    ctx,
                )
                .into(),
                GUIDE_CAMERA_ID => spawn_camera(
                    SimCamera::new(world, true).with_clock(ctx.clock.clone()),
                    ctx,
                )
                .into(),
                MOUNT_ID => spawn_mount(SimMount::new(world), ctx).into(),
                FOCUSER_ID => spawn_focuser(SimFocuser::new(world), ctx).into(),
                FILTER_WHEEL_ID => spawn_filter_wheel(SimFilterWheel::new(world), ctx).into(),
                ROTATOR_ID => spawn_rotator(self.rotator.clone(), ctx).into(),
                DOME_ID => spawn_dome(self.dome.clone(), ctx).into(),
                FLAT_DEVICE_ID => spawn_flat_device(self.flat_device.clone(), ctx).into(),
                SWITCH_ID => spawn_switch(self.switch.clone(), ctx).into(),
                WEATHER_ID => spawn_weather(SimWeather, ctx).into(),
                SAFETY_MONITOR_ID => {
                    spawn_safety_monitor(SimSafetyMonitor::new(self.unsafe_flag_file.clone()), ctx)
                        .into()
                }
                other => {
                    return Err(DeviceError::new(
                        ErrorKind::NotFound,
                        format!("unknown simulator device {other}"),
                    ));
                }
            };
            Ok(handle)
        })
    }
}
