// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Software-triggered RAW cameras, filter wheels and focusers of an explicit ToupTek-family SDK.

mod accessory;
mod camera;
mod native;

use std::path::PathBuf;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
    spawn_filter_wheel, spawn_focuser,
};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

/// The native export family of the configured SDK.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToupTekFamily {
    /// The `Toupcam` SDK.
    #[default]
    #[serde(rename = "touptek")]
    ToupTek,
    /// Altair's ToupTek-family SDK.
    Altair,
    /// The `Mallincam` SDK.
    #[serde(rename = "mallincam")]
    MallinCam,
    /// OGMA's ToupTek-family SDK.
    Ogma,
    /// Omegon Pro's ToupTek-family SDK.
    Omegon,
    /// The `Nncam` SDK.
    #[serde(rename = "risingcam")]
    RisingCam,
    /// The `Svbonycam` SDK. This variant uses the ToupTek-style interface.
    Svbony,
}

impl ToupTekFamily {
    const fn prefix(self) -> &'static str {
        match self {
            Self::ToupTek => "Toupcam",
            Self::Altair => "Altaircam",
            Self::MallinCam => "Mallincam",
            Self::Ogma => "Ogmacam",
            Self::Omegon => "Omegonprocam",
            Self::RisingCam => "Nncam",
            Self::Svbony => "Svbonycam",
        }
    }

    const fn backend(self) -> &'static str {
        match self {
            Self::ToupTek => "touptek",
            Self::Altair => "altair",
            Self::MallinCam => "mallincam",
            Self::Ogma => "ogma",
            Self::Omegon => "omegon",
            Self::RisingCam => "risingcam",
            Self::Svbony => "svbony-touptek",
        }
    }
}

/// Provides cameras, filter wheels and focusers using an explicitly selected ToupTek-compatible native library.
pub struct ToupTekProvider {
    library: PathBuf,
    family: ToupTekFamily,
}

impl ToupTekProvider {
    /// Configures a trusted SDK file. Library loading and enumeration occur on a device thread.
    ///
    /// The SDK's opaque camera identifier can change when a device is reattached. Use
    /// discovery to get its current identifier before opening.
    pub fn new(library: PathBuf, family: ToupTekFamily) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid(
                "ToupTek-family SDK path must be absolute",
            ));
        }
        Ok(Self { library, family })
    }

    fn identity<'a>(&self, descriptor: &'a DeviceDescriptor) -> Option<&'a str> {
        if descriptor.backend != self.backend() || class(descriptor.kind).is_none() {
            return None;
        }
        let (backend, id) = descriptor.id.split_once(':')?;
        (backend == self.backend()
            && !id.is_empty()
            && id.len() <= 256
            && id.len().is_multiple_of(4)
            && id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()))
        .then_some(id)
    }
}

fn class(kind: DeviceKind) -> Option<native::Class> {
    match kind {
        DeviceKind::Camera | DeviceKind::GuideCamera => Some(native::Class::Camera),
        DeviceKind::FilterWheel => Some(native::Class::FilterWheel),
        DeviceKind::Focuser => Some(native::Class::Focuser),
        _ => None,
    }
}

impl DeviceProvider for ToupTekProvider {
    fn backend(&self) -> &'static str {
        self.family.backend()
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let Some(class) = class(kind) else {
                return Ok(Vec::new());
            };
            let path = self.library.clone();
            let family = self.family;
            let worker =
                DeviceThread::spawn(self.backend(), move || native::Sdk::load(&path, family))?;
            let inventory = worker.call(move |sdk| sdk.inventory(class)).await?;
            Ok(inventory
                .into_iter()
                .map(|camera| {
                    DeviceDescriptor::new(
                        format!("{}:{}", self.backend(), camera.identity),
                        camera.name,
                        self.backend(),
                        kind,
                    )
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        self.identity(descriptor).map(|_| descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let Some(class) = class(ctx.kind).filter(|_| ctx.descriptor.kind == ctx.kind) else {
                return Err(DeviceError::not_supported("ToupTek-family equipment slot"));
            };
            let identity = self
                .identity(&ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid ToupTek-family device ID"))?
                .to_owned();
            if class == native::Class::Camera {
                let driver = camera::Driver::new(
                    self.library.clone(),
                    self.family,
                    identity,
                    ctx.clock.clone(),
                    ctx.frame_pool.clone(),
                )
                .await?;
                return Ok(AnyHandle::Camera(spawn_camera(driver, ctx)));
            }
            let path = self.library.clone();
            let family = self.family;
            let worker =
                DeviceThread::spawn(self.backend(), move || native::Sdk::load(&path, family))?;
            worker.call(|_| Ok(())).await?;
            Ok(if class == native::Class::Focuser {
                let driver = accessory::Focuser::new(worker, identity);
                AnyHandle::Focuser(spawn_focuser(driver, ctx))
            } else {
                let driver = accessory::Wheel::new(worker, identity);
                AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::error::ErrorKind;

    use super::*;

    #[tokio::test]
    async fn missing_sdk_is_unavailable_offline() {
        let directory = tempfile::tempdir().unwrap();
        let provider =
            ToupTekProvider::new(directory.path().join("absent-sdk"), ToupTekFamily::ToupTek)
                .unwrap();
        let error = provider.discover(DeviceKind::Camera).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap(), []);
    }

    #[test]
    fn sdk_families_have_distinct_backend_and_export_names() {
        assert_eq!(ToupTekFamily::ToupTek.prefix(), "Toupcam");
        assert_eq!(ToupTekFamily::Svbony.prefix(), "Svbonycam");
        assert_ne!(
            ToupTekFamily::ToupTek.backend(),
            ToupTekFamily::Svbony.backend()
        );
        assert!(
            matches!(ToupTekProvider::new("relative/sdk".into(), ToupTekFamily::ToupTek), Err(error) if error.kind == ErrorKind::InvalidArgument)
        );
    }
}
