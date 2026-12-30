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
use crate::native::{CameraKey, Sdk};

const BACKEND: &str = "asi";
const ID_PREFIX: &str = "asi:";
const SERIAL_PREFIX: &str = "sn:";
/// The name of a camera that the last search did not list under its stored id.
const UNKNOWN_NAME: &str = "ZWO camera";

/// A camera provider for an explicitly installed ZWO ASI SDK library.
///
/// The configured library path must be absolute. Hardware discovery and SDK calls run on
/// dedicated device threads. The number of an SDK camera is only valid until
/// the cameras are plugged in again, so several cameras of one model go by their serial number.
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
            let cameras = self.catalogue.call(|sdk| sdk.inventory()).await?;
            Ok(cameras
                .into_iter()
                .filter(|(info, _)| info.id >= 0 && info.supports_raw16())
                .filter_map(|(info, serial)| {
                    let name = info.name();
                    if name.is_empty() {
                        return None;
                    }
                    let (id, name) = match serial {
                        Some(serial) => (
                            format!("{ID_PREFIX}{SERIAL_PREFIX}{serial}"),
                            format!("{name} ({})", serial[serial.len() - 4..].to_uppercase()),
                        ),
                        None => (format!("{ID_PREFIX}{}", info.id), name),
                    };
                    let mut descriptor = DeviceDescriptor::new(id, name, BACKEND, kind);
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
        parse_id(&descriptor.id).map(|key| match key {
            CameraKey::Number(id) => format!("{ID_PREFIX}{id}"),
            CameraKey::Serial(serial) => format!("{ID_PREFIX}{SERIAL_PREFIX}{serial}"),
        })
    }

    /// A camera is listed by its number or its serial number, depending on what else is plugged
    /// in. A profile may hold either.
    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        if !is_camera(kind) {
            return None;
        }
        parse_id(id)?;
        Some(DeviceDescriptor::new(id, UNKNOWN_NAME, BACKEND, kind))
    }

    fn open(&self, mut ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if ctx.descriptor.backend != BACKEND || !is_camera(ctx.kind) {
                return Err(DeviceError::not_supported("ASI equipment slot"));
            }
            let key = parse_id(&ctx.descriptor.id)
                .ok_or_else(|| DeviceError::invalid("invalid ASI camera descriptor"))?;
            // The number alone may have passed to another camera since the search.
            let model = match &key {
                CameraKey::Number(_) if ctx.descriptor.name != UNKNOWN_NAME => {
                    ctx.descriptor.name.clone()
                }
                _ => String::new(),
            };
            // A device from the profile that no search has seen yet still goes by its real name.
            if ctx.descriptor.name == UNKNOWN_NAME
                && let Ok(found) = self.discover(ctx.kind).await
                && let Some(found) = found
                    .into_iter()
                    .find(|found| found.id == ctx.descriptor.id)
            {
                ctx.descriptor.name = found.name;
                ctx.descriptor.driver_info = found.driver_info;
            }
            let camera = AsiCamera::new(self.path.clone(), key, model)?;
            let handle = spawn_camera(camera, ctx);
            Ok(AnyHandle::Camera(handle))
        })
    }
}

fn is_camera(kind: DeviceKind) -> bool {
    matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera)
}

fn parse_id(id: &str) -> Option<CameraKey> {
    let id = id.strip_prefix(ID_PREFIX)?;
    if let Some(serial) = id.strip_prefix(SERIAL_PREFIX) {
        let valid = serial.len() == 16 && serial.bytes().all(|byte| byte.is_ascii_hexdigit());
        return valid.then(|| CameraKey::Serial(serial.to_owned()));
    }
    id.parse::<i32>()
        .ok()
        .filter(|id| *id >= 0)
        .map(CameraKey::Number)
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
        let serial = "asi:sn:00000000000000a7";
        let stored = provider.resolve(DeviceKind::Camera, serial).unwrap();
        assert_eq!(provider.claim_key(&stored).as_deref(), Some(serial));
        assert_eq!(provider.resolve(DeviceKind::Camera, "asi:sn:a7"), None);
        assert_eq!(provider.resolve(DeviceKind::Mount, serial), None);
    }
}
