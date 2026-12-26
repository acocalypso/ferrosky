// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/MoravianIntegratedFilterWheel.cs

//! The filter wheel inside a Moravian camera. It is driven through the camera's instance.
//!
//! The library reports no wheel position or motion, so the slot last commanded is the slot.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus};

use crate::ffi::{Api, BOOL_CONNECTED, Handle, INT_FILTERS};
use crate::hub::{Hub, release_on_drop};

const MAX_SLOTS: i32 = 32;

/// State of one connected wheel.
pub(crate) struct WheelSession {
    identity: String,
    handle: Handle,
    names: Vec<String>,
    /// Unknown after a failed move.
    slot: Option<u16>,
}

impl WheelSession {
    fn new(api: &dyn Api, identity: String, handle: Handle) -> DeviceResult<Self> {
        let slots = api
            .integer(handle, INT_FILTERS)
            .filter(|slots| (1..=MAX_SLOTS).contains(slots))
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Driver,
                    "invalid Moravian filter wheel slot count",
                )
            })?;
        let names = (0..slots.unsigned_abs())
            .map(|index| {
                api.filter(handle, index)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("Slot {}", index + 1))
            })
            .collect();
        // As in the source: initialize the wheel and go to the first slot.
        api.reinit_filter_wheel(handle)?;
        api.set_filter(handle, 0)?;
        Ok(Self {
            identity,
            handle,
            names,
            slot: Some(0),
        })
    }

    fn alive(&self, api: &dyn Api) -> DeviceResult<()> {
        if api.boolean(self.handle, BOOL_CONNECTED) == Some(true) {
            Ok(())
        } else {
            Err(DeviceError::new(
                ErrorKind::Disconnected,
                "the Moravian filter wheel was removed",
            ))
        }
    }

    fn status(&self, api: &dyn Api) -> DeviceResult<FilterWheelStatus> {
        self.alive(api)?;
        let slot = self.slot.ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Driver,
                "the Moravian filter wheel position is unknown; select a filter again",
            )
        })?;
        Ok(FilterWheelStatus {
            slot: Some(slot),
            filter_name: self.names.get(usize::from(slot)).cloned(),
            moving: false,
        })
    }

    fn set_slot(&mut self, api: &dyn Api, slot: u16) -> DeviceResult<()> {
        if usize::from(slot) >= self.names.len() {
            return Err(DeviceError::invalid(
                "requested slot is outside the Moravian filter wheel",
            ));
        }
        self.alive(api)?;
        self.slot = None;
        api.set_filter(self.handle, u32::from(slot))?;
        self.slot = Some(slot);
        Ok(())
    }
}

impl Hub {
    fn connect_wheel(&mut self, token: u64, identity: &str) -> DeviceResult<()> {
        if self.wheel_sessions.contains_key(&token) {
            return Ok(());
        }
        if self.wheel_sessions.values().any(|s| s.identity == identity) {
            return Err(DeviceError::busy(
                "this Moravian filter wheel is already open",
            ));
        }
        let (handle, found) = self.acquire(identity)?;
        let session = if found.has_wheel {
            WheelSession::new(self.api()?, identity.to_owned(), handle)
        } else {
            Err(DeviceError::not_supported(
                "a filter wheel on this Moravian camera",
            ))
        };
        match session {
            Ok(session) => {
                self.wheel_sessions.insert(token, session);
                Ok(())
            }
            Err(error) => {
                self.release_camera(identity);
                Err(error)
            }
        }
    }

    pub(crate) fn close_wheel(&mut self, token: u64) {
        if let Some(session) = self.wheel_sessions.remove(&token) {
            self.release_camera(&session.identity);
        }
    }

    fn wheel(&mut self, token: u64) -> DeviceResult<(&dyn Api, &mut WheelSession)> {
        match (self.api.as_deref(), self.wheel_sessions.get_mut(&token)) {
            (Some(api), Some(session)) => Ok((api, session)),
            _ => Err(DeviceError::not_connected()),
        }
    }
}

/// Driver of one integrated filter wheel.
pub(crate) struct Wheel {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
}

impl Drop for Wheel {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token);
    }
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| hub.connect_wheel(token, &identity))
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                hub.close_wheel(token);
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (_, session) = hub.wheel(token)?;
                Ok(FilterWheelCaps {
                    names: session.names.clone(),
                    focus_offsets: Vec::new(),
                })
            })
            .await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session) = hub.wheel(token)?;
                session.status(api)
            })
            .await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session) = hub.wheel(token)?;
                session.set_slot(api, slot)
            })
            .await
    }
}
