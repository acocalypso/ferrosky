// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The provider that the daemon registers instead of the vendor's own.

use std::path::PathBuf;
use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_camera, spawn_filter_wheel,
    spawn_focuser,
};
use futures::future::BoxFuture;

use crate::drivers::{RemoteCamera, RemoteDevice, RemoteFilterWheel, RemoteFocuser};
use crate::host::{Host, Isolation};
use crate::link::mismatch;
use crate::wire::{Answer, Ask};

/// A vendor library that runs in a helper.
#[derive(Clone, Debug)]
pub struct VendorLibrary {
    /// File or directory of the library. A helper only starts when it exists.
    pub path: PathBuf,
    /// The kinds of devices it serves.
    pub kinds: &'static [DeviceKind],
    /// What [`serve`](crate::serve) in the helper makes the provider from.
    pub config: serde_json::Value,
}

/// Offers the devices of a vendor library that runs in a helper process.
pub struct IsolatedProvider {
    /// The vendor's provider in this process, for what needs no library.
    direct: Arc<dyn DeviceProvider>,
    path: PathBuf,
    kinds: &'static [DeviceKind],
    host: Arc<Host>,
}

impl IsolatedProvider {
    /// Run `library` in a helper. `direct` is the same provider in this process. It must not load
    /// the library before a search or an open; it answers the questions that need no library.
    pub fn new(
        direct: Arc<dyn DeviceProvider>,
        library: VendorLibrary,
        isolation: Isolation,
    ) -> Self {
        let vendor = direct.backend().to_owned();
        Self {
            direct,
            path: library.path,
            kinds: library.kinds,
            host: Arc::new(Host::new(vendor, library.config, isolation)),
        }
    }

    async fn installed(&self) -> bool {
        tokio::fs::try_exists(&self.path).await.unwrap_or(false)
    }
}

impl DeviceProvider for IsolatedProvider {
    fn backend(&self) -> &str {
        self.direct.backend()
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !self.kinds.contains(&kind) {
                return Ok(Vec::new());
            }
            if !self.installed().await {
                // Without a library there is nothing to load, and this names the problem.
                return self.direct.discover(kind).await;
            }
            let lease = self.host.lease().await?;
            let search = lease.ask(Ask::Discover(kind), "the search", self.host.limits().slow);
            match search.await? {
                Answer::Devices(devices) => Ok(devices),
                _ => Err(mismatch()),
            }
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        self.direct.claim_key(descriptor)
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        self.direct.resolve(kind, id)
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if !self.installed().await {
                return self.direct.open(ctx).await;
            }
            let lease = self.host.lease().await?;
            let mut descriptor = ctx.descriptor.clone();
            descriptor.kind = ctx.kind;
            let device = RemoteDevice::open(lease, descriptor, *self.host.limits()).await?;
            Ok(match ctx.kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    let camera = RemoteCamera::new(device, ctx.clock.clone());
                    AnyHandle::Camera(spawn_camera(camera, ctx))
                }
                DeviceKind::FilterWheel => {
                    AnyHandle::FilterWheel(spawn_filter_wheel(RemoteFilterWheel(device), ctx))
                }
                DeviceKind::Focuser => {
                    AnyHandle::Focuser(spawn_focuser(RemoteFocuser(device), ctx))
                }
                _ => {
                    return Err(DeviceError::not_supported(
                        "this kind of device in a helper",
                    ));
                }
            })
        })
    }
}
