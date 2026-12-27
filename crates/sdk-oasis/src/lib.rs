// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native Astroasis Oasis focusers and filter wheels through the vendor libraries the user
//! installs. The libraries are never bundled or downloaded.

mod ffi;
mod focuser;
mod hub;
mod wheel;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, DeviceThread, spawn_filter_wheel,
    spawn_focuser,
};
use futures::future::BoxFuture;

use crate::ffi::{FocuserApi, FocuserSdk, WheelApi, WheelSdk};
use crate::focuser::{Focuser, FocuserHub};
use crate::hub::{Found, Hub, Timing};
use crate::wheel::{Wheel, WheelHub};

const BACKEND: &str = "oasis";
const FOCUSER_PREFIX: &str = "oasis:focuser:";
const WHEEL_PREFIX: &str = "oasis:wheel:";

/// File name of the vendor focuser library on this platform.
pub const FOCUSER_LIBRARY: &str = if cfg!(windows) {
    "OasisFocuser.dll"
} else if cfg!(target_os = "macos") {
    "liboasisfocuser.dylib"
} else {
    "liboasisfocuser.so"
};

/// File name of the vendor filter wheel library on this platform.
pub const WHEEL_LIBRARY: &str = if cfg!(windows) {
    "OasisFilterWheel.dll"
} else if cfg!(target_os = "macos") {
    "liboasisfilterwheel.dylib"
} else {
    "liboasisfilterwheel.so"
};

/// Provides Oasis focusers and filter wheels from the libraries in one SDK directory.
///
/// A missing library only affects its own device class: discovery then reports a
/// `NotSupported` error naming the file and offers no devices.
pub struct OasisProvider {
    focusers: Arc<DeviceThread<FocuserHub>>,
    wheels: Arc<DeviceThread<WheelHub>>,
    timing: Timing,
    tokens: AtomicU64,
}

impl OasisProvider {
    /// Uses an explicit absolute SDK directory. No library is loaded until first use.
    pub fn new(sdk_dir: PathBuf) -> DeviceResult<Self> {
        if !sdk_dir.is_absolute() {
            return Err(DeviceError::invalid("Oasis SDK directory must be absolute"));
        }
        let wheels = sdk_dir.clone();
        Self::with_loaders(
            Box::new(move || load_focuser(&library(&sdk_dir, FOCUSER_LIBRARY))),
            Box::new(move || load_wheel(&library(&wheels, WHEEL_LIBRARY))),
            Timing::default(),
        )
    }

    fn with_loaders(
        focuser: Box<dyn Fn() -> DeviceResult<Box<dyn FocuserApi>> + Send>,
        wheel: Box<dyn Fn() -> DeviceResult<Box<dyn WheelApi>> + Send>,
        timing: Timing,
    ) -> DeviceResult<Self> {
        Ok(Self {
            focusers: Arc::new(DeviceThread::spawn("oasis-focuser", move || {
                Ok(Hub::new(focuser, timing))
            })?),
            wheels: Arc::new(DeviceThread::spawn("oasis-wheel", move || {
                Ok(Hub::new(wheel, timing))
            })?),
            timing,
            tokens: AtomicU64::new(0),
        })
    }
}

fn library(directory: &Path, file: &str) -> PathBuf {
    ferrosky_core::library::installed(directory, file).unwrap_or_else(|| directory.join(file))
}

fn load_focuser(path: &Path) -> DeviceResult<Box<dyn FocuserApi>> {
    Ok(Box::new(FocuserSdk::load(path)?))
}

fn load_wheel(path: &Path) -> DeviceResult<Box<dyn WheelApi>> {
    Ok(Box::new(WheelSdk::load(path)?))
}

/// The identity inside a descriptor id of this backend and kind.
fn identity(kind: DeviceKind, descriptor: &DeviceDescriptor) -> Option<&str> {
    if descriptor.backend != BACKEND || descriptor.kind != kind {
        return None;
    }
    let prefix = match kind {
        DeviceKind::Focuser => FOCUSER_PREFIX,
        DeviceKind::FilterWheel => WHEEL_PREFIX,
        _ => return None,
    };
    descriptor
        .id
        .strip_prefix(prefix)
        .filter(|identity| !identity.is_empty())
}

async fn list<A, S>(
    thread: &DeviceThread<Hub<A, S>>,
    kind: DeviceKind,
    prefix: &str,
) -> DeviceResult<Vec<DeviceDescriptor>>
where
    A: ffi::DeviceApi + ?Sized + 'static,
    S: 'static,
{
    let (found, version): (Vec<Found>, String) = thread
        .call(|hub| {
            let found = hub.discover()?;
            let version = hub.api()?.sdk_version().unwrap_or_default();
            Ok((found, version))
        })
        .await?;
    Ok(found
        .into_iter()
        .map(|device| {
            let mut descriptor = DeviceDescriptor::new(
                format!("{prefix}{}", device.identity),
                device.name,
                BACKEND,
                kind,
            );
            descriptor.driver_info = "Oasis native SDK".into();
            descriptor.driver_version.clone_from(&version);
            descriptor
        })
        .collect())
}

impl DeviceProvider for OasisProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            match kind {
                DeviceKind::Focuser => list(&self.focusers, kind, FOCUSER_PREFIX).await,
                DeviceKind::FilterWheel => list(&self.wheels, kind, WHEEL_PREFIX).await,
                _ => Ok(Vec::new()),
            }
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        identity(descriptor.kind, descriptor)?;
        Some(descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let identity = identity(ctx.kind, &ctx.descriptor)
                .ok_or_else(|| DeviceError::invalid("invalid Oasis device descriptor"))?
                .to_owned();
            let token = self.tokens.fetch_add(1, Ordering::Relaxed);
            Ok(if ctx.kind == DeviceKind::Focuser {
                let thread = self.focusers.clone();
                thread.call(|hub| hub.api().map(|_| ())).await?;
                let driver = Focuser {
                    thread,
                    token,
                    identity,
                };
                AnyHandle::Focuser(spawn_focuser(driver, ctx))
            } else {
                let thread = self.wheels.clone();
                thread.call(|hub| hub.api().map(|_| ())).await?;
                let driver = Wheel {
                    thread,
                    token,
                    identity,
                    timing: self.timing,
                };
                AnyHandle::FilterWheel(spawn_filter_wheel(driver, ctx))
            })
        })
    }
}
