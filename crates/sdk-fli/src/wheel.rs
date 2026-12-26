// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/FLIFilterWheel.cs

//! FLI filter wheel driver.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus};

use crate::ffi::{Api, Handle};
use crate::hub::{Hub, Session, Timing, release_on_drop};

const MAX_SLOTS: i64 = 64;

/// State of one connected wheel.
pub(crate) struct WheelSession {
    names: Vec<String>,
    motion: Option<(u16, Instant)>,
}

/// The dual `CenterLine` wheels name a position `first/second`; drop the empty halves.
fn clean_name(model: &str, name: &str) -> String {
    if !model.contains("CenterLine") {
        return name.to_owned();
    }
    let used: Vec<&str> = name
        .split('/')
        .filter(|part| !part.is_empty() && !part.eq_ignore_ascii_case("empty"))
        .collect();
    if used.is_empty() {
        "Empty".to_owned()
    } else {
        used.join("/")
    }
}

impl WheelSession {
    fn new(api: &dyn Api, device: Handle, model: &str) -> DeviceResult<Self> {
        let count = api.filter_count(device)?;
        if !(1..=MAX_SLOTS).contains(&count) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "invalid FLI filter count",
            ));
        }
        let names = (0..i32::try_from(count).unwrap_or(0))
            .map(|slot| match api.filter_name(device, slot) {
                Ok(name) if !name.is_empty() => clean_name(model, &name),
                _ => format!("Filter {}", slot + 1),
            })
            .collect();
        Ok(Self {
            names,
            motion: None,
        })
    }

    fn status(
        &mut self,
        api: &dyn Api,
        device: Handle,
        timing: Timing,
    ) -> DeviceResult<FilterWheelStatus> {
        // A wheel that does not know where it is reports an out-of-range position.
        let slot = u16::try_from(api.filter_position(device)?)
            .ok()
            .filter(|slot| usize::from(*slot) < self.names.len());
        let mut moving = slot.is_none();
        if let Some((target, started)) = self.motion {
            let elapsed = started.elapsed();
            if slot == Some(target) {
                self.motion = None;
            } else if moving && elapsed < timing.motion || elapsed < timing.move_grace {
                moving = true;
            } else {
                self.motion = None;
                return Err(if moving {
                    DeviceError::new(
                        ErrorKind::Timeout,
                        "the FLI filter wheel did not finish moving",
                    )
                } else {
                    DeviceError::new(
                        ErrorKind::Driver,
                        "the FLI filter wheel stopped before reaching its slot",
                    )
                });
            }
        }
        let slot = slot.filter(|_| !moving);
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.and_then(|slot| self.names.get(usize::from(slot)).cloned()),
            moving,
        })
    }

    fn set_slot(&mut self, api: &dyn Api, device: Handle, slot: u16) -> DeviceResult<()> {
        if usize::from(slot) >= self.names.len() {
            return Err(DeviceError::invalid(
                "requested slot is outside the FLI filter wheel",
            ));
        }
        api.set_filter_position(device, slot.into())?;
        self.motion = Some((slot, Instant::now()));
        Ok(())
    }
}

fn nothing(_: &dyn Api, _: Handle, _: &mut WheelSession) {}

/// Driver of one FLI filter wheel.
pub(crate) struct Wheel {
    pub(crate) thread: Arc<DeviceThread<Hub<WheelSession>>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
}

impl Wheel {
    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, Handle, &mut WheelSession, Timing) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                let (api, session, timing) = hub.session(token)?;
                f(api, session.device, &mut session.state, timing)
            })
            .await
    }
}

impl Drop for Wheel {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token, nothing);
    }
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| {
                if hub.sessions.contains_key(&token) {
                    return Ok(());
                }
                let (found, device) = hub.open(&identity)?;
                let api = hub.api()?;
                match WheelSession::new(api, device, &found.model) {
                    Ok(state) => {
                        hub.sessions.insert(
                            token,
                            Session {
                                found,
                                device,
                                state,
                            },
                        );
                        Ok(())
                    }
                    Err(error) => {
                        let _ = api.close(device);
                        Err(error)
                    }
                }
            })
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                hub.release(token, nothing);
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        self.with(|_, _, s, _| {
            Ok(FilterWheelCaps {
                names: s.names.clone(),
                focus_offsets: Vec::new(),
            })
        })
        .await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.with(|api, device, s, timing| s.status(api, device, timing))
            .await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.with(move |api, device, s, _| s.set_slot(api, device, slot))
            .await
    }
}
