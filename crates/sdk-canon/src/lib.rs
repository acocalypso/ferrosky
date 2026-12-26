// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/EDSDK/EDSDKLocal.cs

//! Canon EOS cameras on Windows through the EDSDK the user obtained from Canon. The library is
//! never bundled or downloaded. RAW files are decoded from memory with `LibRaw`
//! (`ferrosky-raw`).
//!
//! The EDSDK belongs to one thread with a message loop, so all cameras share one pumped device
//! thread. On other platforms the provider finds no cameras; `ferrosky-dev-gphoto` serves them
//! there.

mod camera;
mod ffi;
mod hub;
mod session;
mod tables;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
};
use ferrosky_raw::RawDecoder;
use futures::future::BoxFuture;

use crate::camera::{Camera, call};
use crate::ffi::{Api, Sdk};
use crate::hub::{Hub, LoadDecoder, Loader};
use crate::session::{Decode, Timing};

/// Backend key.
pub const BACKEND: &str = "canon";
/// File name of the EDSDK.
pub const LIBRARY: &str = "EDSDK.dll";
const PREFIX: &str = "canon:camera:";
/// How often the library may deliver events and an open shutter is checked.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);

/// Provides Canon EOS cameras through the EDSDK.
pub struct CanonProvider {
    thread: Arc<DeviceThread<Hub>>,
    timing: Timing,
    tokens: AtomicU64,
    /// The EDSDK is used on Windows only.
    available: bool,
}

impl CanonProvider {
    /// Uses an explicit absolute path of the 64-bit `EDSDK.dll`, and `LibRaw` from
    /// `raw_library`. Neither is loaded before its first use. While the EDSDK is missing,
    /// discovery reports a `NotSupported` error naming the file.
    ///
    /// Create one provider per process: the library's state is process-wide.
    pub fn new(library: PathBuf, raw_library: Option<PathBuf>) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid(
                "the path of the Canon library must be absolute",
            ));
        }
        let mut provider = Self::with_loaders(
            Box::new(move || Ok(Box::new(Sdk::load(&library)?) as Box<dyn Api>)),
            Box::new(move || {
                let decoder = RawDecoder::load(raw_library.as_deref())?;
                let decode: Decode = Arc::new(move |bytes, pool| decoder.decode(bytes, pool));
                Ok(decode)
            }),
            Timing::default(),
        )?;
        provider.available = cfg!(windows);
        Ok(provider)
    }

    fn with_loaders(load: Loader, load_decoder: LoadDecoder, timing: Timing) -> DeviceResult<Self> {
        let thread = DeviceThread::spawn_pumped(
            BACKEND,
            PUMP_INTERVAL,
            move || Ok(Hub::new(load, load_decoder, timing)),
            Hub::poll,
        )?;
        Ok(Self {
            thread: Arc::new(thread),
            timing,
            tokens: AtomicU64::new(0),
            available: true,
        })
    }
}

fn camera_kind(kind: DeviceKind) -> bool {
    matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera)
}

/// The serial number inside a descriptor of this backend.
fn identity(descriptor: &DeviceDescriptor) -> Option<&str> {
    if descriptor.backend != BACKEND || !camera_kind(descriptor.kind) {
        return None;
    }
    descriptor
        .id
        .strip_prefix(PREFIX)
        .filter(|identity| !identity.is_empty())
}

impl DeviceProvider for CanonProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !camera_kind(kind) || !self.available {
                return Ok(Vec::new());
            }
            let found = call(&self.thread, self.timing.call, Hub::cameras).await?;
            Ok(found
                .into_iter()
                .map(|camera| {
                    let mut descriptor = DeviceDescriptor::new(
                        format!("{PREFIX}{}", camera.identity),
                        camera.name,
                        BACKEND,
                        kind,
                    );
                    descriptor.description = "DSLR or mirrorless camera (USB)".into();
                    descriptor.driver_info = "Canon EDSDK".into();
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        identity(descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let identity = identity(&ctx.descriptor)
                .filter(|_| camera_kind(ctx.kind))
                .ok_or_else(|| DeviceError::invalid("invalid Canon camera descriptor"))?
                .to_owned();
            if !self.available {
                return Err(DeviceError::not_supported(
                    "the Canon EDSDK on this operating system",
                ));
            }
            // A missing library is reported here, before a device actor exists.
            call(&self.thread, self.timing.call, Hub::ensure_loaded).await?;
            let camera = Camera::new(
                self.thread.clone(),
                self.tokens.fetch_add(1, Ordering::Relaxed),
                identity,
                ctx.clock.clone(),
                self.timing,
            );
            Ok(AnyHandle::Camera(spawn_camera(camera, ctx)))
        })
    }
}
