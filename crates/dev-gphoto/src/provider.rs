// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discovery and opening of cameras. IDs are `gphoto2:<model>@<key>`; the key is the USB serial
//! number, else the USB socket (Linux), else the port.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
};
use ferrosky_raw::RawDecoder;
use futures::future::BoxFuture;
use parking_lot::Mutex;

use crate::driver::{Decode, Driver, Env};
use crate::io::Detected;
use crate::native::Native;
use crate::session::Timing;
use crate::usb;

/// Backend key and ID prefix.
pub const BACKEND: &str = "gphoto2";

/// Which camera an ID names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) model: String,
    pub(crate) key: String,
}

impl Identity {
    fn of(camera: &Detected) -> Self {
        Self {
            model: camera.model.clone(),
            key: usb::stable_key(&camera.port),
        }
    }

    fn parse(id: &str) -> Option<Self> {
        let (model, key) = id
            .strip_prefix(BACKEND)?
            .strip_prefix(':')?
            .rsplit_once('@')?;
        (!model.is_empty() && !key.is_empty()).then(|| Self {
            model: model.to_owned(),
            key: key.to_owned(),
        })
    }

    fn id(&self) -> String {
        format!("{BACKEND}:{}@{}", self.model, self.key)
    }

    /// The camera this ID names among `present`. An ID without a serial number also fits the only
    /// camera of its model, because the camera may be plugged into another socket.
    fn matching<'a>(&self, present: &'a [Self]) -> Option<&'a Self> {
        present.iter().find(|other| *other == self).or_else(|| {
            let mut same = present.iter().filter(|other| other.model == self.model);
            let only = same.next()?;
            (same.next().is_none() && !usb::is_serial(&self.key)).then_some(only)
        })
    }
}

/// USB cameras with an address. `libgphoto2` may list card readers, too, and a single camera a
/// second time under the port `usb:`.
fn usb_cameras(cameras: &[Detected]) -> impl Iterator<Item = &Detected> {
    cameras.iter().filter(|camera| {
        camera
            .port
            .strip_prefix("usb:")
            .is_some_and(|address| !address.is_empty())
    })
}

/// The current port of a camera.
pub(crate) fn find(identity: &Identity, cameras: &[Detected]) -> Option<String> {
    let (ports, present): (Vec<_>, Vec<_>) = usb_cameras(cameras)
        .map(|camera| (camera.port.clone(), Identity::of(camera)))
        .unzip();
    let found = identity.matching(&present)?;
    let index = present.iter().position(|other| other == found)?;
    ports.into_iter().nth(index)
}

/// Provides DSLR and mirrorless cameras through the installed `libgphoto2`.
pub struct GphotoProvider {
    env: Env,
    /// Cameras of the latest search.
    seen: Mutex<Vec<Identity>>,
    missing_reported: AtomicBool,
}

impl GphotoProvider {
    /// Use the system's `libgphoto2` and `LibRaw`, the latter from `raw_library` when it is set.
    /// Nothing is loaded before the first search.
    #[must_use]
    pub fn new(raw_library: Option<PathBuf>) -> Self {
        Self::with_env(Env {
            backend: Arc::new(Native::default()),
            load_decoder: Arc::new(move || {
                let decoder = RawDecoder::load(raw_library.as_deref())?;
                let decode: Decode = Arc::new(move |bytes, pool| decoder.decode(bytes, pool));
                Ok(decode)
            }),
            sensors: Arc::default(),
            timing: Timing::default(),
        })
    }

    pub(crate) fn with_env(env: Env) -> Self {
        Self {
            env,
            seen: Mutex::default(),
            missing_reported: AtomicBool::new(false),
        }
    }
}

fn descriptor(identity: &Identity, kind: DeviceKind) -> DeviceDescriptor {
    let mut descriptor =
        DeviceDescriptor::new(identity.id(), identity.model.clone(), BACKEND, kind);
    "DSLR or mirrorless camera (USB)".clone_into(&mut descriptor.description);
    "libgphoto2".clone_into(&mut descriptor.driver_info);
    descriptor
}

fn camera_kind(kind: DeviceKind) -> bool {
    matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera)
}

impl DeviceProvider for GphotoProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !camera_kind(kind) {
                return Ok(Vec::new());
            }
            let backend = self.env.backend.clone();
            let thread = DeviceThread::spawn("gphoto2-search", move || Ok(backend))?;
            let found = thread
                .call(|backend| {
                    let cameras = backend.autodetect()?;
                    let identities: Vec<_> = usb_cameras(&cameras).map(Identity::of).collect();
                    Ok((identities, backend.version()))
                })
                .await;
            let (identities, version) = match found {
                Ok(found) => found,
                Err(error) if error.kind == ErrorKind::NotSupported => {
                    // There is no libgphoto2 to install for Windows.
                    if !cfg!(windows) && !self.missing_reported.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            %error,
                            "DSLR cameras are unavailable; install the package libgphoto2-6 \
                             (Debian, Raspberry Pi OS) or libgphoto2 (Homebrew)"
                        );
                    }
                    (Vec::new(), String::new())
                }
                Err(error) => return Err(error),
            };
            self.seen.lock().clone_from(&identities);
            Ok(identities
                .iter()
                .map(|identity| {
                    let mut descriptor = descriptor(identity, kind);
                    descriptor.driver_version.clone_from(&version);
                    descriptor
                })
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        if descriptor.backend != BACKEND || !camera_kind(descriptor.kind) {
            return None;
        }
        Identity::parse(&descriptor.id).map(|identity| identity.id())
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        if !camera_kind(kind) {
            return None;
        }
        let identity = Identity::parse(id)?;
        let seen = self.seen.lock();
        Some(descriptor(identity.matching(&seen)?, kind))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if !camera_kind(ctx.kind) {
                return Err(DeviceError::not_supported("this device kind over gphoto2"));
            }
            let identity = Identity::parse(&ctx.descriptor.id).ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    format!("unknown camera {}", ctx.descriptor.id),
                )
                .with_reason("device-not-found")
                .with_arg("id", &ctx.descriptor.id)
            })?;
            let driver = Driver::new(self.env.clone(), identity, ctx.clock.clone())?;
            Ok(AnyHandle::Camera(spawn_camera(driver, ctx)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(model: &str, key: &str) -> Identity {
        Identity {
            model: model.into(),
            key: key.into(),
        }
    }

    #[test]
    fn ids_round_trip() {
        let id = "gphoto2:Canon EOS 550D@usb-1-1.2";
        let parsed = Identity::parse(id).unwrap();
        assert_eq!(parsed, identity("Canon EOS 550D", "usb-1-1.2"));
        assert_eq!(parsed.id(), id);
        for id in ["gphoto2:@usb", "gphoto2:Canon", "gphoto2:Canon@", "sim:a@b"] {
            assert_eq!(Identity::parse(id), None, "{id}");
        }
    }

    #[test]
    fn a_moved_camera_is_found_unless_it_could_be_another_one() {
        let moved = [identity("A", "usb-1-2"), identity("B", "sn-1")];
        assert_eq!(identity("A", "usb-1-1").matching(&moved), Some(&moved[0]));
        assert_eq!(identity("B", "sn-1").matching(&moved), Some(&moved[1]));
        assert_eq!(identity("B", "sn-2").matching(&moved), None);
        let twins = [identity("A", "usb-1-2"), identity("A", "usb-1-3")];
        assert_eq!(identity("A", "usb-1-1").matching(&twins), None);
        assert_eq!(identity("A", "usb-1-3").matching(&twins), Some(&twins[1]));
    }
}
