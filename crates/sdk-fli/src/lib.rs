// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native Finger Lakes Instrumentation cameras and filter wheels through the `libfli` the
//! user installs. The library is never bundled or downloaded.
//!
//! Cameras and filter wheels each have their own library thread, so a wheel move does not
//! hold up a camera.

mod camera;
mod ffi;
mod hub;
mod wheel;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
    spawn_filter_wheel,
};
use futures::future::BoxFuture;

use crate::camera::{Camera, CameraSession};
use crate::ffi::{Api, DOMAIN_CAMERA, DOMAIN_WHEEL, Sdk};
use crate::hub::{Hub, Loader, Timing};
use crate::wheel::{Wheel, WheelSession};

const BACKEND: &str = "fli";
const CAMERA_PREFIX: &str = "fli:camera:";
const WHEEL_PREFIX: &str = "fli:wheel:";

/// File name of the vendor library on this platform.
///
/// FLI's Windows archive calls the 64-bit build `libfli64.dll`; configure that file or a copy
/// named like this.
pub const LIBRARY: &str = if cfg!(windows) {
    "libfli.dll"
} else if cfg!(target_os = "macos") {
    "libfli.dylib"
} else {
    "libfli.so"
};

/// Provides FLI cameras and filter wheels from one vendor library.
pub struct FliProvider {
    cameras: Arc<DeviceThread<Hub<CameraSession>>>,
    wheels: Arc<DeviceThread<Hub<WheelSession>>>,
    tokens: AtomicU64,
}

impl FliProvider {
    /// Uses an explicit absolute library file. It is not loaded until first use; while it is
    /// missing, discovery reports a `NotSupported` error naming the file.
    pub fn new(library: PathBuf) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid("FLI SDK path must be absolute"));
        }
        let loader = move || {
            let library = library.clone();
            Box::new(move || Ok(Box::new(Sdk::load(&library)?) as Box<dyn Api>)) as Loader
        };
        Self::with_loaders(loader(), loader(), Timing::default())
    }

    fn with_loaders(cameras: Loader, wheels: Loader, timing: Timing) -> DeviceResult<Self> {
        Ok(Self {
            cameras: Arc::new(DeviceThread::spawn("fli-camera", move || {
                Ok(Hub::new(cameras, timing, DOMAIN_CAMERA))
            })?),
            wheels: Arc::new(DeviceThread::spawn("fli-wheel", move || {
                Ok(Hub::new(wheels, timing, DOMAIN_WHEEL))
            })?),
            tokens: AtomicU64::new(0),
        })
    }
}

/// The identity inside a descriptor id of this backend and kind.
fn identity(kind: DeviceKind, descriptor: &DeviceDescriptor) -> Option<&str> {
    if descriptor.backend != BACKEND || descriptor.kind != kind {
        return None;
    }
    let prefix = match kind {
        DeviceKind::Camera | DeviceKind::GuideCamera => CAMERA_PREFIX,
        DeviceKind::FilterWheel => WHEEL_PREFIX,
        _ => return None,
    };
    descriptor
        .id
        .strip_prefix(prefix)
        .filter(|identity| !identity.is_empty())
}

async fn list<S: 'static>(
    thread: &DeviceThread<Hub<S>>,
    kind: DeviceKind,
    prefix: &str,
) -> DeviceResult<Vec<DeviceDescriptor>> {
    Ok(thread
        .call(Hub::discover)
        .await?
        .into_iter()
        .map(|device| {
            let mut descriptor = DeviceDescriptor::new(
                format!("{prefix}{}", device.identity),
                device.model,
                BACKEND,
                kind,
            );
            descriptor.driver_info = "FLI native library".into();
            descriptor
        })
        .collect())
}

impl DeviceProvider for FliProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            match kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    list(&self.cameras, kind, CAMERA_PREFIX).await
                }
                DeviceKind::FilterWheel => list(&self.wheels, kind, WHEEL_PREFIX).await,
                _ => Ok(Vec::new()),
            }
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        identity(descriptor.kind, descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let identity = identity(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid FLI device descriptor"))?
                .to_owned();
            let token = self.tokens.fetch_add(1, Ordering::Relaxed);
            // A missing library is reported here, before a device actor exists.
            Ok(if ctx.kind == DeviceKind::FilterWheel {
                let thread = self.wheels.clone();
                thread.call(|hub| hub.api().map(|_| ())).await?;
                let driver = Wheel {
                    thread,
                    token,
                    identity,
                };
                AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
            } else {
                let thread = self.cameras.clone();
                thread.call(|hub| hub.api().map(|_| ())).await?;
                let driver = Camera {
                    thread,
                    token,
                    identity,
                    clock: ctx.clock.clone(),
                    abort: Arc::new(AtomicBool::new(false)),
                };
                AnyHandle::Camera(spawn_camera(driver, ctx))
            })
        })
    }
}
