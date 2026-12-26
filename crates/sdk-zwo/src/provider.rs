// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Registration and discovery of native ZWO optics devices.

use std::path::PathBuf;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_filter_wheel,
    spawn_focuser,
};
use futures::future::BoxFuture;

use crate::driver::{FilterWheel, Focuser, inventory};
use crate::native::{Family, Sdk};

const BACKEND: &str = "zwo";

/// Provides ZWO EAF focusers and EFW filter wheels using installed native SDK libraries.
///
/// The relevant library is checked on the dedicated device thread. Missing SDKs for one
/// equipment class do not prevent using the other class.
pub struct ZwoProvider {
    directory: PathBuf,
}

impl ZwoProvider {
    /// Uses an explicit absolute SDK directory. No SDK is loaded at registration time.
    pub fn new(sdk_dir: PathBuf) -> DeviceResult<Self> {
        if !sdk_dir.is_absolute() {
            return Err(DeviceError::invalid("ZWO SDK directory must be absolute"));
        }
        Ok(Self { directory: sdk_dir })
    }
}

impl DeviceProvider for ZwoProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let Some(family) = Family::for_kind(kind) else {
                return Ok(Vec::new());
            };
            let directory = self.directory.clone();
            let thread = DeviceThread::spawn(family.name(), move || Sdk::load(&directory, family))?;
            let devices = thread.call(|sdk| inventory(sdk)).await?;
            Ok(devices
                .into_iter()
                .map(|(id, name)| {
                    let mut descriptor = DeviceDescriptor::new(
                        format!("{}{id}", family.id_prefix()),
                        name,
                        BACKEND,
                        kind,
                    );
                    descriptor.driver_info = format!("{} native SDK", family.name());
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        let (family, id) = descriptor_id(descriptor.kind, descriptor)?;
        Some(format!("{}{id}", family.id_prefix()))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let (family, id) = descriptor_id(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid ZWO device descriptor"))?;
            let name = ctx.descriptor.name.clone();
            let directory = self.directory.clone();
            Ok(match family {
                Family::Eaf => {
                    AnyHandle::Focuser(spawn_focuser(Focuser::new(directory, id, name).await?, ctx))
                }
                Family::Efw => AnyHandle::FilterWheel(spawn_filter_wheel(
                    FilterWheel::new(directory, id, name).await?,
                    ctx,
                )),
            })
        })
    }
}

fn descriptor_id(kind: DeviceKind, descriptor: &DeviceDescriptor) -> Option<(Family, i32)> {
    if descriptor.backend != BACKEND || descriptor.kind != kind {
        return None;
    }
    let family = Family::for_kind(kind)?;
    let text = descriptor.id.strip_prefix(family.id_prefix())?;
    let id = text.parse().ok()?;
    (id >= 0).then_some((family, id))
}

#[cfg(test)]
mod tests {
    use ferrosky_core::error::ErrorKind;

    use super::*;

    #[tokio::test]
    async fn absent_sdk_reports_a_typed_error_and_other_equipment_is_ignored() {
        let directory = tempfile::tempdir().unwrap();
        let provider = ZwoProvider::new(directory.path().to_owned()).unwrap();
        for kind in [DeviceKind::Focuser, DeviceKind::FilterWheel] {
            let error = provider.discover(kind).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::NotSupported);
            assert!(
                error
                    .message
                    .contains(Family::for_kind(kind).unwrap().filename().unwrap())
            );
        }
        assert_eq!(provider.discover(DeviceKind::Camera).await.unwrap(), []);
    }

    #[test]
    fn validates_sdk_directory_and_keeps_claims_distinct_across_equipment_families() {
        assert!(matches!(
            ZwoProvider::new("relative/sdk".into()),
            Err(error) if error.kind == ErrorKind::InvalidArgument
        ));
        let directory = tempfile::tempdir().unwrap();
        let provider = ZwoProvider::new(directory.path().to_owned()).unwrap();
        let focus = DeviceDescriptor::new("zwo:eaf:3", "EAF", "zwo", DeviceKind::Focuser);
        let wheel = DeviceDescriptor::new("zwo:efw:03", "EFW", "zwo", DeviceKind::FilterWheel);
        let invalid = DeviceDescriptor::new("zwo:efw:-1", "EFW", "zwo", DeviceKind::FilterWheel);
        assert_eq!(provider.claim_key(&focus).as_deref(), Some("zwo:eaf:3"));
        assert_eq!(provider.claim_key(&wheel).as_deref(), Some("zwo:efw:3"));
        assert_eq!(provider.claim_key(&invalid), None);
        assert!(descriptor_id(DeviceKind::Focuser, &wheel).is_none());
    }
}
