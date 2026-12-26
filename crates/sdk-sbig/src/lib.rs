// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/SBIGSDK/SBIGCameraProvider.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/SBIGSDK/SBIGFilterWheelProvider.cs

//! Native SBIG USB cameras and their filter wheels through the SBIG Universal Driver the user
//! installs. The library is never bundled or downloaded.
//!
//! The driver is process-wide with one current instance, so all calls run on one thread, and a
//! camera and its filter wheel share one open device.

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

use crate::camera::Camera;
use crate::ffi::{Api, Sdk};
use crate::hub::{Hub, Loader, Timing};
use crate::wheel::Wheel;

const BACKEND: &str = "sbig";
const CAMERA_PREFIX: &str = "sbig:camera:";
const WHEEL_PREFIX: &str = "sbig:filter-wheel:";

/// File name of the universal driver on this platform. On macOS it is the binary inside
/// `SBIGUDrv.framework`.
pub const LIBRARY: &str = if cfg!(windows) {
    "SBIGUDrv.dll"
} else if cfg!(target_os = "macos") {
    "SBIGUDrv"
} else {
    "libsbigudrv.so"
};

/// Provides SBIG cameras and filter wheels from the universal driver.
pub struct SbigProvider {
    thread: Arc<DeviceThread<Hub>>,
    timing: Timing,
    tokens: AtomicU64,
}

impl SbigProvider {
    /// Uses an explicit absolute library file. It is not loaded until first use; while it is
    /// missing, discovery reports a `NotSupported` error naming the file.
    ///
    /// Create one provider per process: the driver's state is process-wide.
    pub fn new(library: PathBuf) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid("SBIG driver path must be absolute"));
        }
        Self::with_loader(
            Box::new(move || Ok(Box::new(Sdk::load(&library)?) as Box<dyn Api>)),
            Timing::default(),
        )
    }

    fn with_loader(load: Loader, timing: Timing) -> DeviceResult<Self> {
        Ok(Self {
            thread: Arc::new(DeviceThread::spawn("sbig", move || {
                Ok(Hub::new(load, timing))
            })?),
            timing,
            tokens: AtomicU64::new(0),
        })
    }
}

/// The serial number inside a descriptor id of this backend and kind.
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

impl DeviceProvider for SbigProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let (found, prefix, suffix) = match kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    (self.thread.call(Hub::cameras).await?, CAMERA_PREFIX, "")
                }
                DeviceKind::FilterWheel => (
                    self.thread.call(Hub::wheels).await?,
                    WHEEL_PREFIX,
                    " filter wheel",
                ),
                _ => return Ok(Vec::new()),
            };
            Ok(found
                .into_iter()
                .map(|device| {
                    let mut descriptor = DeviceDescriptor::new(
                        format!("{prefix}{}", device.identity),
                        format!("{}{suffix}", device.name),
                        BACKEND,
                        kind,
                    );
                    descriptor.driver_info = "SBIG Universal Driver".into();
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        identity(descriptor.kind, descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let identity = identity(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid SBIG device descriptor"))?
                .to_owned();
            // A missing library is reported here, before a device actor exists.
            self.thread.call(|hub| hub.api().map(|_| ())).await?;
            let token = self.tokens.fetch_add(1, Ordering::Relaxed);
            let thread = self.thread.clone();
            Ok(if ctx.kind == DeviceKind::FilterWheel {
                let driver = Wheel {
                    thread,
                    token,
                    identity,
                    timing: self.timing,
                };
                AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
            } else {
                let driver = Camera {
                    thread,
                    token,
                    identity,
                    clock: ctx.clock.clone(),
                    cancel: Arc::new(AtomicBool::new(false)),
                };
                AnyHandle::Camera(spawn_camera(driver, ctx))
            })
        })
    }
}
