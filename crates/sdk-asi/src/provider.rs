// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discovery and equipment actor integration for native ASI cameras.

use std::path::PathBuf;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
};
use futures::future::BoxFuture;

use crate::camera::AsiCamera;
use crate::native::Sdk;

const BACKEND: &str = "asi";
const ID_PREFIX: &str = "asi:";

/// A camera provider for an explicitly installed ZWO ASI SDK library.
///
/// The configured library path must be absolute. Hardware discovery and SDK calls run on
/// dedicated device threads. SDK camera IDs are local to the vendor's enumeration.
pub struct AsiProvider {
    path: PathBuf,
    catalogue: DeviceThread<Sdk>,
}

impl AsiProvider {
    /// Creates a provider for the SDK at `path`. A missing SDK is reported on discovery.
    pub fn new(path: PathBuf) -> DeviceResult<Self> {
        let discovery_path = path.clone();
        let catalogue =
            DeviceThread::spawn("ferrosky-asi-discovery", move || Sdk::load(&discovery_path))?;
        Ok(Self { path, catalogue })
    }
}

impl DeviceProvider for AsiProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !is_camera(kind) {
                return Ok(Vec::new());
            }
            let cameras = self.catalogue.call(|sdk| sdk.cameras()).await?;
            Ok(cameras
                .into_iter()
                .filter(|info| info.id >= 0 && info.supports_raw16())
                .filter_map(|info| {
                    let name = info.name();
                    if name.is_empty() {
                        return None;
                    }
                    let mut descriptor = DeviceDescriptor::new(
                        format!("{ID_PREFIX}{}", info.id),
                        name,
                        BACKEND,
                        kind,
                    );
                    descriptor.driver_info = "ZWO ASI Camera SDK".into();
                    Some(descriptor)
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        if descriptor.backend != BACKEND || !is_camera(descriptor.kind) {
            return None;
        }
        parse_id(&descriptor.id).map(|id| format!("{ID_PREFIX}{id}"))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if ctx.descriptor.backend != BACKEND || !is_camera(ctx.kind) {
                return Err(DeviceError::not_supported("ASI equipment slot"));
            }
            let id = parse_id(&ctx.descriptor.id)
                .ok_or_else(|| DeviceError::invalid("invalid ASI camera descriptor"))?;
            let camera = AsiCamera::new(self.path.clone(), id, ctx.descriptor.name.clone())?;
            let handle = spawn_camera(camera, ctx);
            Ok(AnyHandle::Camera(handle))
        })
    }
}

fn is_camera(kind: DeviceKind) -> bool {
    matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera)
}

fn parse_id(id: &str) -> Option<i32> {
    id.strip_prefix(ID_PREFIX)?
        .parse::<i32>()
        .ok()
        .filter(|id| *id >= 0)
}

#[cfg(test)]
mod tests {
    use ferrosky_core::error::ErrorKind;

    use super::*;

    #[tokio::test]
    async fn missing_sdk_reports_unavailable_without_hardware() {
        let directory = tempfile::tempdir().unwrap();
        let provider = AsiProvider::new(directory.path().join("missing-asi-library")).unwrap();
        let error = provider.discover(DeviceKind::Camera).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap(), []);
    }

    #[tokio::test]
    async fn imaging_and_guide_slots_share_the_camera_claim() {
        let directory = tempfile::tempdir().unwrap();
        let provider = AsiProvider::new(directory.path().join("missing-asi-library")).unwrap();
        let primary = DeviceDescriptor::new("asi:4", "ASI test model", "asi", DeviceKind::Camera);
        let guider =
            DeviceDescriptor::new("asi:4", "ASI test model", "asi", DeviceKind::GuideCamera);
        assert_eq!(provider.claim_key(&primary).as_deref(), Some("asi:4"));
        assert_eq!(provider.claim_key(&guider), provider.claim_key(&primary));
        assert_eq!(parse_id("asi:-4"), None);
    }
}
