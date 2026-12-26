// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/AtikFilterWheel.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/AtikFilterWheelBase.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/AtikInternalFilterWheel.cs

//! EFW and internal filter wheel driver.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus};

use crate::ffi::{Api, Handle};
use crate::hub::{Hub, Timing, WheelRef, release_on_drop};

const MAX_SLOTS: i32 = 32;

/// State of one connected wheel.
pub(crate) struct WheelSession {
    pub(crate) wheel: WheelRef,
    /// The EFW handle, or the handle of the camera that holds the wheel.
    handle: Handle,
    slots: u16,
    motion: Option<(u16, Instant)>,
}

fn slot_name(slot: u16) -> String {
    format!("Slot {}", u32::from(slot) + 1)
}

impl WheelSession {
    /// Position and whether the wheel moves.
    fn read(&self, api: &dyn Api) -> DeviceResult<(i32, bool)> {
        let connected = match self.wheel {
            WheelRef::Efw(_) => api.efw_is_connected(self.handle),
            WheelRef::Internal(_) => api.is_connected(self.handle),
        };
        if !connected {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "the Atik filter wheel was removed",
            ));
        }
        match self.wheel {
            WheelRef::Efw(_) => api.efw_position(self.handle),
            WheelRef::Internal(_) => api
                .internal_wheel(self.handle)
                .map(|info| (info.position, info.moving)),
        }
    }

    fn status(&mut self, api: &dyn Api, timing: Timing) -> DeviceResult<FilterWheelStatus> {
        let (position, native_moving) = self.read(api)?;
        let slot = u16::try_from(position)
            .ok()
            .filter(|slot| *slot < self.slots);
        let mut moving = native_moving || slot.is_none();
        if let Some((target, started)) = self.motion {
            let elapsed = started.elapsed();
            if !moving && slot == Some(target) {
                self.motion = None;
            } else if moving && elapsed < timing.motion || elapsed < timing.move_grace {
                moving = true;
            } else {
                self.motion = None;
                return Err(if moving {
                    DeviceError::new(
                        ErrorKind::Timeout,
                        "the Atik filter wheel did not finish moving",
                    )
                } else {
                    DeviceError::new(
                        ErrorKind::Driver,
                        "the Atik filter wheel stopped before reaching its slot",
                    )
                });
            }
        }
        let slot = slot.filter(|_| !moving);
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.map(slot_name),
            moving,
        })
    }

    fn set_slot(&mut self, api: &dyn Api, slot: u16) -> DeviceResult<()> {
        if slot >= self.slots {
            return Err(DeviceError::invalid(
                "requested slot is outside the Atik filter wheel",
            ));
        }
        match self.wheel {
            WheelRef::Efw(_) => api.efw_move(self.handle, i32::from(slot))?,
            WheelRef::Internal(_) => api.move_internal_wheel(self.handle, i32::from(slot))?,
        }
        self.motion = Some((slot, Instant::now()));
        Ok(())
    }
}

impl Hub {
    fn connect_wheel(&mut self, token: u64, wheel: &WheelRef) -> DeviceResult<()> {
        if self.wheel_sessions.contains_key(&token) {
            return Ok(());
        }
        if self.wheel_sessions.values().any(|s| s.wheel == *wheel) {
            return Err(DeviceError::busy("this Atik filter wheel is already open"));
        }
        let (handle, slots) = match wheel {
            WheelRef::Efw(identity) => {
                let handle = self.open_efw(identity)?;
                (handle, self.api()?.efw_slots(handle))
            }
            WheelRef::Internal(identity) => {
                let (handle, _) = self.acquire(identity)?;
                (
                    handle,
                    self.api()?.internal_wheel(handle).map(|info| info.slots),
                )
            }
        };
        let slots = slots.and_then(|slots| {
            u16::try_from(slots)
                .ok()
                .filter(|_| (1..=MAX_SLOTS).contains(&slots))
                .ok_or_else(|| {
                    DeviceError::new(ErrorKind::Driver, "invalid Atik filter wheel slot count")
                })
        });
        let (slots, result) = match slots {
            Ok(slots) => (slots, Ok(())),
            Err(error) => (0, Err(error)),
        };
        self.wheel_sessions.insert(
            token,
            WheelSession {
                wheel: wheel.clone(),
                handle,
                slots,
                motion: None,
            },
        );
        if result.is_err() {
            self.close_wheel(token);
        }
        result
    }

    pub(crate) fn close_wheel(&mut self, token: u64) {
        let Some(session) = self.wheel_sessions.remove(&token) else {
            return;
        };
        match &session.wheel {
            WheelRef::Efw(_) => {
                if let Some(api) = self.api.as_deref() {
                    api.efw_disconnect(session.handle);
                }
            }
            WheelRef::Internal(identity) => self.release_camera(identity),
        }
    }

    fn wheel(&mut self, token: u64) -> DeviceResult<(&dyn Api, &mut WheelSession, Timing)> {
        match (self.api.as_deref(), self.wheel_sessions.get_mut(&token)) {
            (Some(api), Some(session)) => Ok((api, session, self.timing)),
            _ => Err(DeviceError::not_connected()),
        }
    }
}

/// Driver of one Atik filter wheel.
pub(crate) struct Wheel {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) target: WheelRef,
}

impl Drop for Wheel {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token);
    }
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, wheel) = (self.token, self.target.clone());
        self.thread
            .call(move |hub| hub.connect_wheel(token, &wheel))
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
                let (_, session, _) = hub.wheel(token)?;
                Ok(FilterWheelCaps {
                    names: (0..session.slots).map(slot_name).collect(),
                    focus_offsets: Vec::new(),
                })
            })
            .await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session, timing) = hub.wheel(token)?;
                session.status(api, timing)
            })
            .await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session, _) = hub.wheel(token)?;
                session.set_slot(api, slot)
            })
            .await
    }
}
