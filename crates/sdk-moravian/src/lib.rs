// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/MoravianCameraProvider.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/MoravianFilterWheelProvider.cs

//! Native Moravian Instruments cameras and their integrated filter wheels through the camera
//! driver libraries the user installs. The libraries are never bundled or downloaded.
//!
//! The ABI is that of the vendor's Windows drivers `cxusb.dll`, `gxusb.dll` and `gxeth.dll`.
//! The libraries are not documented as thread-safe, so all calls into one library run on one
//! thread; a camera and its filter wheel share one instance.

mod camera;
mod ffi;
mod hub;
mod wheel;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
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

const BACKEND: &str = "moravian";
const CAMERA_PREFIX: &str = "moravian:camera:";
const WHEEL_PREFIX: &str = "moravian:filter-wheel:";

/// The camera families, each with its own driver library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Cx series on USB.
    CxUsb,
    /// Gx series on USB.
    GxUsb,
    /// Gx series behind the Ethernet adapter.
    GxEth,
}

impl Variant {
    /// File name of this family's driver library.
    #[must_use]
    pub fn library(self) -> &'static str {
        match self {
            Self::CxUsb => "cxusb.dll",
            Self::GxUsb => "gxusb.dll",
            Self::GxEth => "gxeth.dll",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::CxUsb => "cx",
            Self::GxUsb => "gx",
            Self::GxEth => "eth",
        }
    }

    /// Whether the host has to time the exposures.
    pub(crate) fn host_timed(self) -> bool {
        self == Self::GxUsb
    }
}

/// What to load.
#[derive(Clone, Debug)]
pub struct MoravianConfig {
    /// Directory of the vendor libraries; absolute.
    pub sdk_dir: PathBuf,
    /// Address of the Gx Ethernet adapter. Without it `gxeth.dll` is never loaded, so nothing
    /// looks for cameras on the network. The library has no call that takes an address: it
    /// must also be entered in the vendor's own driver configuration.
    pub ethernet_address: Option<String>,
}

struct Library {
    variant: Variant,
    thread: Arc<DeviceThread<Hub>>,
}

/// Provides Moravian cameras and integrated filter wheels.
pub struct MoravianProvider {
    libraries: Vec<Library>,
    ethernet_address: Option<String>,
    tokens: AtomicU64,
}

impl MoravianProvider {
    /// Uses the libraries in an absolute directory. Nothing is loaded until first use.
    pub fn new(config: MoravianConfig) -> DeviceResult<Self> {
        if !config.sdk_dir.is_absolute() {
            return Err(DeviceError::invalid(
                "Moravian SDK directory must be absolute",
            ));
        }
        if config
            .ethernet_address
            .as_deref()
            .is_some_and(|address| address.trim().is_empty())
        {
            return Err(DeviceError::invalid("Moravian Ethernet address is empty"));
        }
        let directory = config.sdk_dir;
        Self::with_loaders(
            config.ethernet_address,
            |variant| {
                let path = directory.join(variant.library());
                Box::new(move || Ok(Box::new(Sdk::load(&path, variant)?) as Box<dyn Api>))
            },
            Timing::default(),
        )
    }

    fn with_loaders(
        ethernet_address: Option<String>,
        mut loader: impl FnMut(Variant) -> Loader,
        timing: Timing,
    ) -> DeviceResult<Self> {
        let ethernet = ethernet_address.as_ref().map(|_| Variant::GxEth);
        let libraries = [Variant::CxUsb, Variant::GxUsb]
            .into_iter()
            .chain(ethernet)
            .map(|variant| {
                let load = loader(variant);
                let name = format!("moravian-{}", variant.tag());
                Ok(Library {
                    variant,
                    thread: Arc::new(DeviceThread::spawn(&name, move || {
                        Ok(Hub::new(variant, load, timing))
                    })?),
                })
            })
            .collect::<DeviceResult<_>>()?;
        Ok(Self {
            libraries,
            ethernet_address,
            tokens: AtomicU64::new(0),
        })
    }

    /// Cameras of every library that loads. Fails only when none does.
    async fn list(&self, kind: DeviceKind) -> DeviceResult<Vec<DeviceDescriptor>> {
        let wheels = kind == DeviceKind::FilterWheel;
        let mut descriptors = Vec::new();
        let mut missing = Vec::new();
        for library in &self.libraries {
            let found = match library.thread.call(Hub::cameras).await {
                Ok(found) => found,
                Err(error) => {
                    if error.kind != ErrorKind::NotSupported {
                        tracing::warn!(%error, "Moravian discovery failed");
                    }
                    missing.push(error);
                    continue;
                }
            };
            for camera in found {
                if wheels && !camera.has_wheel {
                    continue;
                }
                let (prefix, name) = if wheels {
                    (WHEEL_PREFIX, format!("{} filter wheel", camera.name))
                } else {
                    (CAMERA_PREFIX, camera.name)
                };
                let id = format!("{prefix}{}:{}", library.variant.tag(), camera.identity);
                let mut descriptor = DeviceDescriptor::new(id, name, BACKEND, kind);
                descriptor.driver_info = match (&self.ethernet_address, library.variant) {
                    (Some(address), Variant::GxEth) => {
                        format!("Moravian native driver, Ethernet adapter {address}")
                    }
                    _ => "Moravian native driver".into(),
                };
                descriptors.push(descriptor);
            }
        }
        if missing.len() == self.libraries.len() {
            let message = missing
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            let kind = missing
                .first()
                .map_or(ErrorKind::Driver, |error| error.kind);
            return Err(DeviceError::new(kind, message));
        }
        Ok(descriptors)
    }

    /// The library and serial number a descriptor names.
    fn target<'a>(
        &self,
        kind: DeviceKind,
        descriptor: &'a DeviceDescriptor,
    ) -> Option<(&Library, &'a str)> {
        if descriptor.backend != BACKEND || descriptor.kind != kind {
            return None;
        }
        let prefix = match kind {
            DeviceKind::Camera | DeviceKind::GuideCamera => CAMERA_PREFIX,
            DeviceKind::FilterWheel => WHEEL_PREFIX,
            _ => return None,
        };
        let (tag, identity) = descriptor.id.strip_prefix(prefix)?.split_once(':')?;
        let library = self.libraries.iter().find(|l| l.variant.tag() == tag)?;
        (!identity.is_empty()).then_some((library, identity))
    }
}

impl DeviceProvider for MoravianProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            match kind {
                DeviceKind::Camera | DeviceKind::GuideCamera | DeviceKind::FilterWheel => {
                    self.list(kind).await
                }
                _ => Ok(Vec::new()),
            }
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        self.target(descriptor.kind, descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let (library, identity) = self
                .target(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid Moravian device descriptor"))?;
            let (thread, identity) = (library.thread.clone(), identity.to_owned());
            // A missing library is reported here, before a device actor exists.
            thread.call(|hub| hub.api().map(|_| ())).await?;
            let token = self.tokens.fetch_add(1, Ordering::Relaxed);
            Ok(if ctx.kind == DeviceKind::FilterWheel {
                let driver = Wheel {
                    thread,
                    token,
                    identity,
                };
                AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
            } else {
                let driver = Camera {
                    thread,
                    token,
                    identity,
                    clock: ctx.clock.clone(),
                };
                AnyHandle::Camera(spawn_camera(driver, ctx))
            })
        })
    }
}
