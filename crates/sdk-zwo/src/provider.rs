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

use crate::driver::{FilterWheel, Focuser, Key, inventory};
use crate::native::{Family, Sdk};

const BACKEND: &str = "zwo";
const SERIAL_PREFIX: &str = "sn:";
/// The name of a device that the last search did not list under its stored id.
const UNKNOWN_NAME: &str = "ZWO device";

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
                .map(|(key, name)| {
                    let mut descriptor =
                        DeviceDescriptor::new(stored_id(family, &key), name, BACKEND, kind);
                    descriptor.driver_info = format!("{} native SDK", family.name());
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        let (family, key) = descriptor_id(descriptor.kind, descriptor)?;
        Some(stored_id(family, &key))
    }

    /// A device is listed by its number or its serial number, depending on what else is plugged
    /// in. A profile may hold either.
    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        let descriptor = DeviceDescriptor::new(id, UNKNOWN_NAME, BACKEND, kind);
        descriptor_id(kind, &descriptor)?;
        Some(descriptor)
    }

    fn open(&self, mut ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let (family, key) = descriptor_id(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid ZWO device descriptor"))?;
            // The number alone may have passed to another device since the search.
            let name = match &key {
                Key::Number(_) if ctx.descriptor.name != UNKNOWN_NAME => {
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
            let directory = self.directory.clone();
            Ok(match family {
                Family::Eaf => AnyHandle::Focuser(spawn_focuser(
                    Focuser::new(directory, key, name).await?,
                    ctx,
                )),
                Family::Efw => AnyHandle::FilterWheel(spawn_filter_wheel(
                    FilterWheel::new(directory, key, name).await?,
                    ctx,
                )),
            })
        })
    }
}

fn descriptor_id(kind: DeviceKind, descriptor: &DeviceDescriptor) -> Option<(Family, Key)> {
    if descriptor.backend != BACKEND || descriptor.kind != kind {
        return None;
    }
    let family = Family::for_kind(kind)?;
    let text = descriptor.id.strip_prefix(family.id_prefix())?;
    if let Some(serial) = text.strip_prefix(SERIAL_PREFIX) {
        let valid = serial.len() == 16 && serial.bytes().all(|byte| byte.is_ascii_hexdigit());
        return valid.then(|| (family, Key::Serial(serial.to_owned())));
    }
    let id = text.parse().ok()?;
    (id >= 0).then_some((family, Key::Number(id)))
}

fn stored_id(family: Family, key: &Key) -> String {
    match key {
        Key::Number(id) => format!("{}{id}", family.id_prefix()),
        Key::Serial(serial) => format!("{}{SERIAL_PREFIX}{serial}", family.id_prefix()),
    }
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
