// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native Atik cameras, their internal filter wheels and EFW filter wheels through the vendor
//! library the user installs. The library is never bundled or downloaded.
//!
//! The vendor service hands one handle per camera, which the camera and its internal filter
//! wheel share. All calls therefore run on one library thread.

mod camera;
mod ffi;
mod hub;
mod wheel;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
    spawn_filter_wheel,
};
use futures::future::BoxFuture;

use crate::camera::Camera;
use crate::ffi::{Api, Sdk};
use crate::hub::{Hub, Loader, Timing, WheelRef};
use crate::wheel::Wheel;

const BACKEND: &str = "atik";
const CAMERA_PREFIX: &str = "atik:camera:";
const EFW_PREFIX: &str = "atik:efw:";
const INTERNAL_PREFIX: &str = "atik:ifw:";

/// File name of the vendor library on this platform.
///
/// On Windows the SDK's `Atik.Core.dll` and `libiomp5md.dll` belong in the same directory.
pub const LIBRARY: &str = if cfg!(windows) {
    "AtikCameras.dll"
} else if cfg!(target_os = "macos") {
    "libatikcameras.dylib"
} else {
    "libatikcameras.so"
};

/// Provides Atik cameras and filter wheels from one vendor library.
pub struct AtikProvider {
    thread: Arc<DeviceThread<Hub>>,
    tokens: AtomicU64,
}

impl AtikProvider {
    /// Uses an explicit absolute library file. It is not loaded until first use; while it is
    /// missing, discovery reports a `NotSupported` error naming the file.
    pub fn new(library: PathBuf) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid("Atik SDK path must be absolute"));
        }
        Self::with_loader(
            Box::new(move || Ok(Box::new(Sdk::load(&library)?) as Box<dyn Api>)),
            Timing::default(),
        )
    }

    fn with_loader(load: Loader, timing: Timing) -> DeviceResult<Self> {
        Ok(Self {
            thread: Arc::new(DeviceThread::spawn("atik", move || {
                Ok(Hub::new(load, timing))
            })?),
            tokens: AtomicU64::new(0),
        })
    }
}

/// What a descriptor names.
enum Target {
    Camera(String),
    Wheel(WheelRef),
}

fn target(kind: DeviceKind, descriptor: &DeviceDescriptor) -> Option<Target> {
    if descriptor.backend != BACKEND || descriptor.kind != kind {
        return None;
    }
    let part = |prefix| {
        descriptor
            .id
            .strip_prefix(prefix)
            .filter(|identity| !identity.is_empty())
            .map(str::to_owned)
    };
    match kind {
        DeviceKind::Camera | DeviceKind::GuideCamera => part(CAMERA_PREFIX).map(Target::Camera),
        DeviceKind::FilterWheel => part(EFW_PREFIX)
            .map(|id| Target::Wheel(WheelRef::Efw(id)))
            .or_else(|| part(INTERNAL_PREFIX).map(|id| Target::Wheel(WheelRef::Internal(id)))),
        _ => None,
    }
}

impl DeviceProvider for AtikProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let found = match kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => self
                    .thread
                    .call(Hub::cameras)
                    .await?
                    .into_iter()
                    .map(|c| (format!("{CAMERA_PREFIX}{}", c.identity), c.name))
                    .collect::<Vec<_>>(),
                DeviceKind::FilterWheel => self
                    .thread
                    .call(Hub::wheels)
                    .await?
                    .into_iter()
                    .map(|(wheel, name)| {
                        let id = match wheel {
                            WheelRef::Efw(id) => format!("{EFW_PREFIX}{id}"),
                            WheelRef::Internal(id) => format!("{INTERNAL_PREFIX}{id}"),
                        };
                        (id, name)
                    })
                    .collect(),
                _ => return Ok(Vec::new()),
            };
            Ok(found
                .into_iter()
                .map(|(id, name)| {
                    let mut descriptor = DeviceDescriptor::new(id, name, BACKEND, kind);
                    descriptor.driver_info = "Atik native SDK".into();
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        target(descriptor.kind, descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let target = target(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid Atik device descriptor"))?;
            // A missing library is reported here, before a device actor exists.
            self.thread.call(|hub| hub.api().map(|_| ())).await?;
            let token = self.tokens.fetch_add(1, Ordering::Relaxed);
            let thread = self.thread.clone();
            Ok(match target {
                Target::Camera(identity) => {
                    let driver = Camera {
                        thread,
                        token,
                        identity,
                        clock: ctx.clock.clone(),
                    };
                    AnyHandle::Camera(spawn_camera(driver, ctx))
                }
                Target::Wheel(wheel) => {
                    let driver = Wheel {
                        thread,
                        token,
                        target: wheel,
                    };
                    AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
                }
            })
        })
    }
}
