// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native QHY equipment registration and process-wide SDK ownership.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_camera,
    spawn_filter_wheel,
};
use futures::future::BoxFuture;
use parking_lot::Mutex;

use crate::device::{Camera, FilterWheel, Native, Unit, Worker};

const BACKEND: &str = "qhy";
const CAMERA_PREFIX: &str = "qhy:camera:";
const WHEEL_PREFIX: &str = "qhy:filter-wheel:";

struct ActiveSdk {
    path: PathBuf,
    worker: Weak<DeviceThread<Native>>,
}

static ACTIVE: OnceLock<Mutex<Option<ActiveSdk>>> = OnceLock::new();

/// Registers native QHY cameras and attached filter wheels from a separately installed SDK.
///
/// Supply an explicit trusted SDK file. The native library is loaded lazily on the worker
/// and a missing SDK yields no discoverable devices.
pub struct QhyProvider {
    library: PathBuf,
    worker: Mutex<Option<Worker>>,
}

impl QhyProvider {
    /// Creates a backend for a specific QHY SDK dynamic library.
    pub fn new(path: impl Into<PathBuf>) -> DeviceResult<Self> {
        let library = path.into();
        if !library.is_absolute() {
            return Err(DeviceError::invalid(
                "QHY SDK library path must be absolute",
            ));
        }
        Ok(Self {
            library,
            worker: Mutex::new(None),
        })
    }

    fn worker(&self) -> DeviceResult<Worker> {
        let mut cached = self.worker.lock();
        if let Some(worker) = &*cached {
            return Ok(worker.clone());
        }
        let mut active = ACTIVE.get_or_init(|| Mutex::new(None)).lock();
        let worker = if let Some((previous, worker)) = active
            .as_ref()
            .and_then(|previous| previous.worker.upgrade().map(|worker| (previous, worker)))
        {
            if previous.path != self.library {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "a different QHY SDK is already active",
                ));
            }
            worker
        } else {
            let path = self.library.clone();
            let worker = Arc::new(DeviceThread::spawn("qhy-sdk", move || Native::open(&path))?);
            *active = Some(ActiveSdk {
                path: self.library.clone(),
                worker: Arc::downgrade(&worker),
            });
            worker
        };
        *cached = Some(worker.clone());
        Ok(worker)
    }

    fn retire_missing_worker(&self, missing: &Worker) {
        let mut worker = self.worker.lock();
        if worker
            .as_ref()
            .is_some_and(|worker| Arc::ptr_eq(worker, missing))
        {
            *worker = None;
        }
    }
}

impl DeviceProvider for QhyProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            let Some(prefix) = prefix(kind) else {
                return Ok(Vec::new());
            };
            let worker = self.worker()?;
            match worker
                .call(move |native| native.enumerate(kind == DeviceKind::FilterWheel))
                .await
            {
                Ok(units) => Ok(units
                    .into_iter()
                    .map(|unit| descriptor(unit, prefix, kind))
                    .collect()),
                Err(error) if error.kind == ErrorKind::NotSupported => {
                    self.retire_missing_worker(&worker);
                    Ok(Vec::new())
                }
                Err(error) => Err(error),
            }
        })
    }

    fn claim_key(&self, device: &DeviceDescriptor) -> Option<String> {
        prefix(device.kind).filter(|prefix| device.id.starts_with(prefix))?;
        Some(device.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let prefix =
                prefix(ctx.kind).ok_or_else(|| DeviceError::not_supported("QHY equipment slot"))?;
            let id = ctx
                .descriptor
                .id
                .strip_prefix(prefix)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| DeviceError::invalid("QHY descriptor belongs to another backend"))?
                .to_owned();
            let worker = self.worker()?;
            worker.call(|_| Ok(())).await?;
            if ctx.kind == DeviceKind::FilterWheel {
                Ok(spawn_filter_wheel(FilterWheel::new(worker, id), ctx).into())
            } else {
                let camera = Camera::new(worker, id, ctx.clock.clone());
                Ok(spawn_camera(camera, ctx).into())
            }
        })
    }
}

fn prefix(kind: DeviceKind) -> Option<&'static str> {
    match kind {
        DeviceKind::Camera | DeviceKind::GuideCamera => Some(CAMERA_PREFIX),
        DeviceKind::FilterWheel => Some(WHEEL_PREFIX),
        _ => None,
    }
}

fn descriptor(unit: Unit, prefix: &str, kind: DeviceKind) -> DeviceDescriptor {
    let mut descriptor =
        DeviceDescriptor::new(format!("{prefix}{}", unit.id), unit.name, BACKEND, kind);
    descriptor.driver_info = "QHYCCD native SDK".into();
    descriptor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_missing_native_library_discovers_no_hardware() {
        let missing =
            std::env::temp_dir().join(format!("ferrosky-qhy-missing-{}", std::process::id()));
        let provider = QhyProvider::new(missing).unwrap();
        for kind in [
            DeviceKind::Camera,
            DeviceKind::GuideCamera,
            DeviceKind::FilterWheel,
            DeviceKind::Mount,
        ] {
            assert_eq!(provider.discover(kind).await.unwrap(), []);
        }
    }
}
