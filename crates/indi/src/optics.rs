// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIFocuser.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIFilterWheel.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/INDI/INDIFilterWheelMoveTest.cs

//! INDI adapters for focusers and filter wheels.

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps, FocuserDriver,
    FocuserStatus, properties::DeviceProperty,
};
use serde_json::{Map, Value};
use tokio::time::{Instant, sleep, timeout_at};

use crate::client::{ClientError, ControlClient, DeviceUse, Snapshot};
use crate::connection::{Transport, TransportSettings, detect_transport};
use crate::equipment_properties::{self, VectorWrite};
use crate::property::{
    MemberDefinition, MemberValue, Permission, PropertyState, PropertyStore, VectorDefinition,
    VectorKind,
};
use crate::recovery::{Generation, OperationError};
use crate::session::WriteError;

/// A well-known INDI vector and member pair.
pub(crate) type Member = (&'static str, &'static str);

const CONNECTION: &str = "CONNECTION";
const CONNECT: Member = (CONNECTION, "CONNECT");
const DISCONNECT: Member = (CONNECTION, "DISCONNECT");
const ABSOLUTE: Member = ("ABS_FOCUS_POSITION", "FOCUS_ABSOLUTE_POSITION");
const RELATIVE: Member = ("REL_FOCUS_POSITION", "FOCUS_RELATIVE_POSITION");
const FOCUS_MAX: Member = ("FOCUS_MAX", "FOCUS_MAX_VALUE");
const TEMPERATURE: Member = ("FOCUS_TEMPERATURE", "TEMPERATURE");
const FOCUS_ABORT: Member = ("FOCUS_ABORT_MOTION", "ABORT");
const INWARD: Member = ("FOCUS_MOTION", "FOCUS_INWARD");
const OUTWARD: Member = ("FOCUS_MOTION", "FOCUS_OUTWARD");
const SLOT: Member = ("FILTER_SLOT", "FILTER_SLOT_VALUE");
const NAMES: &str = "FILTER_NAME";
const OFFSETS: &str = "FILTER_FOCUS_OFFSET";

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVERY_POLL: Duration = Duration::from_millis(100);
const TRANSPORT_DISCOVERY_SETTLE: Duration = Duration::from_millis(600);
/// How long a focuser that never reported Busy must rest before its move counts as finished.
const FOCUS_REST: Duration = Duration::from_secs(2);
/// Travel offered for a relative focuser whose driver does not limit it.
const VIRTUAL_TRAVEL: i32 = 100_000;
const FOCUS_MOVE_TIMEOUT: Duration = Duration::from_secs(300);
const FILTER_MOVE_TIMEOUT: Duration = Duration::from_secs(60);

/// Focuser backed by a device on an INDI control connection.
pub struct Focuser {
    link: Link,
    pending: Option<FocusMotion>,
    relative_position: i32,
    relative_lost: bool,
}

impl Focuser {
    /// Creates a driver for the given INDI device and optional transport overrides.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
            pending: None,
            relative_position: 0,
            relative_lost: false,
        }
    }

    fn record_relative(&mut self, result: DeviceResult<FocusMotion>) -> DeviceResult<()> {
        if result.as_ref().is_err_and(|error| {
            matches!(
                error.kind,
                ErrorKind::Timeout | ErrorKind::Disconnected | ErrorKind::Io
            )
        }) {
            self.relative_lost = true;
        }
        self.pending = Some(result?);
        Ok(())
    }
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| {
                view.number(ABSOLUTE)
                    .or_else(|| view.number(RELATIVE))
                    .is_some()
            })
            .await?;
        self.pending = None;
        // A relative focuser has no origin. Starting in the middle leaves room both ways.
        let snapshot = self.link.connected().await?;
        self.relative_position = self.link.view(&snapshot).focuser_caps().max_step / 2;
        self.relative_lost = false;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        let snapshot = self.link.connected().await?;
        Ok(self.link.view(&snapshot).focuser_caps())
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let (absolute, reading) =
            view.focus_position(self.pending.map(FocusMotion::position_member))?;
        let position = if absolute {
            steps(reading.value).ok_or_else(|| driver_error("invalid INDI focuser position"))?
        } else {
            self.relative_position
        };
        let reached = match &mut self.pending {
            Some(FocusMotion::Absolute(motion)) => {
                motion.ended(reading.vector.state, position, Instant::now())
            }
            _ => true,
        };
        let tracking = self.pending.map(FocusMotion::tracking);
        let temperature_c = view.number(TEMPERATURE).map(|number| number.value);
        let mut moving =
            match motion_progress(reading.vector.state, tracking, reached, "focuser motion") {
                Ok(moving) => moving,
                Err(error) => {
                    self.relative_lost |= !absolute && self.pending.is_some();
                    self.pending = None;
                    return Err(error);
                }
            };
        if !moving && let Some(FocusMotion::Relative { destination, chunk }) = self.pending.take() {
            self.relative_position = chunk.target;
            if destination != chunk.target {
                let next =
                    start_relative(&self.link, &snapshot, view, chunk.target, destination).await;
                self.record_relative(next)?;
                moving = true;
            }
        }
        Ok(FocuserStatus {
            position: if absolute {
                position
            } else {
                self.relative_position
            },
            moving,
            temperature_c,
            temperature_compensation: false,
        })
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let (absolute, reading) = view.focus_position(None)?;
        if self.pending.is_some() || reading.vector.state == PropertyState::Busy {
            return Err(DeviceError::busy("INDI focuser is moving"));
        }
        let caps = view.focuser_caps();
        if position < 0 || (caps.max_step > 0 && position > caps.max_step) {
            return Err(DeviceError::invalid("position is outside focuser travel"));
        }
        let current = if absolute {
            steps(reading.value).ok_or_else(|| driver_error("invalid INDI focuser position"))?
        } else {
            if self.relative_lost {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "relative INDI focuser position is unknown. Reconnect to reset its origin.",
                ));
            }
            self.relative_position
        };
        if position == current {
            return Ok(());
        }
        if !absolute {
            let result = start_relative(&self.link, &snapshot, view, current, position).await;
            return self.record_relative(result);
        }
        let write = view.number_write(ABSOLUTE, f64::from(position))?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        let mut motion = AbsoluteMotion::new(position, current);
        // The reply is already in the store. A short move can end before the next status.
        if let Ok(snapshot) = self.link.connected().await
            && let Ok((true, reading)) = self.link.view(&snapshot).focus_position(None)
        {
            motion.saw_busy = reading.vector.state == PropertyState::Busy;
        }
        self.pending = Some(FocusMotion::Absolute(motion));
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let tracked = self.pending.map(FocusMotion::position_member);
        let moving = tracked.is_some()
            || view
                .focus_position(None)
                .is_ok_and(|(_, reading)| reading.vector.state == PropertyState::Busy);
        let relative =
            tracked == Some(RELATIVE) || (tracked.is_none() && view.number(ABSOLUTE).is_none());
        let command = view.switch_write(FOCUS_ABORT)?;
        self.link
            .send(snapshot.generation, command, WRITE_TIMEOUT)
            .await?;
        self.pending = None;
        self.relative_lost |= relative && moving;
        Ok(())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

async fn start_relative(
    link: &Link,
    snapshot: &Snapshot,
    view: View<'_>,
    current: i32,
    destination: i32,
) -> DeviceResult<FocusMotion> {
    let target = relative_chunk(current, destination, view.relative_increment());
    let write = view.number_write(RELATIVE, f64::from(current.abs_diff(target)))?;
    let direction = if target > current { OUTWARD } else { INWARD };
    if view.switch(direction) != Some(true) {
        let select_direction = view.switch_write(direction)?;
        link.send(snapshot.generation, select_direction, WRITE_TIMEOUT)
            .await?;
    }
    link.send(snapshot.generation, write, WRITE_TIMEOUT).await?;
    Ok(FocusMotion::Relative {
        destination,
        chunk: Motion::new(target, FOCUS_MOVE_TIMEOUT),
    })
}

/// Filter wheel backed by a device on an INDI control connection.
pub struct FilterWheel {
    link: Link,
    pending: Option<Motion>,
}

impl FilterWheel {
    /// Creates a driver for the given INDI device and optional transport overrides.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
            pending: None,
        }
    }
}

impl FilterWheelDriver for FilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| view.number(SLOT).is_some())
            .await?;
        self.pending = None;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let snapshot = self.link.connected().await?;
        self.link.view(&snapshot).wheel_caps()
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let snapshot = self.link.connected().await?;
        self.link.view(&snapshot).wheel_status(&mut self.pending)
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let reading = view
            .number(SLOT)
            .ok_or_else(|| DeviceError::not_supported(SLOT.0))?;
        if reading.vector.state == PropertyState::Busy {
            return Err(DeviceError::busy("INDI filter wheel is moving"));
        }
        if usize::from(slot) >= view.slot_count(reading) {
            return Err(DeviceError::invalid("filter slot is outside the wheel"));
        }
        if wheel_slot(reading.value) == Some(slot) && reading.vector.state != PropertyState::Alert {
            self.pending = None;
            return Ok(());
        }
        let write = view.number_write(SLOT, f64::from(slot) + 1.0)?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.pending = Some(Motion::new(i32::from(slot), FILTER_MOVE_TIMEOUT));
        Ok(())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

/// Generation-pinned access to one INDI device and its shared control client.
pub(crate) struct Link {
    client: ControlClient,
    name: String,
    transport: TransportSettings,
    generation: Option<Generation>,
    used: Option<DeviceUse>,
}

impl Link {
    /// Creates a disconnected device link.
    pub(crate) fn new(client: ControlClient, name: String, transport: TransportSettings) -> Self {
        Self {
            client,
            name,
            transport,
            generation: None,
            used: None,
        }
    }

    /// Configures transport, connects the device and waits for its required properties.
    pub(crate) async fn connect(
        &mut self,
        ready: impl Fn(View<'_>) -> bool + Send,
    ) -> DeviceResult<()> {
        let snapshot = self.snapshot().await?;
        let generation = snapshot.generation;
        let discovery = self
            .wait_for(generation, |view| Ok(view.switch(CONNECT).is_some()))
            .await?;
        self.generation = Some(generation);
        self.used = Some(self.client.use_device(&self.name));
        let view = self.view(&discovery);
        if view.switch(CONNECT) != Some(true) {
            let mut command = Some(view.switch_write(CONNECT)?);
            if self.transport != TransportSettings::Current {
                // CONNECTION can arrive before a driver's transport selection vectors.
                if detect_transport(&discovery.properties, &self.name) == Some(Transport::Direct) {
                    sleep(TRANSPORT_DISCOVERY_SETTLE).await;
                }
                self.client
                    .configure_transport(
                        generation,
                        self.name.clone(),
                        self.transport.clone(),
                        WRITE_TIMEOUT,
                    )
                    .await
                    .map_err(client_error)?;
                let configured = self.snapshot().await?;
                if configured.generation != generation {
                    return Err(disconnected());
                }
                let view = self.view(&configured);
                command = if view.switch(CONNECT) == Some(true) {
                    None
                } else {
                    Some(view.switch_write(CONNECT)?)
                };
            }
            if let Some(command) = command {
                self.send(generation, command, CONNECT_TIMEOUT)
                    .await
                    .map_err(|error| {
                        if error.kind == ErrorKind::Driver {
                            unreachable_device(&self.name).with_source(error)
                        } else {
                            error
                        }
                    })?;
            }
        }
        let name = self.name.clone();
        self.wait_for(generation, move |view| {
            let state = view
                .vector(CONNECTION, VectorKind::Switch)
                .map(|vector| vector.state);
            if state == Some(PropertyState::Alert) {
                return Err(unreachable_device(&name));
            }
            Ok(view.switch(CONNECT) == Some(true)
                && state != Some(PropertyState::Busy)
                && ready(view))
        })
        .await?;
        self.client
            .settle(generation, &self.name)
            .await
            .map_err(client_error)
    }

    /// Disconnects on the pinned generation if that connection remains active.
    pub(crate) async fn disconnect(&mut self) -> DeviceResult<()> {
        let last = self.used.take().is_none_or(DeviceUse::release);
        let Some(generation) = self.generation.take().filter(|_| last) else {
            return Ok(());
        };
        let snapshot = match self.snapshot().await {
            Ok(snapshot) if snapshot.generation == generation => snapshot,
            Ok(_) => return Ok(()),
            Err(error) if error.kind == ErrorKind::Disconnected => return Ok(()),
            Err(error) => return Err(error),
        };
        let view = self.view(&snapshot);
        if view.switch(CONNECT) != Some(true) {
            return Ok(());
        }
        match self
            .send(generation, view.switch_write(DISCONNECT)?, CONNECT_TIMEOUT)
            .await
        {
            Err(error) if error.kind == ErrorKind::Disconnected => Ok(()),
            result => result,
        }
    }

    async fn snapshot(&self) -> DeviceResult<Snapshot> {
        self.client
            .snapshot(Some(&self.name))
            .await
            .map_err(client_error)?
            .ok_or_else(disconnected)
    }

    /// Returns the device's latest cached snapshot on the pinned generation.
    pub(crate) async fn connected(&self) -> DeviceResult<Snapshot> {
        let generation = self.generation.ok_or_else(DeviceError::not_connected)?;
        let snapshot = self.snapshot().await?;
        if snapshot.generation != generation || self.view(&snapshot).switch(CONNECT) != Some(true) {
            return Err(disconnected());
        }
        Ok(snapshot)
    }

    async fn wait_for(
        &self,
        generation: Generation,
        predicate: impl Fn(View<'_>) -> DeviceResult<bool> + Send,
    ) -> DeviceResult<Snapshot> {
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        timeout_at(deadline, async {
            loop {
                let snapshot = self.snapshot().await?;
                if snapshot.generation != generation {
                    return Err(disconnected());
                }
                if predicate(self.view(&snapshot))? {
                    return Ok(snapshot);
                }
                sleep(DISCOVERY_POLL).await;
            }
        })
        .await
        .map_err(|_| {
            DeviceError::new(
                ErrorKind::Timeout,
                "INDI equipment properties did not become available",
            )
        })?
    }

    /// Sends a prepared vector to the supplied connection generation.
    pub(crate) async fn send(
        &self,
        generation: Generation,
        write: VectorWrite,
        timeout: Duration,
    ) -> DeviceResult<()> {
        self.client
            .write_property(generation, write.key, write.values, timeout)
            .await
            .map_err(client_error)
    }

    /// Name of the INDI device.
    pub(crate) fn device(&self) -> &str {
        &self.name
    }

    /// Selects this device in a cached property snapshot.
    pub(crate) fn view<'a>(&'a self, snapshot: &'a Snapshot) -> View<'a> {
        View::new(&snapshot.properties, self.device())
    }

    /// Projects the device's editable and read-only properties.
    pub(crate) async fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        let snapshot = self.connected().await?;
        Ok(equipment_properties::properties(
            &snapshot.properties,
            &self.name,
        ))
    }

    /// Validates property paths and applies the resulting vector writes.
    pub(crate) async fn set_properties(&self, values: &Map<String, Value>) -> DeviceResult<()> {
        let snapshot = self.connected().await?;
        let writes = equipment_properties::plan_writes(&snapshot.properties, &self.name, values)
            .map_err(|source| DeviceError::invalid(source.to_string()).with_source(source))?;
        for write in writes {
            self.send(snapshot.generation, write, WRITE_TIMEOUT).await?;
        }
        Ok(())
    }
}

/// One device's typed property view over a cached snapshot.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    properties: &'a PropertyStore,
    device: &'a str,
}

/// A finite numeric reading and its driver-advertised definition.
#[derive(Clone, Copy)]
pub(crate) struct Number<'a> {
    /// Definition and current state of the containing vector.
    pub(crate) vector: &'a VectorDefinition,
    /// Definition of the requested number.
    pub(crate) member: &'a MemberDefinition,
    /// Reported finite value.
    pub(crate) value: f64,
}

impl Number<'_> {
    fn max(self) -> Option<f64> {
        self.member.number.as_ref()?.max
    }
}

impl<'a> View<'a> {
    /// Selects a device within a cached snapshot.
    pub(crate) const fn new(properties: &'a PropertyStore, device: &'a str) -> Self {
        Self { properties, device }
    }

    /// Looks up a vector with the expected member type.
    pub(crate) fn vector(self, property: &str, kind: VectorKind) -> Option<&'a VectorDefinition> {
        self.properties
            .get(self.device, property)
            .filter(|vector| vector.kind == kind)
    }

    /// Looks up one finite numeric reading.
    pub(crate) fn number(self, spec: Member) -> Option<Number<'a>> {
        let vector = self.vector(spec.0, VectorKind::Number)?;
        let member = vector.members.iter().find(|member| member.name == spec.1)?;
        let MemberValue::Number(value) = member.value else {
            return None;
        };
        value.is_finite().then_some(Number {
            vector,
            member,
            value,
        })
    }

    /// Looks up the current value of one switch.
    pub(crate) fn switch(self, spec: Member) -> Option<bool> {
        let vector = self.vector(spec.0, VectorKind::Switch)?;
        let member = vector.members.iter().find(|member| member.name == spec.1)?;
        let MemberValue::Switch(value) = member.value else {
            return None;
        };
        Some(value)
    }

    /// Selects one advertised writable switch.
    pub(crate) fn switch_write(self, spec: Member) -> DeviceResult<VectorWrite> {
        if self.switch(spec).is_none() {
            return Err(DeviceError::not_supported(spec.0));
        }
        self.write(spec, MemberValue::Switch(true))
    }

    /// Validates and prepares one advertised writable numeric member.
    pub(crate) fn number_write(self, spec: Member, value: f64) -> DeviceResult<VectorWrite> {
        let reading = self
            .number(spec)
            .ok_or_else(|| DeviceError::not_supported(spec.0))?;
        if reading.member.number.as_ref().is_some_and(|metadata| {
            metadata.min.is_some_and(|min| value < min)
                || metadata.max.is_some_and(|max| value > max)
        }) {
            return Err(DeviceError::invalid(format!(
                "value outside INDI {} range",
                spec.0
            )));
        }
        self.write(spec, MemberValue::Number(value))
    }

    fn write(self, spec: Member, value: MemberValue) -> DeviceResult<VectorWrite> {
        let vector = self
            .vector(spec.0, value.kind())
            .filter(|vector| vector.permission != Some(Permission::ReadOnly))
            .ok_or_else(|| DeviceError::not_supported(spec.0))?;
        Ok(VectorWrite {
            key: vector.key.clone(),
            values: vec![(spec.1.into(), value)],
        })
    }

    fn focus_position(self, forced: Option<Member>) -> DeviceResult<(bool, Number<'a>)> {
        if let Some(spec) = forced {
            return self
                .number(spec)
                .map(|reading| (spec == ABSOLUTE, reading))
                .ok_or_else(|| driver_error("INDI focuser position is unavailable"));
        }
        self.number(ABSOLUTE)
            .map(|reading| (true, reading))
            .or_else(|| self.number(RELATIVE).map(|reading| (false, reading)))
            .ok_or_else(|| driver_error("INDI focuser position is unavailable"))
    }

    fn relative_increment(self) -> Option<i32> {
        known_min(
            self.number(RELATIVE)
                .and_then(Number::max)
                .and_then(positive_steps),
            self.number(FOCUS_MAX)
                .and_then(|number| positive_steps(number.value)),
        )
    }

    fn focuser_caps(self) -> FocuserCaps {
        let absolute = self.number(ABSOLUTE);
        let (absolute_max, relative_max, travel_max) = (
            absolute.and_then(Number::max).and_then(positive_steps),
            self.number(RELATIVE)
                .and_then(Number::max)
                .and_then(positive_steps),
            self.number(FOCUS_MAX)
                .and_then(|number| positive_steps(number.value)),
        );
        let max_step = known_min(travel_max, absolute_max)
            .or_else(|| absolute.is_none().then_some(VIRTUAL_TRAVEL));
        let max_increment = if absolute.is_some() {
            max_step.or(relative_max)
        } else {
            self.relative_increment()
        };
        FocuserCaps {
            absolute: absolute.is_some(),
            max_step: max_step.unwrap_or(0),
            max_increment: max_increment.unwrap_or(-1),
            step_size_um: None,
            has_temperature: self.number(TEMPERATURE).is_some(),
            can_temperature_compensate: false,
        }
    }

    fn slot_count(self, reading: Number<'_>) -> usize {
        reading.max().and_then(wheel_slot).map_or_else(
            || {
                self.vector(NAMES, VectorKind::Text)
                    .map_or(0, |vector| vector.members.len())
                    .max(wheel_slot(reading.value).map_or(0, |slot| usize::from(slot) + 1))
                    .min(usize::from(u16::MAX) + 1)
            },
            |slot| usize::from(slot) + 1,
        )
    }

    fn filter_name(self, slot: usize) -> String {
        self.vector(NAMES, VectorKind::Text)
            .and_then(|vector| vector.members.get(slot))
            .and_then(|member| match &member.value {
                MemberValue::Text(name) if !name.is_empty() => Some(name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| format!("Filter {}", slot + 1))
    }

    fn wheel_caps(self) -> DeviceResult<FilterWheelCaps> {
        let reading = self
            .number(SLOT)
            .ok_or_else(|| driver_error("INDI filter slot is unavailable"))?;
        let count = self.slot_count(reading);
        if count == 0 {
            return Err(driver_error("invalid INDI filter wheel slot count"));
        }
        let names = (0..count).map(|slot| self.filter_name(slot)).collect();
        let mut focus_offsets = Vec::new();
        if let Some(vector) = self.vector(OFFSETS, VectorKind::Number) {
            focus_offsets.extend(vector.members.iter().take(count).map(
                |member| match member.value {
                    MemberValue::Number(value) => steps(value).unwrap_or_default(),
                    _ => 0,
                },
            ));
            focus_offsets.resize(count, 0);
        }
        Ok(FilterWheelCaps {
            names,
            focus_offsets,
        })
    }

    fn wheel_status(self, pending: &mut Option<Motion>) -> DeviceResult<FilterWheelStatus> {
        let reading = self
            .number(SLOT)
            .ok_or_else(|| driver_error("INDI filter slot is unavailable"))?;
        let slot =
            wheel_slot(reading.value).filter(|slot| usize::from(*slot) < self.slot_count(reading));
        let reached = pending.is_none_or(|motion| slot.map(i32::from) == Some(motion.target));
        let progress = motion_progress(
            reading.vector.state,
            *pending,
            reached,
            "filter wheel motion",
        );
        if !matches!(progress, Ok(true)) {
            *pending = None;
        }
        if progress? {
            return Ok(FilterWheelStatus {
                moving: true,
                ..FilterWheelStatus::default()
            });
        }
        let slot = slot.ok_or_else(|| driver_error("invalid INDI filter slot"))?;
        Ok(FilterWheelStatus {
            slot: Some(slot),
            filter_name: Some(self.filter_name(usize::from(slot))),
            moving: false,
        })
    }
}

#[derive(Clone, Copy)]
struct Motion {
    target: i32,
    deadline: Instant,
}

#[derive(Clone, Copy)]
enum FocusMotion {
    Absolute(AbsoluteMotion),
    Relative { destination: i32, chunk: Motion },
}

/// Progress of a move to an absolute focuser position.
#[derive(Clone, Copy)]
struct AbsoluteMotion {
    motion: Motion,
    start: i32,
    saw_busy: bool,
    /// Latest position and since when it holds.
    rest: (i32, Instant),
}

impl AbsoluteMotion {
    fn new(target: i32, start: i32) -> Self {
        Self {
            motion: Motion::new(target, FOCUS_MOVE_TIMEOUT),
            start,
            saw_busy: false,
            rest: (start, Instant::now()),
        }
    }

    /// Whether the move is over, also when the focuser stopped beside its target.
    ///
    /// The end of Busy ends the move. A driver that never showed Busy has finished once the
    /// focuser has left its start and rests. Until then the reading can predate the move.
    fn ended(&mut self, state: PropertyState, position: i32, now: Instant) -> bool {
        if state == PropertyState::Busy {
            self.saw_busy = true;
            return false;
        }
        if position != self.rest.0 {
            self.rest = (position, now);
        }
        position == self.motion.target
            || self.saw_busy
            || (position != self.start && now.duration_since(self.rest.1) >= FOCUS_REST)
    }
}

impl FocusMotion {
    fn tracking(self) -> Motion {
        match self {
            Self::Absolute(motion) => motion.motion,
            Self::Relative { chunk, .. } => chunk,
        }
    }

    fn position_member(self) -> Member {
        match self {
            Self::Absolute(_) => ABSOLUTE,
            Self::Relative { .. } => RELATIVE,
        }
    }
}

impl Motion {
    fn new(target: i32, timeout: Duration) -> Self {
        Self {
            target,
            deadline: Instant::now() + timeout,
        }
    }
}

fn motion_progress(
    state: PropertyState,
    pending: Option<Motion>,
    reached: bool,
    operation: &str,
) -> DeviceResult<bool> {
    // An alert stays on the vector after a failure and says nothing about a move that did not start.
    if state == PropertyState::Alert && pending.is_some() {
        return Err(driver_error(format!("INDI driver rejected {operation}")));
    }
    let moving = state == PropertyState::Busy || !reached;
    if moving && pending.is_some_and(|motion| Instant::now() >= motion.deadline) {
        return Err(DeviceError::new(
            ErrorKind::Timeout,
            format!("timed out waiting for INDI {operation}"),
        ));
    }
    Ok(moving)
}

fn steps(value: f64) -> Option<i32> {
    let value = value.round();
    (f64::from(i32::MIN)..=f64::from(i32::MAX))
        .contains(&value)
        .then_some(value as i32)
}

fn positive_steps(value: f64) -> Option<i32> {
    steps(value).filter(|value| *value > 0)
}

fn wheel_slot(value: f64) -> Option<u16> {
    u16::try_from(steps(value - 1.0)?).ok()
}

fn known_min(left: Option<i32>, right: Option<i32>) -> Option<i32> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        _ => left.or(right),
    }
}

fn relative_chunk(current: i32, target: i32, limit: Option<i32>) -> i32 {
    let Some(limit) = limit else { return target };
    if target > current {
        current.saturating_add(limit).min(target)
    } else {
        current.saturating_sub(limit).max(target)
    }
}

fn disconnected() -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        "INDI connection was lost. Reconnect the equipment.",
    )
}

/// The driver runs but got no answer from the device. The driver itself only signals an alert.
fn unreachable_device(name: &str) -> DeviceError {
    driver_error("the INDI driver could not reach the device")
        .with_reason("indi-device-unreachable")
        .with_arg("device", name)
}

fn driver_error(message: impl Into<String>) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

fn client_error(error: ClientError) -> DeviceError {
    let kind = match &error {
        ClientError::Stopped
        | ClientError::Operation(OperationError::Disconnected | OperationError::StaleGeneration) => {
            ErrorKind::Disconnected
        }
        ClientError::Operation(OperationError::Write(error)) => match error {
            WriteError::Disconnected | WriteError::Io(_) | WriteError::Receive(_) => {
                ErrorKind::Disconnected
            }
            WriteError::Unavailable => ErrorKind::NotSupported,
            WriteError::Invalid(_) => ErrorKind::InvalidArgument,
            WriteError::Timeout => ErrorKind::Timeout,
            WriteError::Rejected => ErrorKind::Driver,
        },
        ClientError::Operation(OperationError::Configure(_)) => ErrorKind::InvalidArgument,
    };
    DeviceError::new(kind, error.to_string()).with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockDriver, echo};
    use crate::protocol::{ServerMessage, decode};

    const ABS_FOCUS_DEFINITION: &str = r#"<defNumberVector device="Optics" name="ABS_FOCUS_POSITION" state="Ok" perm="rw">
              <defNumber name="FOCUS_ABSOLUTE_POSITION" min="0" max="300">27</defNumber>
            </defNumberVector>"#;
    const REL_FOCUS_DEFINITION: &str = r#"<defNumberVector device="Optics" name="REL_FOCUS_POSITION" state="Ok" perm="rw">
              <defNumber name="FOCUS_RELATIVE_POSITION" min="1" max="100">1</defNumber>
            </defNumberVector>"#;
    const FILTER_DEFINITION: &str = r#"<defNumberVector device="Optics" name="FILTER_SLOT" state="Ok" perm="rw">
              <defNumber name="FILTER_SLOT_VALUE" min="1" max="3">1</defNumber>
            </defNumberVector>"#;

    fn apply(store: &mut PropertyStore, frames: &[&str]) {
        for frame in frames {
            match decode(frame.as_bytes(), 0).unwrap() {
                ServerMessage::Define(definition) => store.define(definition),
                ServerMessage::Set { update, .. } => assert!(store.update(update)),
                message => panic!("unexpected test message {message:?}"),
            }
        }
    }

    fn view(store: &PropertyStore) -> View<'_> {
        View {
            properties: store,
            device: "Optics",
        }
    }

    #[test]
    fn uses_absolute_focus_position_when_both_vectors_are_advertised() {
        let mut store = PropertyStore::new();
        apply(
            &mut store,
            &[
                REL_FOCUS_DEFINITION,
                ABS_FOCUS_DEFINITION,
                r#"<defNumberVector device="Optics" name="FOCUS_MAX"><defNumber name="FOCUS_MAX_VALUE">250</defNumber></defNumberVector>"#,
                r#"<defNumberVector device="Optics" name="FOCUS_TEMPERATURE"><defNumber name="TEMPERATURE">-2.5</defNumber></defNumberVector>"#,
            ],
        );
        let view = view(&store);
        let (absolute, reading) = view.focus_position(None).unwrap();
        assert!(absolute);
        assert_eq!(steps(reading.value), Some(27));
        let caps = view.focuser_caps();
        assert!(caps.absolute);
        assert!(caps.has_temperature);
        assert_eq!(caps.max_step, 250);
        let command = view.number_write(ABSOLUTE, 50.0).unwrap();
        assert_eq!(command.key.name, ABSOLUTE.0);
        assert_eq!(
            command.values,
            vec![(ABSOLUTE.1.into(), MemberValue::Number(50.0))]
        );
    }

    #[test]
    fn relative_focus_uses_the_drivers_increment_limit_without_focus_max() {
        let mut store = PropertyStore::new();
        apply(
            &mut store,
            &[
                REL_FOCUS_DEFINITION,
                r#"<defSwitchVector device="Optics" name="FOCUS_MOTION" perm="rw" rule="OneOfMany">
                <defSwitch name="FOCUS_INWARD">Off</defSwitch><defSwitch name="FOCUS_OUTWARD">On</defSwitch>
              </defSwitchVector>"#,
            ],
        );
        let view = view(&store);
        let (absolute, _) = view.focus_position(None).unwrap();
        assert!(!absolute);
        let caps = view.focuser_caps();
        assert_eq!(caps.max_step, VIRTUAL_TRAVEL);
        assert_eq!(caps.max_increment, 100);
        assert_eq!(relative_chunk(0, 250, view.relative_increment()), 100);
        assert_eq!(relative_chunk(250, 0, view.relative_increment()), 150);
        assert_eq!(relative_chunk(50, 0, view.relative_increment()), 0);
        assert_eq!(relative_chunk(0, 250, None), 250);
        assert!(!caps.can_temperature_compensate);
        assert_eq!(
            view.number_write(RELATIVE, 101.0).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
        let direction = view.switch_write(INWARD).unwrap();
        assert_eq!(
            direction.values,
            vec![(INWARD.1.into(), MemberValue::Switch(true))]
        );
        assert_eq!(
            view.number_write(RELATIVE, 30.0).unwrap().values,
            vec![(RELATIVE.1.into(), MemberValue::Number(30.0))]
        );
    }

    #[tokio::test]
    async fn a_relative_focuser_can_move_inward_right_after_connecting() {
        for (limit, origin) in [
            ("", VIRTUAL_TRAVEL / 2),
            (
                r#"<defNumberVector device="Rig" name="FOCUS_MAX" state="Ok" perm="rw"><defNumber name="FOCUS_MAX_VALUE">3000</defNumber></defNumberVector>"#,
                1500,
            ),
        ] {
            let driver = MockDriver::start(
                &format!(
                    r#"<defNumberVector device="Rig" name="REL_FOCUS_POSITION" state="Ok" perm="rw"><defNumber name="FOCUS_RELATIVE_POSITION" min="0" max="0">0</defNumber></defNumberVector>
                    <defSwitchVector device="Rig" name="FOCUS_MOTION" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="FOCUS_INWARD">Off</defSwitch><defSwitch name="FOCUS_OUTWARD">On</defSwitch></defSwitchVector>{limit}"#
                ),
                |frame| echo(frame, "Ok"),
            )
            .await;
            let mut focuser =
                Focuser::new(driver.client.clone(), "Rig", TransportSettings::Current);
            focuser.connect().await.unwrap();
            assert_eq!(focuser.status().await.unwrap().position, origin);
            focuser.move_to(origin - 200).await.unwrap();
            let status = focuser.status().await.unwrap();
            assert_eq!((status.position, status.moving), (origin - 200, false));
            assert_eq!(
                driver.writes(),
                [
                    "FOCUS_MOTION.FOCUS_INWARD",
                    "REL_FOCUS_POSITION.FOCUS_RELATIVE_POSITION=200"
                ]
            );
        }
    }

    #[tokio::test]
    async fn a_focuser_that_stops_beside_its_target_ends_the_move_there() {
        let driver = MockDriver::start(
            r#"<defNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Ok" perm="rw"><defNumber name="FOCUS_ABSOLUTE_POSITION" min="0" max="3000">500</defNumber></defNumberVector>"#,
            |_| r#"<setNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Busy"/>"#.into(),
        )
        .await;
        let mut focuser = Focuser::new(driver.client.clone(), "Rig", TransportSettings::Current);
        focuser.connect().await.unwrap();
        focuser.move_to(1000).await.unwrap();
        assert!(focuser.status().await.unwrap().moving);
        driver
            .send(r#"<setNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Ok"><oneNumber name="FOCUS_ABSOLUTE_POSITION">998.99</oneNumber></setNumberVector>"#)
            .await;
        let status = focuser.status().await.unwrap();
        assert_eq!((status.position, status.moving), (999, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_move_without_busy_ends_only_after_the_focuser_rests() {
        let mut motion = AbsoluteMotion::new(1000, 500);
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        // The old position can still be in the store.
        assert!(!motion.ended(PropertyState::Ok, 500, at(60)));
        assert!(!motion.ended(PropertyState::Ok, 700, at(61)));
        assert!(!motion.ended(PropertyState::Ok, 999, at(62)));
        assert!(!motion.ended(PropertyState::Ok, 999, at(63)));
        assert!(motion.ended(PropertyState::Ok, 999, at(64)));
        assert!(AbsoluteMotion::new(1000, 500).ended(PropertyState::Ok, 1000, at(0)));
        assert_eq!(steps(999.99), Some(1000));
    }

    #[tokio::test]
    async fn an_old_alert_neither_blocks_a_connection_nor_hides_a_failed_move() {
        const ALERT: &str =
            r#"<setNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Alert"/>"#;
        let driver = MockDriver::start(
            r#"<defNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Alert" perm="rw"><defNumber name="FOCUS_ABSOLUTE_POSITION" min="0" max="3000">500</defNumber></defNumberVector>
            <defNumberVector device="Rig" name="FILTER_SLOT" state="Alert" perm="rw"><defNumber name="FILTER_SLOT_VALUE" min="1" max="3">2</defNumber></defNumberVector>"#,
            |_| r#"<setNumberVector device="Rig" name="ABS_FOCUS_POSITION" state="Busy"/>"#.into(),
        )
        .await;
        let mut wheel = FilterWheel::new(driver.client.clone(), "Rig", TransportSettings::Current);
        wheel.connect().await.unwrap();
        assert_eq!(wheel.status().await.unwrap().slot, Some(1));
        let mut focuser = Focuser::new(driver.client.clone(), "Rig", TransportSettings::Current);
        focuser.connect().await.unwrap();
        assert_eq!(focuser.status().await.unwrap().position, 500);
        focuser.move_to(1000).await.unwrap();
        driver.send(ALERT).await;
        assert_eq!(focuser.status().await.unwrap_err().kind, ErrorKind::Driver);
        assert!(!focuser.status().await.unwrap().moving);
    }

    #[test]
    fn zero_limits_do_not_refuse_a_write() {
        let mut store = PropertyStore::new();
        apply(
            &mut store,
            &[
                r#"<defNumberVector device="Optics" name="ABS_FOCUS_POSITION" state="Ok" perm="rw"><defNumber name="FOCUS_ABSOLUTE_POSITION" min="0" max="0" step="0">27</defNumber></defNumberVector>"#,
            ],
        );
        assert!(view(&store).number_write(ABSOLUTE, 500.0).is_ok());
        let changes = Map::from_iter([(
            "ABS_FOCUS_POSITION/FOCUS_ABSOLUTE_POSITION".to_owned(),
            Value::from(500),
        )]);
        assert!(equipment_properties::plan_writes(&store, "Optics", &changes).is_ok());
    }

    #[test]
    fn wheel_exposes_zero_based_slots_names_and_offsets() {
        let mut store = PropertyStore::new();
        apply(
            &mut store,
            &[
                FILTER_DEFINITION,
                r#"<defTextVector device="Optics" name="FILTER_NAME">
                <defText name="FILTER_SLOT_NAME_1">Lum</defText>
                <defText name="FILTER_SLOT_NAME_2">Red</defText>
              </defTextVector>"#,
                r#"<defNumberVector device="Optics" name="FILTER_FOCUS_OFFSET">
                <defNumber name="FILTER_FOCUS_OFFSET_1">-12</defNumber>
              </defNumberVector>"#,
            ],
        );
        let caps = view(&store).wheel_caps().unwrap();
        assert_eq!(caps.names, ["Lum", "Red", "Filter 3"]);
        assert_eq!(caps.focus_offsets, [-12, 0, 0]);
        let status = view(&store).wheel_status(&mut None).unwrap();
        assert_eq!(status.slot, Some(0));
        assert_eq!(status.filter_name.as_deref(), Some("Lum"));
    }

    #[tokio::test(start_paused = true)]
    async fn wheel_ignores_old_slot_reports_and_keeps_the_last_confirmed_slot_when_unanswered() {
        let mut store = PropertyStore::new();
        apply(&mut store, &[FILTER_DEFINITION]);
        let mut pending = Some(Motion::new(2, FILTER_MOVE_TIMEOUT));
        let status = view(&store).wheel_status(&mut pending).unwrap();
        assert!(status.moving);
        assert_eq!(status.slot, None);
        tokio::time::advance(FILTER_MOVE_TIMEOUT).await;
        let error = view(&store).wheel_status(&mut pending).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert!(pending.is_none());
        assert_eq!(
            view(&store).wheel_status(&mut pending).unwrap().slot,
            Some(0)
        );

        pending = Some(Motion::new(2, FILTER_MOVE_TIMEOUT));
        apply(
            &mut store,
            &[
                r#"<setNumberVector device="Optics" name="FILTER_SLOT" state="Busy"><oneNumber name="FILTER_SLOT_VALUE">1</oneNumber></setNumberVector>"#,
            ],
        );
        assert!(view(&store).wheel_status(&mut pending).unwrap().moving);
        apply(
            &mut store,
            &[
                r#"<setNumberVector device="Optics" name="FILTER_SLOT" state="Ok"><oneNumber name="FILTER_SLOT_VALUE">3</oneNumber></setNumberVector>"#,
            ],
        );
        let status = view(&store).wheel_status(&mut pending).unwrap();
        assert_eq!(status.slot, Some(2));
        assert!(!status.moving);
        assert!(pending.is_none());
    }
}
