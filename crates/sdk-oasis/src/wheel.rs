// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFilterWheel/OasisFilterWheel.cs

//! Oasis filter wheels.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceProperty, DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus,
    PropertyType,
};
use serde_json::{Map, Value, json};

use crate::ffi::{self, WheelApi, WheelStatusRaw};
use crate::hub::{Hub, Session, Timing, firmware_text, release_on_drop};

pub(crate) type WheelHub = Hub<dyn WheelApi, WheelState>;

const MAX_SLOTS: i32 = 64;

#[derive(Default)]
pub(crate) struct WheelState {
    names: Vec<String>,
    focus_offsets: Vec<i32>,
    motion: Option<Motion>,
    calibration: Option<Calibration>,
}

/// A commanded move to a 0-based slot.
struct Motion {
    target: u16,
    started: Instant,
}

struct Calibration {
    /// Slot to return to afterwards.
    restore: Option<u16>,
    started: Instant,
    seen_busy: bool,
}

/// The 0-based slot, `None` when the wheel does not know its position.
fn slot_of(raw: &WheelStatusRaw, slots: usize) -> DeviceResult<Option<u16>> {
    if raw.filter_position == 0 {
        return Ok(None);
    }
    u16::try_from(raw.filter_position - 1)
        .ok()
        .filter(|slot| usize::from(*slot) < slots)
        .map(Some)
        .ok_or_else(|| DeviceError::new(ErrorKind::Driver, "invalid Oasis filter wheel position"))
}

fn open(hub: &mut WheelHub, token: u64, identity: &str) -> DeviceResult<()> {
    if hub.sessions.contains_key(&token) {
        return Ok(());
    }
    let found = hub.open(identity)?;
    hub.sessions.insert(
        token,
        Session {
            found,
            state: WheelState::default(),
        },
    );
    Ok(())
}

/// Whether the wheel has finished its start-up motion.
fn ready(hub: &mut WheelHub, token: u64) -> DeviceResult<bool> {
    let (api, session, _) = hub.session(token)?;
    Ok(api.status(session.found.id)?.filter_status == ffi::STATUS_IDLE)
}

fn initialize(hub: &mut WheelHub, token: u64) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    if !session.state.names.is_empty() {
        return Ok(());
    }
    let id = session.found.id;
    let slots = api.slot_count(id)?;
    if !(1..=MAX_SLOTS).contains(&slots) {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "invalid Oasis filter wheel slot count",
        ));
    }
    let names = (1..=slots)
        .map(|slot| {
            let name = api.slot_name(id, slot)?;
            Ok(if name.is_empty() {
                format!("Filter {slot}")
            } else {
                name
            })
        })
        .collect::<DeviceResult<Vec<_>>>()?;
    let count = names.len();
    session.state.focus_offsets = match api.focus_offsets(id, count) {
        Ok(offsets) => offsets,
        Err(error) if error.kind == ErrorKind::Disconnected => return Err(error),
        Err(error) => {
            tracing::warn!(%error, "Oasis focus offsets unavailable");
            Vec::new()
        }
    };
    // PI.N.S. selects the first slot when the wheel does not switch by itself at power-on.
    if slot_of(&api.status(id)?, count)?.is_none() {
        api.set_position(id, 1)?;
        session.state.motion = Some(Motion {
            target: 0,
            started: Instant::now(),
        });
    }
    session.state.names = names;
    Ok(())
}

fn capabilities(hub: &mut WheelHub, token: u64) -> DeviceResult<FilterWheelCaps> {
    let (_, session, _) = hub.session(token)?;
    Ok(FilterWheelCaps {
        names: session.state.names.clone(),
        focus_offsets: session.state.focus_offsets.clone(),
    })
}

fn busy_status() -> FilterWheelStatus {
    FilterWheelStatus {
        moving: true,
        ..FilterWheelStatus::default()
    }
}

fn status(hub: &mut WheelHub, token: u64) -> DeviceResult<FilterWheelStatus> {
    let (api, session, timing) = hub.session(token)?;
    let id = session.found.id;
    let state = &mut session.state;
    let raw = api.status(id)?;
    let idle = raw.filter_status == ffi::STATUS_IDLE;
    let now = Instant::now();
    if let Some(calibration) = &mut state.calibration {
        let elapsed = now.saturating_duration_since(calibration.started);
        calibration.seen_busy |= !idle;
        if !idle || !calibration.seen_busy && elapsed < timing.grace {
            if elapsed < timing.calibration {
                return Ok(busy_status());
            }
            state.calibration = None;
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "Oasis filter wheel calibration did not finish",
            ));
        }
        let restore = calibration.restore;
        state.calibration = None;
        if let Some(target) = restore {
            api.set_position(id, i32::from(target) + 1)?;
            state.motion = Some(Motion {
                target,
                started: now,
            });
            return Ok(busy_status());
        }
    }
    let slot = slot_of(&raw, state.names.len())?;
    if observe(&mut state.motion, idle, slot, timing, now)? {
        return Ok(busy_status());
    }
    let slot = if idle { slot } else { None };
    Ok(FilterWheelStatus {
        slot,
        filter_name: slot.and_then(|slot| state.names.get(usize::from(slot)).cloned()),
        moving: !idle,
    })
}

/// Whether a commanded move is still pending; fails if it did not arrive.
fn observe(
    slot: &mut Option<Motion>,
    idle: bool,
    position: Option<u16>,
    timing: Timing,
    now: Instant,
) -> DeviceResult<bool> {
    let Some(motion) = slot.as_ref() else {
        return Ok(false);
    };
    if idle && position == Some(motion.target) {
        *slot = None;
        return Ok(false);
    }
    let elapsed = now.saturating_duration_since(motion.started);
    if elapsed < timing.grace || !idle && elapsed < timing.motion {
        return Ok(true);
    }
    *slot = None;
    Err(if idle {
        DeviceError::new(
            ErrorKind::Driver,
            "Oasis filter wheel stopped before reaching its slot",
        )
    } else {
        DeviceError::new(
            ErrorKind::Timeout,
            "Oasis filter wheel did not finish moving",
        )
    })
}

/// Fails while the wheel is moving or calibrating.
fn require_idle(api: &dyn WheelApi, id: i32, state: &WheelState) -> DeviceResult<WheelStatusRaw> {
    let raw = api.status(id)?;
    if state.calibration.is_some() || raw.filter_status != ffi::STATUS_IDLE {
        return Err(DeviceError::busy("Oasis filter wheel is busy"));
    }
    Ok(raw)
}

fn set_slot(hub: &mut WheelHub, token: u64, slot: u16) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    if usize::from(slot) >= session.state.names.len() {
        return Err(DeviceError::invalid(
            "requested slot is outside the Oasis filter wheel",
        ));
    }
    require_idle(api, id, &session.state)?;
    // Sent once; a lost reply is reported and never repeated.
    session.state.motion = None;
    api.set_position(id, i32::from(slot) + 1)?;
    session.state.motion = Some(Motion {
        target: slot,
        started: Instant::now(),
    });
    Ok(())
}

fn properties(hub: &mut WheelHub, token: u64) -> DeviceResult<Vec<DeviceProperty>> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    let raw = api.status(id)?;
    let property =
        |name: &str, label: &str, ty, value: Value, writable, unit: Option<&str>| DeviceProperty {
            name: name.into(),
            label: label.into(),
            ty,
            value,
            writable,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: unit.map(Into::into),
        };
    Ok(vec![
        property(
            "calibrate",
            "Calibrate",
            PropertyType::Boolean,
            json!(session.state.calibration.is_some()),
            true,
            None,
        ),
        property(
            "boardTemperature",
            "Board temperature",
            PropertyType::Number,
            json!(f64::from(raw.temperature) / 100.0),
            false,
            Some("°C"),
        ),
        property(
            "firmware",
            "Firmware",
            PropertyType::String,
            json!(firmware_text(api.version(id)?.firmware)),
            false,
            None,
        ),
    ])
}

fn set_properties(hub: &mut WheelHub, token: u64, values: &Map<String, Value>) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    if let Some(name) = values.keys().find(|name| *name != "calibrate") {
        return Err(DeviceError::invalid(format!(
            "unknown or read-only Oasis filter wheel property {name}"
        )));
    }
    let Some(value) = values.get("calibrate") else {
        return Ok(());
    };
    if !value
        .as_bool()
        .ok_or_else(|| DeviceError::invalid("calibrate requires a boolean"))?
    {
        return Ok(());
    }
    let raw = require_idle(api, id, &session.state)?;
    let restore = slot_of(&raw, session.state.names.len())?;
    session.state.motion = None;
    api.calibrate(id)?;
    session.state.calibration = Some(Calibration {
        restore,
        started: Instant::now(),
        seen_busy: false,
    });
    Ok(())
}

pub(crate) struct Wheel {
    pub(crate) thread: Arc<DeviceThread<WheelHub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) timing: Timing,
}

impl Drop for Wheel {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token);
    }
}

impl Wheel {
    /// Waits for the start-up motion without occupying the library thread.
    async fn wait_until_ready(&self) -> DeviceResult<()> {
        let token = self.token;
        let started = Instant::now();
        while !self.thread.call(move |hub| ready(hub, token)).await? {
            if started.elapsed() >= self.timing.calibration {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "Oasis filter wheel did not finish initialization",
                ));
            }
            tokio::time::sleep(self.timing.poll).await;
        }
        self.thread.call(move |hub| initialize(hub, token)).await
    }
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| open(hub, token, &identity))
            .await?;
        let prepared = self.wait_until_ready().await;
        if prepared.is_err() {
            self.disconnect().await?;
        }
        prepared
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                hub.release(token);
                Ok(())
            })
            .await
    }
    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let token = self.token;
        self.thread.call(move |hub| capabilities(hub, token)).await
    }
    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let token = self.token;
        self.thread.call(move |hub| status(hub, token)).await
    }
    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| set_slot(hub, token, slot))
            .await
    }
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let token = self.token;
        self.thread.call(move |hub| properties(hub, token)).await
    }
    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| set_properties(hub, token, &values))
            .await
    }
}
