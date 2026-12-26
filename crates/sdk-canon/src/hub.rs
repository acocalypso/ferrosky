// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/EDCamera.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/EDSDK/EDSDKLocal.cs

//! State owned by the library's thread: the library, the opened cameras and what their models
//! showed so far.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::SensorType;

use crate::ffi::{Api, EdsError, Event, PROP_BODY_ID};
use crate::session::{Decode, Opened, Session, Timing, dismiss, lost, pause};

pub(crate) type Loader = Box<dyn Fn() -> DeviceResult<Box<dyn Api>> + Send>;
/// Loads the RAW decoder when a camera connects.
pub(crate) type LoadDecoder = Box<dyn Fn() -> io::Result<Decode> + Send>;

/// A discovered camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) identity: String,
    pub(crate) name: String,
}

/// What the RAW files of a model showed, for the next connection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sensor {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bit_depth: u8,
    pub(crate) layout: SensorType,
}

pub(crate) struct Hub {
    load: Loader,
    load_decoder: LoadDecoder,
    api: Option<Box<dyn Api>>,
    /// Keyed by the token of the owning driver.
    sessions: HashMap<u64, Session>,
    pub(crate) sensors: HashMap<String, Sensor>,
    timing: Timing,
}

/// The serial number as part of an ID.
fn slug(serial: &str) -> String {
    serial
        .trim()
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

impl Hub {
    pub(crate) fn new(load: Loader, load_decoder: LoadDecoder, timing: Timing) -> Self {
        Self {
            load,
            load_decoder,
            api: None,
            sessions: HashMap::new(),
            sensors: HashMap::new(),
            timing,
        }
    }

    /// Loads the library on first use; a failure is retried on the next call.
    pub(crate) fn ensure_loaded(&mut self) -> DeviceResult<()> {
        if self.api.is_none() {
            self.api = Some((self.load)()?);
        }
        Ok(())
    }

    /// Lets the library deliver events, hands them to the cameras and does what is due.
    pub(crate) fn poll(&mut self) {
        let Some(api) = self.api.as_deref() else {
            return;
        };
        api.pump();
        for (camera, event) in api.events() {
            if let Some(session) = self.sessions.values_mut().find(|s| s.camera == camera) {
                session.handle(api, event);
            } else if let Event::Transfer(image) = event {
                dismiss(api, image);
            }
        }
        for session in self.sessions.values_mut() {
            session.tick(api);
        }
    }

    /// Lists the cameras, and leaves the session of the camera `wanted` open.
    ///
    /// The serial number can only be read in a session. A camera already open here is reported
    /// from its session.
    fn scan(&mut self, wanted: Option<&str>) -> DeviceResult<(Vec<Found>, Option<Opened>)> {
        self.ensure_loaded()?;
        self.poll();
        let api = self.api.as_deref().ok_or_else(DeviceError::not_connected)?;
        let listed = api
            .cameras()
            .map_err(|error| error.during("list the Canon cameras"))?;
        let mut found: Vec<Found> = Vec::new();
        let mut opened = None;
        let mut claimed = None;
        for entry in listed {
            if let Some(session) = self
                .sessions
                .values()
                .find(|s| !s.lost && (s.camera == entry.camera || s.port == entry.port))
            {
                found.push(Found {
                    identity: session.identity.clone(),
                    name: session.model.clone(),
                });
                api.release(entry.camera);
                continue;
            }
            if let Err(error) = api.open_session(entry.camera) {
                tracing::warn!(camera = entry.name, %error, "cannot open a Canon camera");
                if error == EdsError::PORT_IN_USE {
                    claimed = Some(error);
                }
                api.release(entry.camera);
                continue;
            }
            let identity = match api.text(entry.camera, PROP_BODY_ID) {
                Ok(serial) => slug(&serial),
                Err(error) => {
                    tracing::warn!(camera = entry.name, %error, "cannot read the serial number");
                    String::new()
                }
            };
            if !identity.is_empty() {
                found.push(Found {
                    identity: identity.clone(),
                    name: entry.name.clone(),
                });
                if opened.is_none() && wanted == Some(identity.as_str()) {
                    opened = Some(Opened {
                        camera: entry.camera,
                        identity,
                        model: entry.name,
                        port: entry.port,
                    });
                    continue;
                }
            }
            if let Err(error) = api.close_session(entry.camera) {
                tracing::debug!(%error, "cannot close the session of a camera");
            }
            api.release(entry.camera);
        }
        // The held camera explains why the list is empty, or the wanted one is missing.
        let missing = wanted.map_or(found.is_empty(), |_| opened.is_none());
        match claimed {
            Some(error) if missing => Err(error.during("open the camera")),
            _ => Ok((found, opened)),
        }
    }

    pub(crate) fn cameras(&mut self) -> DeviceResult<Vec<Found>> {
        self.scan(None).map(|(found, _)| found)
    }

    pub(crate) fn connect(
        &mut self,
        token: u64,
        identity: &str,
        clock: Arc<dyn Clock>,
        mirror_delay: Duration,
    ) -> DeviceResult<()> {
        if let Some(session) = self.sessions.get(&token) {
            if !session.lost {
                return Ok(());
            }
            self.close(token);
        }
        if self
            .sessions
            .values()
            .any(|s| s.identity == identity && !s.lost)
        {
            return Err(DeviceError::busy("this Canon camera is already open"));
        }
        let decode = (self.load_decoder)().map_err(|error| {
            DeviceError::new(
                ErrorKind::NotSupported,
                format!("the images of this camera need LibRaw to read RAW files: {error}"),
            )
            .with_reason("camera-raw-decoder-missing")
        })?;
        let opened = self.scan(Some(identity))?.1.ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!(
                    "the Canon camera {identity} was not found; check that it is switched on and \
                     connected by USB"
                ),
            )
        })?;
        let api = self.api.as_deref().ok_or_else(DeviceError::not_connected)?;
        let mut session = Session::new(opened, decode, clock, mirror_delay, self.timing);
        match session.prepare(api) {
            Ok(()) => {
                self.sessions.insert(token, session);
                Ok(())
            }
            Err(error) => {
                session.lost = error.kind == ErrorKind::Disconnected;
                session.close(api);
                Err(error)
            }
        }
    }

    /// Ends the exposure and the session of a driver.
    pub(crate) fn close(&mut self, token: u64) {
        self.poll();
        let Some(api) = self.api.as_deref() else {
            return;
        };
        let Some(session) = self.sessions.get_mut(&token) else {
            return;
        };
        if !session.lost
            && let Err(error) = session.abort(api)
        {
            tracing::warn!(%error, "cannot end the exposure");
        }
        // The camera is still busy with the image of the aborted exposure.
        let end = Instant::now() + self.timing.closing;
        while self
            .sessions
            .get(&token)
            .is_some_and(|s| !s.lost && !s.is_settled())
            && Instant::now() < end
        {
            if let Some(api) = self.api.as_deref() {
                pause(api, Duration::from_millis(10));
            }
            self.poll();
        }
        if let (Some(api), Some(session)) = (self.api.as_deref(), self.sessions.remove(&token)) {
            session.close(api);
        }
    }

    pub(crate) fn with<R>(
        &mut self,
        token: u64,
        f: impl FnOnce(&dyn Api, &mut Session, &mut HashMap<String, Sensor>) -> DeviceResult<R>,
    ) -> DeviceResult<R> {
        // Calls may follow each other so closely that the idle hook never runs.
        self.poll();
        let api = self.api.as_deref().ok_or_else(DeviceError::not_connected)?;
        let session = self
            .sessions
            .get_mut(&token)
            .ok_or_else(DeviceError::not_connected)?;
        if session.lost {
            return Err(lost());
        }
        let result = f(api, session, &mut self.sensors);
        if let Err(error) = &result {
            session.lost |= error.kind == ErrorKind::Disconnected;
        }
        result
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let tokens: Vec<u64> = self.sessions.keys().copied().collect();
        for token in tokens {
            self.close(token);
        }
    }
}
