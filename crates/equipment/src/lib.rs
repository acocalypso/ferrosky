// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Equipment: driver traits, device actors, handles, providers and the device manager.
//!
//! Every connected device is an actor ([`actor`]) that owns its driver ([`traits`]) and is
//! the only code that touches it. Callers talk to it through type-erased, cloneable handles
//! ([`handle`]) and read published snapshots ([`state`]). Backends plug in through
//! [`provider::DeviceProvider`]; [`manager::DeviceManager`] owns one slot per device kind.

#![allow(
    clippy::needless_pass_by_value,
    clippy::struct_excessive_bools,
    clippy::many_single_char_names
)]

pub mod actor;
pub mod claims;
pub mod descriptor;
pub mod device_thread;
pub mod event;
pub mod explain;
pub mod handle;
pub mod manager;
pub mod properties;
pub mod provider;
pub mod remote;
pub mod state;
pub mod traits;
mod video;

pub use actor::{
    ActorCtx, J2000Fn, PointingModel, default_to_j2000, spawn_camera, spawn_dome,
    spawn_filter_wheel, spawn_flat_device, spawn_focuser, spawn_mount, spawn_rotator,
    spawn_safety_monitor, spawn_switch, spawn_weather,
};
pub use descriptor::{DeviceDescriptor, DeviceSummary, DisconnectReason};
pub use device_thread::DeviceThread;
pub use event::{EquipmentEvent, FilterSlot, SlewTarget};
pub use handle::{
    AnyHandle, CameraHandle, DomeHandle, FilterWheelHandle, FlatDeviceHandle, FocuserHandle,
    MountHandle, RotatorHandle, SafetyMonitorHandle, SwitchHandle, WeatherHandle,
};
pub use manager::{DetachedDevice, DeviceManager, ManagerConfig};
pub use properties::{DeviceProperty, PropertyType};
pub use provider::DeviceProvider;
pub use state::*;
pub use traits::camera::{
    CameraConfig, CameraDriver, ExposureRequest, FrameSink, ImageRules, StreamRequest, SubFrame,
};
pub use traits::dome::DomeDriver;
pub use traits::filterwheel::FilterWheelDriver;
pub use traits::flat_device::FlatDeviceDriver;
pub use traits::focuser::FocuserDriver;
pub use traits::mount::{GuideDirection, MountAxis, MountDriver, MountStopper};
pub use traits::rotator::RotatorDriver;
pub use traits::safety_monitor::SafetyMonitorDriver;
pub use traits::switch::SwitchDriver;
pub use traits::weather::WeatherDriver;
pub use video::VideoFrames;
