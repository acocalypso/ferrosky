// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/MoravianCameraProvider.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/MoravianSDK/MoravianFilterWheelProvider.cs

//! State owned by the thread of one driver library: the library, the initialized cameras and the
//! sessions of the drivers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use futures::FutureExt;

use crate::Variant;
use crate::camera::CameraSession;
use crate::ffi::{Api, BOOL_CONNECTED, BOOL_FILTERS, Handle, STR_DESCRIPTION, STR_SERIAL};
use crate::wheel::WheelSession;

/// Time limits.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// How long after the exposure a camera-timed image may take at most.
    pub(crate) image: Duration,
    /// Host-timed exposures up to this length are timed inside the start call.
    pub(crate) inline: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            image: Duration::from_secs(60),
            inline: Duration::from_millis(500),
        }
    }
}

/// A discovered camera.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub(crate) id: u32,
    pub(crate) identity: String,
    pub(crate) name: String,
    pub(crate) has_wheel: bool,
}

/// An initialized camera shared by the camera and wheel drivers.
struct Open {
    handle: Handle,
    users: u32,
    found: Found,
}

pub(crate) type Loader = Box<dyn Fn() -> DeviceResult<Box<dyn Api>> + Send>;

pub(crate) struct Hub {
    pub(crate) variant: Variant,
    load: Loader,
    pub(crate) api: Option<Box<dyn Api>>,
    open: HashMap<String, Open>,
    /// Keyed by the token of the owning driver.
    pub(crate) sessions: HashMap<u64, CameraSession>,
    pub(crate) wheel_sessions: HashMap<u64, WheelSession>,
    pub(crate) timing: Timing,
}

fn slug(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Reads who an initialized camera is.
fn describe(api: &dyn Api, id: u32, handle: Handle) -> Option<Found> {
    let name = api.string(handle, STR_DESCRIPTION)?;
    let identity = slug(&api.string(handle, STR_SERIAL)?);
    if identity.is_empty() {
        return None;
    }
    Some(Found {
        id,
        identity,
        name,
        has_wheel: api.boolean(handle, BOOL_FILTERS)?,
    })
}

impl Hub {
    pub(crate) fn new(variant: Variant, load: Loader, timing: Timing) -> Self {
        Self {
            variant,
            load,
            api: None,
            open: HashMap::new(),
            sessions: HashMap::new(),
            wheel_sessions: HashMap::new(),
            timing,
        }
    }

    /// Loads the library on first use; a failure is retried on the next call.
    pub(crate) fn api(&mut self) -> DeviceResult<&dyn Api> {
        if self.api.is_none() {
            self.api = Some((self.load)()?);
        }
        self.api
            .as_deref()
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "Moravian library missing"))
    }

    /// Lists the cameras. A camera already open here is reported from its session and is not
    /// initialized a second time.
    pub(crate) fn cameras(&mut self) -> DeviceResult<Vec<Found>> {
        let ids = self.api()?.enumerate();
        let mut found = Vec::new();
        for id in ids {
            if let Some(open) = self.open.values().find(|open| open.found.id == id) {
                found.push(open.found.clone());
                continue;
            }
            let api = self.api()?;
            let Some(handle) = api.initialize(id) else {
                tracing::warn!(id, "cannot initialize a Moravian camera");
                continue;
            };
            let camera = describe(api, id, handle);
            api.release(handle);
            if let Some(camera) = camera {
                found.push(camera);
            } else {
                tracing::warn!(id, "skipping a Moravian camera that cannot be read");
            }
        }
        Ok(found)
    }

    /// Initializes the camera with `identity`, or shares the instance already open, and checks
    /// that it is still that camera.
    pub(crate) fn acquire(&mut self, identity: &str) -> DeviceResult<(Handle, Found)> {
        if let Some(open) = self.open.get_mut(identity) {
            let connected = self
                .api
                .as_deref()
                .and_then(|api| api.boolean(open.handle, BOOL_CONNECTED));
            if connected != Some(true) {
                return Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "the Moravian camera was removed; disconnect all its devices first",
                ));
            }
            open.users += 1;
            return Ok((open.handle, open.found.clone()));
        }
        let mut matches = self
            .cameras()?
            .into_iter()
            .filter(|camera| camera.identity == identity);
        let found = matches.next().ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("Moravian camera {identity} is not present or is in use"),
            )
        })?;
        if matches.next().is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("several Moravian cameras report the serial number {identity}"),
            ));
        }
        let api = self.api()?;
        let handle = api.initialize(found.id).ok_or_else(|| {
            DeviceError::new(ErrorKind::Driver, "cannot initialize the Moravian camera")
        })?;
        // The id may have moved between the scan and this call.
        match describe(api, found.id, handle) {
            Some(actual) if actual.identity == identity => {
                self.open.insert(
                    identity.to_owned(),
                    Open {
                        handle,
                        users: 1,
                        found: actual.clone(),
                    },
                );
                Ok((handle, actual))
            }
            _ => {
                api.release(handle);
                Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "Moravian camera identity changed while opening",
                ))
            }
        }
    }

    /// Gives up one use of a camera; the last one releases it.
    pub(crate) fn release_camera(&mut self, identity: &str) {
        let Some(open) = self.open.get_mut(identity) else {
            return;
        };
        open.users -= 1;
        if open.users == 0 {
            let handle = open.handle;
            self.open.remove(identity);
            if let Some(api) = self.api.as_deref() {
                api.release(handle);
            }
        }
    }
}

/// Releases the sessions when a driver is dropped without a disconnect.
pub(crate) fn release_on_drop(thread: &Arc<DeviceThread<Hub>>, token: u64) {
    // One poll sends the job to the library thread; the reply is not awaited.
    let _ = thread
        .call(move |hub| {
            hub.close_camera(token);
            hub.close_wheel(token);
            Ok(())
        })
        .now_or_never();
}
