// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFocuser/OasisFocuser.cs

//! Oasis focusers.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceProperty, DeviceThread, FocuserCaps, FocuserDriver, FocuserStatus, PropertyType,
};
use serde_json::{Map, Value, json};

use crate::ffi::{self, FocuserApi, FocuserConfig, FocuserStatusRaw};
use crate::hub::{Hub, Timing, firmware_text, release_on_drop};

pub(crate) type FocuserHub = Hub<dyn FocuserApi, FocuserState>;

const BACKLASH_DIRECTIONS: [&str; 2] = ["in", "out"];

pub(crate) struct FocuserState {
    motion: Option<Motion>,
    has_probe: bool,
}

struct Motion {
    target: i32,
    started: Instant,
    position: i32,
    changed: Instant,
}

fn max_step(config: &FocuserConfig) -> DeviceResult<i32> {
    if config.max_step <= 0 {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "Oasis focuser reports no maximum position",
        ));
    }
    Ok(config.max_step)
}

fn external_temperature(status: &FocuserStatusRaw) -> Option<f64> {
    (status.temperature_detection != 0 && status.temperature_ext != ffi::TEMPERATURE_INVALID)
        .then(|| f64::from(status.temperature_ext) / 100.0)
}

fn connect(hub: &mut FocuserHub, token: u64, identity: &str) -> DeviceResult<()> {
    if hub.sessions.contains_key(&token) {
        return Ok(());
    }
    let found = hub.open(identity)?;
    let id = found.id;
    hub.sessions.insert(
        token,
        crate::hub::Session {
            found,
            state: FocuserState {
                motion: None,
                has_probe: false,
            },
        },
    );
    let prepared = (|| {
        let (api, session, _) = hub.session(token)?;
        max_step(&api.config(id)?)?;
        // As in PI.N.S.: the second generation keeps a stall flag that must be cleared.
        if api.model(id)?.contains("OasisFocuserRose")
            && let Err(error) = api.clear_stall(id)
        {
            tracing::warn!(%error, "could not clear the Oasis stall flag");
        }
        session.state.has_probe = external_temperature(&api.status(id)?).is_some();
        Ok(())
    })();
    if prepared.is_err() {
        hub.release(token);
    }
    prepared
}

fn disconnect(hub: &mut FocuserHub, token: u64) {
    if let Ok((api, session, _)) = hub.session(token)
        && session.state.motion.is_some()
    {
        stop_best_effort(api, session.found.id);
    }
    hub.release(token);
}

fn stop_best_effort(api: &dyn FocuserApi, id: i32) {
    if let Err(error) = api.stop(id) {
        tracing::warn!(%error, "could not stop the Oasis focuser");
    }
}

fn capabilities(hub: &mut FocuserHub, token: u64) -> DeviceResult<FocuserCaps> {
    let (api, session, _) = hub.session(token)?;
    let max_step = max_step(&api.config(session.found.id)?)?;
    Ok(FocuserCaps {
        absolute: true,
        max_step,
        max_increment: max_step,
        has_temperature: session.state.has_probe,
        ..FocuserCaps::default()
    })
}

fn move_to(hub: &mut FocuserHub, token: u64, position: i32) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    let max = max_step(&api.config(id)?)?;
    if !(0..=max).contains(&position) {
        return Err(DeviceError::invalid(format!(
            "Oasis position {position} outside 0..={max}"
        )));
    }
    let current = api.status(id)?.position;
    // Sent once. If the reply is lost the motor may be running, so stop it instead of
    // repeating the command.
    if let Err(error) = api.move_to(id, position) {
        if matches!(
            error.kind,
            ErrorKind::Timeout | ErrorKind::Disconnected | ErrorKind::Driver
        ) {
            stop_best_effort(api, id);
        }
        session.state.motion = None;
        return Err(error);
    }
    let now = Instant::now();
    session.state.motion = Some(Motion {
        target: position,
        started: now,
        position: current,
        changed: now,
    });
    Ok(())
}

fn status(hub: &mut FocuserHub, token: u64) -> DeviceResult<FocuserStatus> {
    let (api, session, timing) = hub.session(token)?;
    let id = session.found.id;
    let raw = match api.status(id) {
        Ok(raw) => raw,
        Err(error) => {
            // Nobody can watch the move any more, so stop it at once.
            if session.state.motion.take().is_some() {
                stop_best_effort(api, id);
            }
            return Err(error);
        }
    };
    let moving = match observe(&mut session.state.motion, &raw, timing, Instant::now()) {
        Ok(moving) => moving,
        Err(error) => {
            stop_best_effort(api, id);
            return Err(error);
        }
    };
    Ok(FocuserStatus {
        position: raw.position,
        moving,
        temperature_c: external_temperature(&raw),
        temperature_compensation: false,
    })
}

/// Whether the focuser is still on its way; fails if a commanded move did not arrive.
fn observe(
    slot: &mut Option<Motion>,
    raw: &FocuserStatusRaw,
    timing: Timing,
    now: Instant,
) -> DeviceResult<bool> {
    let moving = raw.moving != 0;
    let Some(motion) = slot.as_mut() else {
        return Ok(moving);
    };
    if raw.position != motion.position {
        motion.position = raw.position;
        motion.changed = now;
    }
    if !moving && raw.position == motion.target {
        *slot = None;
        return Ok(false);
    }
    let starting = now.saturating_duration_since(motion.started) < timing.grace;
    let progressing = now.saturating_duration_since(motion.changed) < timing.stuck;
    if starting || moving && progressing {
        return Ok(true);
    }
    let target = motion.target;
    *slot = None;
    Err(if moving {
        DeviceError::new(
            ErrorKind::Timeout,
            format!("Oasis focuser is stuck at {}", raw.position),
        )
    } else {
        let why = if raw.stall_detection != 0 {
            "stalled"
        } else {
            "stopped"
        };
        DeviceError::new(
            ErrorKind::Driver,
            format!(
                "Oasis focuser {why} at {} before reaching {target}",
                raw.position
            ),
        )
    })
}

fn halt(hub: &mut FocuserHub, token: u64) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    api.stop(session.found.id)?;
    session.state.motion = None;
    Ok(())
}

fn property(name: &str, label: &str, ty: PropertyType, value: Value) -> DeviceProperty {
    DeviceProperty {
        name: name.into(),
        label: label.into(),
        ty,
        value,
        writable: false,
        min: None,
        max: None,
        step: None,
        choices: None,
        unit: None,
    }
}

fn writable(mut property: DeviceProperty) -> DeviceProperty {
    property.writable = true;
    property
}

fn properties(hub: &mut FocuserHub, token: u64) -> DeviceResult<Vec<DeviceProperty>> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    let config = api.config(id)?;
    let raw = api.status(id)?;
    let flag = |name, label, value: i32| {
        writable(property(
            name,
            label,
            PropertyType::Boolean,
            json!(value != 0),
        ))
    };
    let mut backlash = writable(property(
        "backlash",
        "Backlash",
        PropertyType::Integer,
        json!(config.backlash),
    ));
    backlash.min = Some(0.0);
    backlash.max = Some(f64::from(config.max_step));
    backlash.step = Some(1.0);
    backlash.unit = Some("steps".into());
    let mut direction = writable(property(
        "backlashDirection",
        "Backlash direction",
        PropertyType::Choice,
        json!(BACKLASH_DIRECTIONS[usize::from(config.backlash_direction != 0)]),
    ));
    direction.choices = Some(BACKLASH_DIRECTIONS.map(String::from).to_vec());
    let mut board = property(
        "boardTemperature",
        "Board temperature",
        PropertyType::Number,
        json!(f64::from(raw.temperature_int) / 100.0),
    );
    board.unit = Some("°C".into());
    Ok(vec![
        flag("reverse", "Reverse direction", config.reverse_direction),
        backlash,
        direction,
        flag("beepOnMove", "Beep on move", config.beep_on_move),
        flag("beepOnStartup", "Beep on start-up", config.beep_on_startup),
        property(
            "maxStep",
            "Maximum position",
            PropertyType::Integer,
            json!(config.max_step),
        ),
        board,
        property(
            "firmware",
            "Firmware",
            PropertyType::String,
            json!(firmware_text(api.version(id)?.firmware)),
        ),
        property(
            "serialNumber",
            "Serial number",
            PropertyType::String,
            json!(api.serial(id)?),
        ),
    ])
}

fn boolean(name: &str, value: &Value) -> DeviceResult<i32> {
    value
        .as_bool()
        .map(i32::from)
        .ok_or_else(|| DeviceError::invalid(format!("{name} requires a boolean")))
}

/// Builds one configuration write; nothing is written if any value is invalid.
fn configuration(values: &Map<String, Value>, max: i32) -> DeviceResult<FocuserConfig> {
    let mut config = FocuserConfig::default();
    for (name, value) in values {
        config.mask |= match name.as_str() {
            "reverse" => {
                config.reverse_direction = boolean(name, value)?;
                ffi::MASK_REVERSE_DIRECTION
            }
            "backlash" => {
                config.backlash = value
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .filter(|v| (0..=max).contains(v))
                    .ok_or_else(|| {
                        DeviceError::invalid(format!("backlash requires an integer in 0..={max}"))
                    })?;
                ffi::MASK_BACKLASH
            }
            "backlashDirection" => {
                config.backlash_direction = value
                    .as_str()
                    .and_then(|v| BACKLASH_DIRECTIONS.iter().position(|d| *d == v))
                    .map(|v| i32::from(v != 0))
                    .ok_or_else(|| DeviceError::invalid("backlashDirection requires in or out"))?;
                ffi::MASK_BACKLASH_DIRECTION
            }
            "beepOnMove" => {
                config.beep_on_move = boolean(name, value)?;
                ffi::MASK_BEEP_ON_MOVE
            }
            "beepOnStartup" => {
                config.beep_on_startup = boolean(name, value)?;
                ffi::MASK_BEEP_ON_STARTUP
            }
            _ => {
                return Err(DeviceError::invalid(format!(
                    "unknown or read-only Oasis focuser property {name}"
                )));
            }
        };
    }
    Ok(config)
}

fn set_properties(
    hub: &mut FocuserHub,
    token: u64,
    values: &Map<String, Value>,
) -> DeviceResult<()> {
    let (api, session, _) = hub.session(token)?;
    let id = session.found.id;
    let config = configuration(values, max_step(&api.config(id)?)?)?;
    if config.mask == 0 {
        return Ok(());
    }
    api.set_config(id, config)
}

pub(crate) struct Focuser {
    pub(crate) thread: Arc<DeviceThread<FocuserHub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
}

impl Drop for Focuser {
    fn drop(&mut self) {
        release_on_drop(&self.thread, self.token);
    }
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        self.thread
            .call(move |hub| connect(hub, token, &identity))
            .await
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| {
                disconnect(hub, token);
                Ok(())
            })
            .await
    }
    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        let token = self.token;
        self.thread.call(move |hub| capabilities(hub, token)).await
    }
    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        let token = self.token;
        self.thread.call(move |hub| status(hub, token)).await
    }
    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        let token = self.token;
        self.thread
            .call(move |hub| move_to(hub, token, position))
            .await
    }
    async fn halt(&mut self) -> DeviceResult<()> {
        let token = self.token;
        self.thread.call(move |hub| halt(hub, token)).await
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
