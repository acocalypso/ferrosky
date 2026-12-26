// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/SBIGFilterWheel.cs

//! The filter wheel attached to an SBIG camera, driven through the camera's driver instance.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus};

use crate::ffi::{Api, CFW_BUSY, CFW_GOTO, CFW_IDLE, CFW_QUERY, CfwResult};
use crate::hub::{Hub, Timing, on_instance, release_on_drop};

/// State of one connected wheel.
pub(crate) struct WheelSession {
    identity: String,
    slots: u16,
    /// Slot last commanded; some models cannot report their position.
    last: Option<u16>,
    motion: Option<(u16, Instant)>,
}

fn slot_name(slot: u16) -> String {
    format!("Slot {}", u32::from(slot) + 1)
}

fn query(api: &dyn Api) -> DeviceResult<CfwResult> {
    let result = api.filter_wheel(CFW_QUERY, 0)?;
    if result.error > 1 {
        // 1 is "busy"; everything above is a fault of the wheel.
        return Err(DeviceError::new(
            ErrorKind::Driver,
            format!("SBIG filter wheel error {}", result.error),
        ));
    }
    Ok(result)
}

impl WheelSession {
    fn status(&mut self, api: &dyn Api, timing: Timing) -> DeviceResult<FilterWheelStatus> {
        let result = query(api)?;
        let reported = result.position.checked_sub(1).filter(|s| *s < self.slots);
        let busy = result.status == CFW_BUSY;
        let slot = reported.or_else(|| {
            (result.position == 0 && result.status == CFW_IDLE)
                .then_some(self.last)
                .flatten()
        });
        let mut moving = busy || slot.is_none();
        if let Some((target, started)) = self.motion {
            let elapsed = started.elapsed();
            if !moving && slot == Some(target) {
                self.motion = None;
            } else if moving && elapsed < timing.motion || elapsed < timing.move_grace {
                moving = true;
            } else {
                self.motion = None;
                self.last = None;
                return Err(if moving {
                    DeviceError::new(
                        ErrorKind::Timeout,
                        "the SBIG filter wheel did not finish moving",
                    )
                } else {
                    DeviceError::new(
                        ErrorKind::Driver,
                        "the SBIG filter wheel stopped before reaching its slot",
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
                "requested slot is outside the SBIG filter wheel",
            ));
        }
        // SBIG positions start at 1.
        api.filter_wheel(CFW_GOTO, slot + 1)?;
        self.last = Some(slot);
        self.motion = Some((slot, Instant::now()));
        Ok(())
    }
}

impl Hub {
    fn connect_wheel(&mut self, token: u64, identity: &str) -> DeviceResult<()> {
        if self.wheel_sessions.contains_key(&token) {
            return Ok(());
        }
        if self.wheel_sessions.values().any(|s| s.identity == identity) {
            return Err(DeviceError::busy("this SBIG filter wheel is already open"));
        }
        let Some(slots) = self.acquire(identity)?.slots else {
            self.release_device(identity);
            return Err(DeviceError::not_supported(
                "a filter wheel on this SBIG camera",
            ));
        };
        self.wheel_sessions.insert(
            token,
            WheelSession {
                identity: identity.to_owned(),
                slots,
                last: None,
                motion: None,
            },
        );
        Ok(())
    }

    pub(crate) fn close_wheel(&mut self, token: u64) {
        if let Some(session) = self.wheel_sessions.remove(&token) {
            self.release_device(&session.identity);
        }
    }

    fn with_wheel<R>(
        &mut self,
        token: u64,
        f: impl FnOnce(&dyn Api, &mut WheelSession, Timing) -> DeviceResult<R>,
    ) -> DeviceResult<R> {
        let timing = self.timing;
        let mut session = self
            .wheel_sessions
            .remove(&token)
            .ok_or_else(DeviceError::not_connected)?;
        let result = self
            .instance(&session.identity)
            .and_then(|(api, handle)| on_instance(api, handle, || f(api, &mut session, timing)));
        self.wheel_sessions.insert(token, session);
        result
    }
}

/// Driver of one SBIG filter wheel.
pub(crate) struct Wheel {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) timing: Timing,
}

impl Wheel {
    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, &mut WheelSession, Timing) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.thread.call(move |hub| hub.with_wheel(token, f)).await
    }

    /// Waits for a calibrating wheel and sends a wheel of unknown position to the first slot.
    async fn settle(&self) -> DeviceResult<()> {
        let started = Instant::now();
        loop {
            let result = self.with(|api, _, _| query(api)).await?;
            if result.position != 0 {
                return Ok(());
            }
            if result.status != CFW_BUSY {
                return self.with(|api, s, _| s.set_slot(api, 0)).await;
            }
            if started.elapsed() >= self.timing.calibration {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the SBIG filter wheel stays busy",
                ));
            }
            // The other devices can use the driver thread meanwhile.
            tokio::time::sleep(self.timing.poll).await;
        }
    }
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
            .await?;
        let settled = self.settle().await;
        if settled.is_err() {
            let _ = self.disconnect().await;
        }
        settled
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
        self.with(|_, s, _| {
            Ok(FilterWheelCaps {
                names: (0..s.slots).map(slot_name).collect(),
                focus_offsets: Vec::new(),
            })
        })
        .await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.with(|api, s, timing| s.status(api, timing)).await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.with(move |api, s, _| s.set_slot(api, slot)).await
    }
}
