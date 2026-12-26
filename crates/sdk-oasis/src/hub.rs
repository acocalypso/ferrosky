// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! State owned by one library thread: the library and the devices open through it.
//!
//! One thread per vendor library keeps discovery from closing a device another caller has
//! open, because the vendor API addresses devices by a process-wide integer id.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use futures::FutureExt;

use crate::ffi::DeviceApi;

/// Time limits of motion and initialisation.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// How long after a command an idle reading may still mean "not started yet".
    pub(crate) grace: Duration,
    /// How long a focuser may report motion without its position changing.
    pub(crate) stuck: Duration,
    /// Longest wheel move.
    pub(crate) motion: Duration,
    /// Longest wheel start-up or calibration.
    pub(crate) calibration: Duration,
    /// Pause between wheel start-up polls.
    pub(crate) poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            grace: Duration::from_millis(500),
            stuck: Duration::from_secs(60),
            motion: Duration::from_secs(120),
            calibration: Duration::from_secs(180),
            poll: Duration::from_millis(100),
        }
    }
}

/// A discovered device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) id: i32,
    /// Stable part of the descriptor id.
    pub(crate) identity: String,
    pub(crate) name: String,
}

type Loader<A> = Box<dyn Fn() -> DeviceResult<Box<A>> + Send>;

pub(crate) struct Session<S> {
    pub(crate) found: Found,
    pub(crate) state: S,
}

pub(crate) struct Hub<A: ?Sized, S> {
    load: Loader<A>,
    api: Option<Box<A>>,
    /// Keyed by the token of the owning driver.
    pub(crate) sessions: HashMap<u64, Session<S>>,
    pub(crate) timing: Timing,
}

impl<A: DeviceApi + ?Sized + 'static, S: 'static> Hub<A, S> {
    pub(crate) fn new(load: Loader<A>, timing: Timing) -> Self {
        Self {
            load,
            api: None,
            sessions: HashMap::new(),
            timing,
        }
    }

    /// Loads the library on first use; a failure is retried on the next call.
    pub(crate) fn api(&mut self) -> DeviceResult<&A> {
        if self.api.is_none() {
            self.api = Some((self.load)()?);
        }
        self.api
            .as_deref()
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "Oasis library missing"))
    }

    /// The session of `token`, with the loaded library.
    pub(crate) fn session(&mut self, token: u64) -> DeviceResult<(&A, &mut Session<S>, Timing)> {
        match (self.api.as_deref(), self.sessions.get_mut(&token)) {
            (Some(api), Some(session)) => Ok((api, session, self.timing)),
            _ => Err(DeviceError::not_connected()),
        }
    }

    /// Lists the devices. A device already open here is reported from its session.
    pub(crate) fn discover(&mut self) -> DeviceResult<Vec<Found>> {
        let ids = self.api()?.scan()?;
        let mut found: Vec<Found> = Vec::new();
        for id in ids {
            if let Some(session) = self.sessions.values().find(|s| s.found.id == id) {
                found.push(session.found.clone());
                continue;
            }
            match probe(self.api()?, id) {
                Ok(device) => found.push(device),
                Err(error) => {
                    tracing::warn!(id, %error, "skipping an Oasis device that cannot be read");
                }
            }
        }
        Ok(found)
    }

    /// Opens the device with `identity` and verifies it is still that device.
    pub(crate) fn open(&mut self, identity: &str) -> DeviceResult<Found> {
        let mut matches = self
            .discover()?
            .into_iter()
            .filter(|found| found.identity == identity);
        let found = matches.next().ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("Oasis device {identity} is not present or is in use"),
            )
        })?;
        if matches.next().is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("several Oasis devices are {identity}; give them different names"),
            ));
        }
        if self.sessions.values().any(|s| s.found.id == found.id) {
            return Err(DeviceError::busy("this Oasis device is already open"));
        }
        let api = self.api()?;
        api.open(found.id)?;
        match describe(api, found.id) {
            Ok(actual) if actual.identity == identity => Ok(actual),
            other => {
                close(api, found.id);
                other?;
                Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "Oasis device identity changed while opening",
                ))
            }
        }
    }

    /// Closes the vendor device and forgets the session.
    pub(crate) fn release(&mut self, token: u64) {
        if let Some(session) = self.sessions.remove(&token)
            && let Some(api) = self.api.as_deref()
        {
            close(api, session.found.id);
        }
    }
}

fn close<A: DeviceApi + ?Sized>(api: &A, id: i32) {
    // A removed device cannot be closed cleanly; nothing else can be done with the error.
    if let Err(error) = api.close(id) {
        tracing::debug!(id, %error, "Oasis close failed");
    }
}

fn probe<A: DeviceApi + ?Sized>(api: &A, id: i32) -> DeviceResult<Found> {
    api.open(id)?;
    let found = describe(api, id);
    close(api, id);
    found
}

/// Reads the identity of an open device.
fn describe<A: DeviceApi + ?Sized>(api: &A, id: i32) -> DeviceResult<Found> {
    let model = api.model(id)?;
    let alias = api.friendly_name(id)?;
    let identity = match api.serial(id)? {
        Some(serial) if serial.is_empty() => {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "Oasis device reports no serial number",
            ));
        }
        Some(serial) => slug(&serial),
        None => slug(&format!("{model}.{alias}")),
    };
    let name = if alias.is_empty() {
        model
    } else {
        format!("{model} ({alias})")
    };
    Ok(Found { id, identity, name })
}

fn slug(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn firmware_text(firmware: u32) -> String {
    let [major, minor, patch, _] = firmware.to_be_bytes();
    format!("{major}.{minor}.{patch}")
}

/// Releases the session when a driver is dropped without a disconnect.
pub(crate) fn release_on_drop<A, S>(thread: &Arc<DeviceThread<Hub<A, S>>>, token: u64)
where
    A: DeviceApi + ?Sized + 'static,
    S: 'static,
{
    // One poll sends the job to the library thread; the reply is not awaited.
    let _ = thread
        .call(move |hub| {
            hub.release(token);
            Ok(())
        })
        .now_or_never();
}
