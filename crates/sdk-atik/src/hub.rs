// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! State owned by the library thread: the library, the open camera handles and the sessions of
//! the drivers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use futures::FutureExt;

use crate::camera::CameraSession;
use crate::ffi::{Api, FLAG_WHEEL, Handle};
use crate::wheel::WheelSession;

/// Highest device index asked about.
const MAX_DEVICES: i32 = 32;

/// Time limits.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// Longest wait for a camera to become idle before an exposure.
    pub(crate) idle_wait: Duration,
    /// Pause between such polls.
    pub(crate) poll: Duration,
    /// How long after the exposure a camera may be idle without having the image.
    pub(crate) idle_grace: Duration,
    /// How long after the exposure the image may take at most.
    pub(crate) image: Duration,
    /// How long after a move command the old position may still be reported.
    pub(crate) move_grace: Duration,
    /// Longest wheel move.
    pub(crate) motion: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            idle_wait: Duration::from_secs(10),
            poll: Duration::from_millis(50),
            idle_grace: Duration::from_secs(10),
            image: Duration::from_secs(180),
            move_grace: Duration::from_millis(500),
            motion: Duration::from_secs(120),
        }
    }
}

/// A discovered camera.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub(crate) index: i32,
    pub(crate) identity: String,
    pub(crate) name: String,
}

/// Which filter wheel a driver means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WheelRef {
    /// An EFW, by type and serial number.
    Efw(String),
    /// The wheel inside the camera with this identity.
    Internal(String),
}

/// A camera handle shared by the camera and internal wheel drivers.
struct Open {
    handle: Handle,
    users: u32,
    has_wheel: bool,
    name: String,
}

pub(crate) type Loader = Box<dyn Fn() -> DeviceResult<Box<dyn Api>> + Send>;

pub(crate) struct Hub {
    load: Loader,
    pub(crate) api: Option<Box<dyn Api>>,
    open: HashMap<String, Open>,
    /// Keyed by the token of the owning driver.
    pub(crate) sessions: HashMap<u64, CameraSession>,
    pub(crate) wheel_sessions: HashMap<u64, WheelSession>,
    /// Whether a camera has an internal wheel, by identity, so it is probed once.
    probed: HashMap<String, bool>,
    pub(crate) timing: Timing,
}

pub(crate) fn slug(text: &str) -> String {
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

fn not_found(what: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::NotFound,
        format!("Atik {what} is not present or is in use"),
    )
}

/// The single entry with `identity`.
fn unique<T>(mut matches: impl Iterator<Item = T>, what: &str) -> DeviceResult<T> {
    let found = matches.next().ok_or_else(|| not_found(what))?;
    if matches.next().is_some() {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            format!("several Atik devices report the same identity as this {what}"),
        ));
    }
    Ok(found)
}

impl Hub {
    pub(crate) fn new(load: Loader, timing: Timing) -> Self {
        Self {
            load,
            api: None,
            open: HashMap::new(),
            sessions: HashMap::new(),
            wheel_sessions: HashMap::new(),
            probed: HashMap::new(),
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
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "Atik library missing"))
    }

    pub(crate) fn cameras(&mut self) -> DeviceResult<Vec<Found>> {
        let api = self.api()?;
        api.refresh();
        Ok((0..MAX_DEVICES)
            .filter(|&index| api.present(index) && api.is_camera(index))
            .map(|index| {
                let name = api.name(index);
                let serial = api.serial(index);
                let identity = slug(if serial.is_empty() { &name } else { &serial });
                Found {
                    index,
                    identity,
                    name,
                }
            })
            .filter(|found| !found.identity.is_empty())
            .collect())
    }

    /// The EFW wheels as `(index, identity, name)`.
    fn efws(&mut self) -> DeviceResult<Vec<(i32, String, String)>> {
        let api = self.api()?;
        let mut found = Vec::new();
        for index in (0..MAX_DEVICES).filter(|&index| api.efw_present(index)) {
            match api.efw_device(index) {
                Ok((kind, serial)) => {
                    let model = efw_model(kind);
                    found.push((
                        index,
                        slug(&format!("{model}-{serial}")),
                        format!("Atik {model} ({serial})"),
                    ));
                }
                Err(error) => tracing::warn!(index, %error, "skipping an Atik filter wheel"),
            }
        }
        Ok(found)
    }

    pub(crate) fn wheels(&mut self) -> DeviceResult<Vec<(WheelRef, String)>> {
        let mut wheels: Vec<_> = self
            .efws()?
            .into_iter()
            .map(|(_, id, name)| (WheelRef::Efw(id), name))
            .collect();
        for camera in self.cameras()? {
            if self.has_internal_wheel(&camera)? {
                wheels.push((
                    WheelRef::Internal(camera.identity),
                    format!("{} internal filter wheel", camera.name),
                ));
            }
        }
        Ok(wheels)
    }

    /// Reads the camera flags, briefly connecting to a camera nobody uses.
    fn has_internal_wheel(&mut self, camera: &Found) -> DeviceResult<bool> {
        if let Some(open) = self.open.get(&camera.identity) {
            return Ok(open.has_wheel);
        }
        if let Some(known) = self.probed.get(&camera.identity) {
            return Ok(*known);
        }
        let api = self.api()?;
        if api.in_use(camera.index) {
            return Ok(false);
        }
        let properties = api.connect(camera.index).and_then(|handle| {
            let properties = api.properties(handle);
            api.disconnect(handle);
            properties
        });
        match properties {
            Ok(properties) => {
                let has = properties.camera_flags & FLAG_WHEEL != 0;
                self.probed.insert(camera.identity.clone(), has);
                Ok(has)
            }
            Err(error) => {
                tracing::warn!(%error, camera = %camera.identity, "cannot probe an Atik camera");
                Ok(false)
            }
        }
    }

    /// Opens the camera with `identity`, or shares the handle already open, and checks that it
    /// is still that camera.
    pub(crate) fn acquire(&mut self, identity: &str) -> DeviceResult<(Handle, String)> {
        if let Some(open) = self.open.get_mut(identity) {
            if self
                .api
                .as_deref()
                .is_some_and(|api| api.is_connected(open.handle))
            {
                open.users += 1;
                return Ok((open.handle, open.name.clone()));
            }
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "the Atik camera was removed; disconnect all its devices first",
            ));
        }
        let found = unique(
            self.cameras()?
                .into_iter()
                .filter(|c| c.identity == identity),
            "camera",
        )?;
        let api = self.api()?;
        let handle = api.connect(found.index)?;
        // The index may have moved between the scan and the connect.
        let serial = api.serial(found.index);
        let actual = slug(&if serial.is_empty() {
            api.name(found.index)
        } else {
            serial
        });
        if actual != identity || !api.is_connected(handle) {
            api.disconnect(handle);
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "Atik camera identity changed while opening",
            ));
        }
        let has_wheel = match api.properties(handle) {
            Ok(properties) => properties.camera_flags & FLAG_WHEEL != 0,
            Err(error) => {
                api.disconnect(handle);
                return Err(error);
            }
        };
        self.open.insert(
            identity.to_owned(),
            Open {
                handle,
                users: 1,
                has_wheel,
                name: found.name.clone(),
            },
        );
        Ok((handle, found.name))
    }

    /// Gives up one use of a camera handle; the last one closes it.
    pub(crate) fn release_camera(&mut self, identity: &str) {
        let Some(open) = self.open.get_mut(identity) else {
            return;
        };
        open.users -= 1;
        if open.users == 0 {
            let handle = open.handle;
            self.open.remove(identity);
            if let Some(api) = self.api.as_deref() {
                api.disconnect(handle);
            }
        }
    }

    pub(crate) fn open_efw(&mut self, identity: &str) -> DeviceResult<Handle> {
        if self
            .wheel_sessions
            .values()
            .any(|s| s.wheel == WheelRef::Efw(identity.to_owned()))
        {
            return Err(DeviceError::busy("this Atik filter wheel is already open"));
        }
        let (index, ..) = unique(
            self.efws()?.into_iter().filter(|(_, id, _)| id == identity),
            "filter wheel",
        )?;
        let api = self.api()?;
        let handle = api.efw_connect(index)?;
        let actual = api
            .efw_details(handle)
            .map(|(kind, serial)| slug(&format!("{}-{serial}", efw_model(kind))));
        match actual {
            Ok(actual) if actual == identity => Ok(handle),
            other => {
                api.efw_disconnect(handle);
                other?;
                Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "Atik filter wheel identity changed while opening",
                ))
            }
        }
    }

    /// Ends whatever the driver with `token` has open.
    pub(crate) fn release(&mut self, token: u64) {
        self.close_camera(token);
        self.close_wheel(token);
    }
}

fn efw_model(kind: i32) -> &'static str {
    match kind {
        1 => "EFW1",
        2 => "EFW2",
        3 => "IFW",
        _ => "EFW",
    }
}

/// Releases the session when a driver is dropped without a disconnect.
pub(crate) fn release_on_drop(thread: &Arc<DeviceThread<Hub>>, token: u64) {
    // One poll sends the job to the library thread; the reply is not awaited.
    let _ = thread
        .call(move |hub| {
            hub.release(token);
            Ok(())
        })
        .now_or_never();
}
