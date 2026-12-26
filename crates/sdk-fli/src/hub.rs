// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! State owned by one library thread: the library and the devices open through it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use futures::FutureExt;

use crate::ffi::{Api, Handle};

/// Time limits.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// How long after the exposure the image may take at most.
    pub(crate) image: Duration,
    /// Pause between polls of the flush after a readout mode change.
    pub(crate) poll: Duration,
    /// How long after a move command the old position may still be reported.
    pub(crate) move_grace: Duration,
    /// Longest wheel move.
    pub(crate) motion: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            image: Duration::from_secs(180),
            poll: Duration::from_millis(50),
            move_grace: Duration::from_millis(500),
            motion: Duration::from_secs(120),
        }
    }
}

/// A discovered device.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    /// File name of the library's list; it may change when devices are replugged.
    pub(crate) file: String,
    pub(crate) model: String,
    /// Serial number, the stable part of the descriptor id.
    pub(crate) identity: String,
}

pub(crate) struct Session<S> {
    pub(crate) found: Found,
    pub(crate) device: Handle,
    pub(crate) state: S,
}

pub(crate) type Loader = Box<dyn Fn() -> DeviceResult<Box<dyn Api>> + Send>;

pub(crate) struct Hub<S> {
    load: Loader,
    api: Option<Box<dyn Api>>,
    domain: i32,
    /// Keyed by the token of the owning driver.
    pub(crate) sessions: HashMap<u64, Session<S>>,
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

/// Reads the identity of an open device; without a serial number the model has to do.
fn identify(api: &dyn Api, device: Handle, model: &str) -> DeviceResult<String> {
    let serial = api.serial(device)?;
    Ok(slug(if serial.is_empty() { model } else { &serial }))
}

fn close(api: &dyn Api, device: Handle) {
    // A removed device cannot be closed cleanly; nothing else can be done with the error.
    if let Err(error) = api.close(device) {
        tracing::debug!(%error, "FLI close failed");
    }
}

impl<S: 'static> Hub<S> {
    pub(crate) fn new(load: Loader, timing: Timing, domain: i32) -> Self {
        Self {
            load,
            api: None,
            domain,
            sessions: HashMap::new(),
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
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "FLI library missing"))
    }

    /// Lists the devices. A device already open here is reported from its session; another
    /// one is opened briefly to read its serial number.
    pub(crate) fn discover(&mut self) -> DeviceResult<Vec<Found>> {
        let domain = self.domain;
        let entries = self.api()?.list(domain)?;
        let mut found = Vec::new();
        for entry in entries {
            let (file, model) = entry.split_once(';').unwrap_or((&entry, ""));
            if let Some(session) = self.sessions.values().find(|s| s.found.file == file) {
                found.push(session.found.clone());
                continue;
            }
            let api = self.api()?;
            let identity = api.open(file, domain).and_then(|device| {
                let identity = identify(api, device, model);
                close(api, device);
                identity
            });
            match identity {
                Ok(identity) if !identity.is_empty() => found.push(Found {
                    file: file.to_owned(),
                    model: model.to_owned(),
                    identity,
                }),
                Ok(_) => tracing::warn!(file, "skipping an FLI device without identity"),
                Err(error) => {
                    tracing::warn!(file, %error, "skipping an FLI device that cannot be read");
                }
            }
        }
        Ok(found)
    }

    /// Opens the device with `identity` and verifies it is still that device.
    pub(crate) fn open(&mut self, identity: &str) -> DeviceResult<(Found, Handle)> {
        if self.sessions.values().any(|s| s.found.identity == identity) {
            return Err(DeviceError::busy("this FLI device is already open"));
        }
        let mut matches = self
            .discover()?
            .into_iter()
            .filter(|found| found.identity == identity);
        let found = matches.next().ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("FLI device {identity} is not present or is in use"),
            )
        })?;
        if matches.next().is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("several FLI devices report the identity {identity}"),
            ));
        }
        let domain = self.domain;
        let api = self.api()?;
        let device = api.open(&found.file, domain)?;
        match identify(api, device, &found.model) {
            Ok(actual) if actual == identity => Ok((found, device)),
            other => {
                close(api, device);
                other?;
                Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "FLI device identity changed while opening",
                ))
            }
        }
    }

    /// The session of `token`, with the loaded library.
    pub(crate) fn session(
        &mut self,
        token: u64,
    ) -> DeviceResult<(&dyn Api, &mut Session<S>, Timing)> {
        match (self.api.as_deref(), self.sessions.get_mut(&token)) {
            (Some(api), Some(session)) => Ok((api, session, self.timing)),
            _ => Err(DeviceError::not_connected()),
        }
    }

    /// Lets `before` finish with the device, closes it and forgets the session.
    pub(crate) fn release(&mut self, token: u64, before: fn(&dyn Api, Handle, &mut S)) {
        if let Some(mut session) = self.sessions.remove(&token)
            && let Some(api) = self.api.as_deref()
        {
            before(api, session.device, &mut session.state);
            close(api, session.device);
        }
    }
}

/// Releases the session when a driver is dropped without a disconnect.
pub(crate) fn release_on_drop<S: 'static>(
    thread: &Arc<DeviceThread<Hub<S>>>,
    token: u64,
    before: fn(&dyn Api, Handle, &mut S),
) {
    // One poll sends the job to the library thread; the reply is not awaited.
    let _ = thread
        .call(move |hub| {
            hub.release(token, before);
            Ok(())
        })
        .now_or_never();
}
