// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIRotator.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIDome.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/MoveTracker.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/INDI/INDIRotatorMoveTest.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/INDI/INDIDomeMotionTest.cs

//! INDI field rotator and dome adapters.

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DomeCaps, DomeDriver, DomeStatus, RotatorCaps, RotatorDriver, RotatorStatus, ShutterState,
    properties::DeviceProperty,
};
use serde_json::{Map, Value};
use tokio::time::Instant;

use crate::client::ControlClient;
use crate::connection::TransportSettings;
use crate::equipment_properties::VectorWrite;
use crate::optics::{Link, Member, View};
use crate::property::{
    MemberDefinition, MemberValue, Permission, PropertyState, VectorDefinition, VectorKind,
};

const ROTATOR_ANGLE: Member = ("ABS_ROTATOR_ANGLE", "ANGLE");
/// The standard name, then the one that PI.N.S. uses.
const ROTATOR_SYNCS: [Member; 2] = [("SYNC_ROTATOR_ANGLE", "ANGLE"), ("ROTATOR_SYNC", "SYNC")];
const ROTATOR_ABORT: Member = ("ROTATOR_ABORT_MOTION", "ABORT");
const REVERSE_ON: Member = ("ROTATOR_REVERSE", "INDI_ENABLED");
const REVERSE_OFF: Member = ("ROTATOR_REVERSE", "INDI_DISABLED");
const DOME_ANGLE: Member = ("ABS_DOME_POSITION", "DOME_ABSOLUTE_POSITION");
const DOME_SYNC: Member = ("DOME_SYNC", "DOME_SYNC_VALUE");
const DOME_ABORT: Member = ("DOME_ABORT_MOTION", "ABORT");
const SHUTTER_OPEN: Member = ("DOME_SHUTTER", "SHUTTER_OPEN");
const SHUTTER_CLOSE: Member = ("DOME_SHUTTER", "SHUTTER_CLOSE");
const PARK: Member = ("DOME_PARK", "PARK");
const UNPARK: Member = ("DOME_PARK", "UNPARK");
const AUTOSYNC_ON: Member = ("DOME_AUTOSYNC", "DOME_AUTOSYNC_ENABLE");
const AUTOSYNC_OFF: Member = ("DOME_AUTOSYNC", "DOME_AUTOSYNC_DISABLE");
/// Numbers that only a rotating dome has. A roll-off roof can only park and unpark.
const ROTATING_VECTORS: [&str; 3] = [DOME_ANGLE.0, "REL_DOME_POSITION", "DOME_PARK_POSITION"];
const AT_HOME: Member = ("AT_HOME", "AT_HOME");
const HOME_PARK: Member = ("HOME_PARK", "AT_HOME");
const HOMING_VECTORS: [&str; 2] = ["FIND_HOME", HOME_PARK.0];

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MOTION_TIMEOUT: Duration = Duration::from_secs(300);
const ARRIVAL_TOLERANCE: f64 = 1.0;
const UNCHANGED_ANGLE: f64 = 1e-8;

/// A field rotator on an INDI control connection.
pub struct Rotator {
    link: Link,
    motion: Option<Motion<f64>>,
}

impl Rotator {
    /// Creates a driver with optional transport settings for the named INDI device.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
            motion: None,
        }
    }
}

impl RotatorDriver for Rotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| view.number(ROTATOR_ANGLE).is_some())
            .await?;
        self.motion = None;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.motion = None;
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<RotatorCaps> {
        let snapshot = self.link.connected().await?;
        Ok(rotator_caps(self.link.view(&snapshot)))
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        let snapshot = self.link.connected().await?;
        rotator_status(self.link.view(&snapshot), &mut self.motion)
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let write = angle_write(view, ROTATOR_ANGLE, angle_deg)?;
        if state(view, ROTATOR_ANGLE.0, VectorKind::Number) == PropertyState::Busy
            || self.motion.is_some()
        {
            return Err(DeviceError::busy("INDI rotator is moving"));
        }
        if view
            .number(ROTATOR_ANGLE)
            .is_some_and(|angle| angle_distance(angle.value, angle_deg) < UNCHANGED_ANGLE)
            && state(view, ROTATOR_ANGLE.0, VectorKind::Number) != PropertyState::Alert
        {
            return Ok(());
        }
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.motion = Some(Motion::new(angle_deg));
        Ok(())
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.move_to(angle_deg).await
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let write = {
            let view = self.link.view(&snapshot);
            angle_write(view, rotator_sync(view), angle_deg)?
        };
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let write = self.link.view(&snapshot).switch_write(ROTATOR_ABORT)?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.motion = None;
        Ok(())
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let choice = if reversed { REVERSE_ON } else { REVERSE_OFF };
        let write = view.switch_write(choice)?;
        if view.switch(choice) == Some(true)
            && state(view, choice.0, VectorKind::Switch) == PropertyState::Ok
        {
            return Ok(());
        }
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

/// An observatory dome on an INDI control connection.
pub struct Dome {
    link: Link,
    pending: DomeProgress,
}

impl Dome {
    /// Creates a driver with optional transport settings for the named INDI device.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
            pending: DomeProgress::default(),
        }
    }

    /// Starts a motion. A parked dome is unparked first, and [`Self::advance`] sends the command
    /// once that is done, so a slow unpark can still be halted.
    async fn start(&mut self, target: DomeTarget) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let status = dome_status(view);
        if self.pending.motion.is_some() || status.slewing || shutter_moving(&status) {
            return Err(DeviceError::busy("INDI dome is moving"));
        }
        let Some((target, write)) = dome_write(view, &status, target)? else {
            return Ok(());
        };
        if matches!(target, DomeTarget::Azimuth(_) | DomeTarget::Home(_))
            && view.switch(AUTOSYNC_ON) == Some(true)
            && supports(view, AUTOSYNC_OFF, VectorKind::Switch)
        {
            // Ferrosky decides where the dome points. The driver must not follow the mount too.
            self.link
                .send(
                    snapshot.generation,
                    view.switch_write(AUTOSYNC_OFF)?,
                    WRITE_TIMEOUT,
                )
                .await?;
        }
        if must_unpark(view, target) {
            let unpark = view.switch_write(UNPARK)?;
            self.link
                .send(snapshot.generation, unpark, WRITE_TIMEOUT)
                .await?;
            self.pending = DomeProgress {
                motion: Some(Motion::new(DomeTarget::Unpark)),
                next: Some(target),
            };
            return Ok(());
        }
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.pending.motion = Some(Motion::new(target));
        Ok(())
    }

    /// Reads the dome and sends the command that waited for the end of an unpark.
    async fn advance(&mut self) -> DeviceResult<DomeStatus> {
        let snapshot = self.link.connected().await?;
        let result = self.pending.status(self.link.view(&snapshot));
        if self.pending.motion.is_some() {
            return result;
        }
        let Some(next) = self.pending.next.take() else {
            return result;
        };
        result?;
        let view = self.link.view(&snapshot);
        if let Some((target, write)) = dome_write(view, &dome_status(view), next)? {
            self.link
                .send(snapshot.generation, write, WRITE_TIMEOUT)
                .await?;
            self.pending.motion = Some(Motion::new(target));
        }
        let snapshot = self.link.connected().await?;
        self.pending.status(self.link.view(&snapshot))
    }
}

impl DomeDriver for Dome {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| {
                view.number(DOME_ANGLE).is_some()
                    || [
                        SHUTTER_OPEN.0,
                        PARK.0,
                        "DOME_MOTION",
                        HOMING_VECTORS[0],
                        HOMING_VECTORS[1],
                    ]
                    .into_iter()
                    .any(|name| view.vector(name, VectorKind::Switch).is_some())
            })
            .await?;
        self.pending = DomeProgress::default();
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = DomeProgress::default();
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<DomeCaps> {
        let snapshot = self.link.connected().await?;
        Ok(dome_caps(self.link.view(&snapshot)))
    }

    async fn status(&mut self) -> DeviceResult<DomeStatus> {
        self.advance().await
    }

    async fn open_shutter(&mut self) -> DeviceResult<()> {
        self.start(DomeTarget::Shutter(true)).await
    }

    async fn close_shutter(&mut self) -> DeviceResult<()> {
        self.start(DomeTarget::Shutter(false)).await
    }

    async fn slew_to(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.start(DomeTarget::Azimuth(azimuth_deg)).await
    }

    async fn sync(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let write = angle_write(self.link.view(&snapshot), DOME_SYNC, azimuth_deg)?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.start(DomeTarget::Park).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.start(DomeTarget::Home(None)).await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let write = self.link.view(&snapshot).switch_write(DOME_ABORT)?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.pending = DomeProgress::default();
        Ok(())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

#[derive(Clone, Copy)]
enum DomeTarget {
    Shutter(bool),
    Azimuth(f64),
    Park,
    Unpark,
    Home(Option<&'static str>),
}

#[derive(Default)]
struct DomeProgress {
    motion: Option<Motion<DomeTarget>>,
    /// Command to send when the current unpark is done.
    next: Option<DomeTarget>,
}

impl DomeProgress {
    fn status(&mut self, view: View<'_>) -> DeviceResult<DomeStatus> {
        let mut status = dome_status(view);
        if let Some(mut motion) = self.motion.take() {
            let (state, busy, arrived, name) = match motion.target {
                DomeTarget::Shutter(open) => {
                    let state = state(view, shutter_members(view).0.0, VectorKind::Switch);
                    if state == PropertyState::Idle {
                        return Err(driver_error(
                            "INDI driver reported an unknown shutter position during motion",
                        ));
                    }
                    let target = if open {
                        ShutterState::Open
                    } else {
                        ShutterState::Closed
                    };
                    (
                        state,
                        state == PropertyState::Busy,
                        status.shutter == Some(target),
                        "dome shutter motion",
                    )
                }
                DomeTarget::Azimuth(degrees) => (
                    state(view, DOME_ANGLE.0, VectorKind::Number),
                    status.slewing,
                    status
                        .azimuth_deg
                        .is_some_and(|angle| at_angle(angle, degrees)),
                    "dome slew",
                ),
                DomeTarget::Park => (
                    state(view, PARK.0, VectorKind::Switch),
                    status.slewing,
                    status.at_park == Some(true),
                    "dome park",
                ),
                DomeTarget::Unpark => (
                    state(view, PARK.0, VectorKind::Switch),
                    status.slewing
                        || (shutter_moving(&status)
                            && !matches!(self.next, Some(DomeTarget::Shutter(false)))),
                    view.switch(PARK) == Some(false),
                    "dome unpark",
                ),
                DomeTarget::Home(property) => {
                    let state = property.map_or(PropertyState::Idle, |property| {
                        state(view, property, VectorKind::Switch)
                    });
                    (
                        state,
                        status.slewing,
                        status.at_home.unwrap_or(state == PropertyState::Ok),
                        "dome homing",
                    )
                }
            };
            let check_short = matches!(
                motion.target,
                DomeTarget::Shutter(_) | DomeTarget::Azimuth(_) | DomeTarget::Unpark
            );
            if motion.moving(state, busy, arrived, check_short, name)? {
                // An unpark is the first part of the command that waits for it.
                if let DomeTarget::Shutter(open) = self.next.unwrap_or(motion.target) {
                    status.shutter = Some(if open {
                        ShutterState::Opening
                    } else {
                        ShutterState::Closing
                    });
                } else {
                    // Parked or home only counts once the motion is over, as the next command
                    // is refused until then.
                    status.slewing = true;
                    status.at_park = status.at_park.map(|_| false);
                    status.at_home = status.at_home.map(|_| false);
                }
                self.motion = Some(motion);
            } else if matches!(motion.target, DomeTarget::Home(_)) && status.at_home.is_none() {
                status.at_home = Some(true);
            }
        }
        Ok(status)
    }
}

struct Motion<T> {
    target: T,
    deadline: Instant,
    saw_busy: bool,
}

impl<T> Motion<T> {
    fn new(target: T) -> Self {
        Self {
            target,
            deadline: Instant::now() + MOTION_TIMEOUT,
            saw_busy: false,
        }
    }

    fn moving(
        &mut self,
        state: PropertyState,
        busy: bool,
        arrived: bool,
        check_short: bool,
        operation: &str,
    ) -> DeviceResult<bool> {
        if state == PropertyState::Alert {
            return Err(driver_error(format!(
                "INDI driver reported a failure during {operation}"
            )));
        }
        if !busy && arrived {
            return Ok(false);
        }
        if !busy && self.saw_busy && check_short {
            return Err(driver_error(format!(
                "INDI {operation} stopped short of its target"
            )));
        }
        if Instant::now() >= self.deadline {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                format!("timed out waiting for INDI {operation}"),
            ));
        }
        self.saw_busy |= busy;
        Ok(true)
    }
}

fn rotator_caps(view: View<'_>) -> RotatorCaps {
    let can_move = supports(view, ROTATOR_ANGLE, VectorKind::Number);
    RotatorCaps {
        can_move,
        can_move_mechanical: can_move,
        can_sync: supports(view, rotator_sync(view), VectorKind::Number),
        can_halt: supports(view, ROTATOR_ABORT, VectorKind::Switch),
        can_reverse: supports(view, REVERSE_ON, VectorKind::Switch)
            && supports(view, REVERSE_OFF, VectorKind::Switch),
    }
}

fn rotator_status(
    view: View<'_>,
    pending: &mut Option<Motion<f64>>,
) -> DeviceResult<RotatorStatus> {
    let angle = view
        .number(ROTATOR_ANGLE)
        .ok_or_else(|| driver_error("INDI rotator angle is unavailable"))?;
    let busy = angle.vector.state == PropertyState::Busy;
    let mut moving = busy;
    if let Some(mut motion) = pending.take() {
        moving = motion.moving(
            angle.vector.state,
            busy,
            at_angle(angle.value, motion.target),
            true,
            "rotator motion",
        )?;
        if moving {
            *pending = Some(motion);
        }
    }
    let angle = angle.value.rem_euclid(360.0);
    Ok(RotatorStatus {
        position_deg: angle,
        mechanical_position_deg: Some(angle),
        target_position_deg: pending.as_ref().map(|motion| motion.target),
        moving,
        reversed: view.switch(REVERSE_ON),
    })
}

fn rotator_sync(view: View<'_>) -> Member {
    ROTATOR_SYNCS
        .into_iter()
        .find(|member| supports(view, *member, VectorKind::Number))
        .unwrap_or(ROTATOR_SYNCS[0])
}

fn dome_caps(view: View<'_>) -> DomeCaps {
    let (open, close) = shutter_members(view);
    DomeCaps {
        can_set_shutter: supports(view, open, VectorKind::Switch)
            && supports(view, close, VectorKind::Switch),
        can_slew: supports(view, DOME_ANGLE, VectorKind::Number),
        can_sync: supports(view, DOME_SYNC, VectorKind::Number),
        can_park: supports(view, PARK, VectorKind::Switch),
        can_find_home: home_target(view).is_some(),
        can_halt: supports(view, DOME_ABORT, VectorKind::Switch),
        park_closes_shutter: is_roof(view),
    }
}

fn dome_status(view: View<'_>) -> DomeStatus {
    let park_state = state(view, PARK.0, VectorKind::Switch);
    let slewing = state(view, DOME_ANGLE.0, VectorKind::Number) == PropertyState::Busy
        || park_state == PropertyState::Busy
        || ["DOME_MOTION", HOMING_VECTORS[0], HOMING_VECTORS[1]]
            .into_iter()
            .any(|name| state(view, name, VectorKind::Switch) == PropertyState::Busy);
    DomeStatus {
        azimuth_deg: view
            .number(DOME_ANGLE)
            .map(|angle| angle.value.rem_euclid(360.0)),
        shutter: shutter(view),
        slewing,
        at_park: view
            .switch(PARK)
            .map(|park| park && !slewing && park_state != PropertyState::Alert),
        at_home: view
            .switch(AT_HOME)
            .or_else(|| view.switch(HOME_PARK))
            .map(|home| home && !slewing),
    }
}

/// Shutter state, or none when the driver does not know it. INDI reports that as idle.
fn shutter(view: View<'_>) -> Option<ShutterState> {
    let (open, close) = shutter_members(view);
    let is_open = view.switch(open)?;
    let is_closed = view.switch(close).unwrap_or(false);
    match (state(view, open.0, VectorKind::Switch), is_open, is_closed) {
        (PropertyState::Alert, ..) => Some(ShutterState::Error),
        (PropertyState::Busy, true, false) => Some(ShutterState::Opening),
        (PropertyState::Busy, false, true) => Some(ShutterState::Closing),
        (PropertyState::Ok, true, false) => Some(ShutterState::Open),
        (PropertyState::Ok, false, true) => Some(ShutterState::Closed),
        _ => None,
    }
}

/// Whether parking is all this dome can do, so that it closes and opens a roll-off roof.
///
/// A rotating dome without a motorized shutter also lacks `DOME_SHUTTER`, but its park state says
/// nothing about the shutter, so any position property rules a roof out.
fn is_roof(view: View<'_>) -> bool {
    view.vector(SHUTTER_OPEN.0, VectorKind::Switch).is_none()
        && ROTATING_VECTORS
            .iter()
            .all(|name| view.vector(name, VectorKind::Number).is_none())
        && view.switch(PARK).is_some()
        && view.switch(UNPARK).is_some()
}

/// The switches that open and close the dome.
fn shutter_members(view: View<'_>) -> (Member, Member) {
    if is_roof(view) {
        (UNPARK, PARK)
    } else {
        (SHUTTER_OPEN, SHUTTER_CLOSE)
    }
}

fn shutter_moving(status: &DomeStatus) -> bool {
    matches!(
        status.shutter,
        Some(ShutterState::Opening | ShutterState::Closing)
    )
}

/// Whether the driver would refuse this command until the dome is unparked. INDI refuses turning,
/// but not the shutter, and an unpark may open the shutter by the park policy of the driver.
fn must_unpark(view: View<'_>, target: DomeTarget) -> bool {
    matches!(target, DomeTarget::Azimuth(_) | DomeTarget::Home(_))
        && !is_roof(view)
        && view.switch(PARK) == Some(true)
        && supports(view, UNPARK, VectorKind::Switch)
}

/// The write that starts a motion, or none if the dome is already there.
fn dome_write(
    view: View<'_>,
    status: &DomeStatus,
    target: DomeTarget,
) -> DeviceResult<Option<(DomeTarget, VectorWrite)>> {
    let write = match target {
        DomeTarget::Shutter(open) => {
            let (open_switch, close_switch) = shutter_members(view);
            let (expected, choice) = if open {
                (ShutterState::Open, open_switch)
            } else {
                (ShutterState::Closed, close_switch)
            };
            if status.shutter == Some(expected) {
                return Ok(None);
            }
            view.switch_write(choice)?
        }
        DomeTarget::Azimuth(degrees) => {
            let write = angle_write(view, DOME_ANGLE, degrees)?;
            if status
                .azimuth_deg
                .is_some_and(|azimuth| angle_distance(azimuth, degrees) < UNCHANGED_ANGLE)
                && state(view, DOME_ANGLE.0, VectorKind::Number) != PropertyState::Alert
            {
                return Ok(None);
            }
            write
        }
        DomeTarget::Park => {
            if status.at_park == Some(true) {
                return Ok(None);
            }
            view.switch_write(PARK)?
        }
        DomeTarget::Unpark => view.switch_write(UNPARK)?,
        DomeTarget::Home(_) => {
            if status.at_home == Some(true) {
                return Ok(None);
            }
            let (property, write) =
                home_write(view).ok_or_else(|| DeviceError::not_supported("dome home"))?;
            return Ok(Some((DomeTarget::Home(Some(property)), write)));
        }
    };
    Ok(Some((target, write)))
}

fn home_write(view: View<'_>) -> Option<(&'static str, VectorWrite)> {
    let (name, vector, selected) = home_target(view)?;
    Some((
        name,
        VectorWrite {
            key: vector.key.clone(),
            values: vec![(selected.name.clone(), MemberValue::Switch(true))],
        },
    ))
}

fn home_target(view: View<'_>) -> Option<(&'static str, &VectorDefinition, &MemberDefinition)> {
    HOMING_VECTORS.into_iter().find_map(|name| {
        let vector = view.vector(name, VectorKind::Switch)?;
        if vector.permission == Some(Permission::ReadOnly) {
            return None;
        }
        let mut switches = vector
            .members
            .iter()
            .filter(|member| member.value.kind() == VectorKind::Switch);
        let selected = switches
            .clone()
            .find(|member| {
                matches!(
                    member.name.as_str(),
                    "FIND_HOME" | "HOME" | "GO_HOME" | "HOME_PARK"
                )
            })
            .or_else(|| {
                if name == "FIND_HOME" {
                    switches.find(|member| member.name != "AT_HOME")
                } else {
                    None
                }
            })?;
        Some((name, vector, selected))
    })
}

fn angle_write(view: View<'_>, pair: Member, target: f64) -> DeviceResult<VectorWrite> {
    if !(0.0..360.0).contains(&target) {
        return Err(DeviceError::invalid(
            "INDI angle must be in [0, 360) degrees",
        ));
    }
    let number = view
        .number(pair)
        .ok_or_else(|| DeviceError::not_supported(pair.0))?;
    let metadata = number.member.number.as_ref();
    let target = [target, target - 360.0, target + 360.0]
        .into_iter()
        .find(|target| {
            metadata.is_none_or(|metadata| {
                metadata.min.is_none_or(|min| *target >= min)
                    && metadata.max.is_none_or(|max| *target <= max)
            })
        })
        .ok_or_else(|| DeviceError::invalid(format!("angle outside INDI {} range", pair.0)))?;
    view.number_write(pair, target)
}

fn supports(view: View<'_>, pair: Member, kind: VectorKind) -> bool {
    view.vector(pair.0, kind).is_some_and(|vector| {
        vector.permission != Some(Permission::ReadOnly)
            && vector
                .members
                .iter()
                .any(|member| member.name == pair.1 && member.value.kind() == kind)
    })
}

fn state(view: View<'_>, name: &str, kind: VectorKind) -> PropertyState {
    view.vector(name, kind)
        .map_or(PropertyState::Idle, |vector| vector.state)
}

fn at_angle(current: f64, target: f64) -> bool {
    angle_distance(current, target) <= ARRIVAL_TOLERANCE
}

fn angle_distance(current: f64, target: f64) -> f64 {
    ((current - target + 180.0).rem_euclid(360.0) - 180.0).abs()
}

fn driver_error(message: impl Into<String>) -> DeviceError {
    DeviceError::new(ErrorKind::Driver, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockDriver, echo};
    use crate::property::PropertyStore;
    use crate::protocol::{ServerMessage, decode};

    const ROTATOR: &str = r#"<defNumberVector device="Rig" name="ABS_ROTATOR_ANGLE" perm="rw" state="Ok">
        <defNumber name="ANGLE" min="-180" max="180">10</defNumber></defNumberVector>"#;
    const SHUTTER: &str = r#"<defSwitchVector device="Rig" name="DOME_SHUTTER" perm="rw" state="Ok">
        <defSwitch name="SHUTTER_OPEN">Off</defSwitch><defSwitch name="SHUTTER_CLOSE">On</defSwitch></defSwitchVector>"#;
    const DOME_PARK: &str = r#"<defSwitchVector device="Rig" name="DOME_PARK" perm="rw" state="Ok">
        <defSwitch name="PARK">Off</defSwitch></defSwitchVector>"#;

    fn apply(store: &mut PropertyStore, frame: &str) {
        match decode(frame.as_bytes(), 0).unwrap() {
            ServerMessage::Define(definition) => store.define(definition),
            ServerMessage::Set { update, .. } => assert!(store.update(update)),
            message => panic!("unexpected fixture message {message:?}"),
        }
    }

    fn view(store: &PropertyStore) -> View<'_> {
        View::new(store, "Rig")
    }

    #[test]
    fn rotator_reports_one_angle_and_encodes_equivalent_signed_targets() {
        let mut store = PropertyStore::new();
        apply(&mut store, ROTATOR);
        let view = view(&store);
        let caps = rotator_caps(view);
        assert!(caps.can_move && caps.can_move_mechanical);
        assert!(!caps.can_sync && !caps.can_halt);
        let write = angle_write(view, ROTATOR_ANGLE, 359.0).unwrap();
        assert_eq!(write.values, [("ANGLE".into(), MemberValue::Number(-1.0))]);
        assert!(at_angle(359.5, 0.0));
        assert!(angle_write(view, ROTATOR_ANGLE, f64::NAN).is_err());
        let status = rotator_status(view, &mut None).unwrap();
        assert!(at_angle(status.position_deg, 10.0));
        assert_eq!(status.mechanical_position_deg, Some(10.0));
    }

    #[test]
    fn rotator_waits_out_stale_status_and_rejects_a_move_that_stops_short() {
        let mut store = PropertyStore::new();
        apply(&mut store, ROTATOR);
        let mut motion = Some(Motion::new(80.0));
        assert!(rotator_status(view(&store), &mut motion).unwrap().moving);
        apply(
            &mut store,
            r#"<setNumberVector device="Rig" name="ABS_ROTATOR_ANGLE" state="Busy">
            <oneNumber name="ANGLE">10</oneNumber></setNumberVector>"#,
        );
        assert!(rotator_status(view(&store), &mut motion).unwrap().moving);
        apply(
            &mut store,
            r#"<setNumberVector device="Rig" name="ABS_ROTATOR_ANGLE" state="Ok">
            <oneNumber name="ANGLE">57</oneNumber></setNumberVector>"#,
        );
        let error = rotator_status(view(&store), &mut motion).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Driver);
        assert!(motion.is_none());
    }

    #[test]
    fn dome_does_not_report_parked_while_the_park_vector_is_busy() {
        let mut store = PropertyStore::new();
        apply(&mut store, DOME_PARK);
        let mut progress = DomeProgress {
            motion: Some(Motion::new(DomeTarget::Park)),
            next: None,
        };
        apply(
            &mut store,
            r#"<setSwitchVector device="Rig" name="DOME_PARK" state="Busy">
            <oneSwitch name="PARK">On</oneSwitch></setSwitchVector>"#,
        );
        let moving = progress.status(view(&store)).unwrap();
        assert!(moving.slewing);
        assert_eq!(moving.at_park, Some(false));
        apply(
            &mut store,
            r#"<setSwitchVector device="Rig" name="DOME_PARK" state="Ok">
            <oneSwitch name="PARK">On</oneSwitch></setSwitchVector>"#,
        );
        let parked = progress.status(view(&store)).unwrap();
        assert!(!parked.slewing);
        assert_eq!(parked.at_park, Some(true));
        assert!(progress.motion.is_none());
    }

    #[test]
    fn dome_reports_unknown_shutter_position_as_a_motion_failure() {
        let mut store = PropertyStore::new();
        apply(&mut store, SHUTTER);
        let mut progress = DomeProgress {
            motion: Some(Motion::new(DomeTarget::Shutter(true))),
            next: None,
        };
        assert_eq!(
            dome_status(view(&store)).shutter,
            Some(ShutterState::Closed)
        );
        assert_eq!(
            progress.status(view(&store)).unwrap().shutter,
            Some(ShutterState::Opening)
        );
        apply(
            &mut store,
            r#"<setSwitchVector device="Rig" name="DOME_SHUTTER" state="Idle"/>"#,
        );
        assert_eq!(
            progress.status(view(&store)).unwrap_err().kind,
            ErrorKind::Driver
        );
        assert_eq!(dome_status(view(&store)).shutter, None);
    }

    #[test]
    fn dome_homing_uses_the_command_member_and_does_not_write_indicators() {
        let mut store = PropertyStore::new();
        apply(
            &mut store,
            r#"<defSwitchVector device="Rig" name="HOME_PARK" perm="rw">
            <defSwitch name="AT_HOME">Off</defSwitch><defSwitch name="UNPARK">Off</defSwitch>
            </defSwitchVector>"#,
        );
        assert!(!dome_caps(view(&store)).can_find_home);
        apply(
            &mut store,
            r#"<defSwitchVector device="Rig" name="FIND_HOME" perm="rw">
            <defSwitch name="SEARCH">Off</defSwitch></defSwitchVector>"#,
        );
        assert!(dome_caps(view(&store)).can_find_home);
        let (property, write) = home_write(view(&store)).unwrap();
        assert_eq!(property, "FIND_HOME");
        assert_eq!(write.values, [("SEARCH".into(), MemberValue::Switch(true))]);
    }

    const PARKED: &str = r#"<defSwitchVector device="Rig" name="DOME_PARK" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="PARK">On</defSwitch><defSwitch name="UNPARK">Off</defSwitch></defSwitchVector>"#;
    const AZIMUTH: &str = r#"<defNumberVector device="Rig" name="ABS_DOME_POSITION" state="Ok" perm="rw"><defNumber name="DOME_ABSOLUTE_POSITION" min="0" max="360">10</defNumber></defNumberVector>"#;

    fn park_update(state: &str, parked: bool) -> String {
        let (park, unpark) = if parked { ("On", "Off") } else { ("Off", "On") };
        format!(
            r#"<setSwitchVector device="Rig" name="DOME_PARK" state="{state}"><oneSwitch name="PARK">{park}</oneSwitch><oneSwitch name="UNPARK">{unpark}</oneSwitch></setSwitchVector>"#
        )
    }

    async fn dome(driver: &MockDriver) -> Dome {
        let mut dome = Dome::new(driver.client.clone(), "Rig", TransportSettings::Current);
        dome.connect().await.unwrap();
        dome
    }

    #[test]
    fn a_shutter_with_no_switch_on_is_unknown_and_not_closed() {
        for (state, open, close, expected) in [
            ("Ok", "Off", "Off", None),
            ("Busy", "Off", "Off", None),
            ("Ok", "On", "On", None),
            ("Idle", "Off", "On", None),
            ("Ok", "Off", "On", Some(ShutterState::Closed)),
            ("Busy", "Off", "On", Some(ShutterState::Closing)),
            ("Ok", "On", "Off", Some(ShutterState::Open)),
            ("Alert", "Off", "Off", Some(ShutterState::Error)),
        ] {
            let mut store = PropertyStore::new();
            apply(
                &mut store,
                &format!(
                    r#"<defSwitchVector device="Rig" name="DOME_SHUTTER" perm="rw" state="{state}"><defSwitch name="SHUTTER_OPEN">{open}</defSwitch><defSwitch name="SHUTTER_CLOSE">{close}</defSwitch></defSwitchVector>"#
                ),
            );
            assert_eq!(
                dome_status(view(&store)).shutter,
                expected,
                "{state} {open} {close}"
            );
        }
    }

    #[test]
    fn a_roof_that_only_parks_reports_its_park_state_as_shutter() {
        let mut store = PropertyStore::new();
        apply(&mut store, PARKED);
        assert!(dome_caps(view(&store)).can_set_shutter);
        for (state, parked, expected) in [
            ("Ok", true, Some(ShutterState::Closed)),
            ("Busy", false, Some(ShutterState::Opening)),
            ("Ok", false, Some(ShutterState::Open)),
            ("Busy", true, Some(ShutterState::Closing)),
            ("Alert", true, Some(ShutterState::Error)),
            ("Idle", true, None),
            ("Idle", false, None),
        ] {
            apply(&mut store, &park_update(state, parked));
            assert_eq!(
                dome_status(view(&store)).shutter,
                expected,
                "{state} {parked}"
            );
        }
    }

    #[test]
    fn the_park_state_of_a_dome_is_not_its_shutter() {
        // A rotating dome whose shutter is moved by hand.
        let mut store = PropertyStore::new();
        apply(&mut store, PARKED);
        apply(&mut store, AZIMUTH);
        assert!(!dome_caps(view(&store)).can_set_shutter);
        assert_eq!(dome_status(view(&store)).shutter, None);

        // A dome with its own shutter keeps both apart.
        apply(&mut store, SHUTTER);
        apply(&mut store, &park_update("Ok", false));
        let status = dome_status(view(&store));
        assert_eq!(status.shutter, Some(ShutterState::Closed));
        assert_eq!(status.at_park, Some(false));
    }

    #[tokio::test]
    async fn a_roof_opens_by_unparking_and_closes_by_parking() {
        let driver = MockDriver::start(PARKED, |frame| echo(frame, "Busy")).await;
        let mut roof = dome(&driver).await;
        assert!(roof.capabilities().await.unwrap().can_set_shutter);
        roof.close_shutter().await.unwrap();
        assert_eq!(driver.writes(), [""; 0]);

        roof.open_shutter().await.unwrap();
        let moving = roof.status().await.unwrap();
        assert_eq!(moving.shutter, Some(ShutterState::Opening));
        driver.send(&park_update("Ok", false)).await;
        let open = roof.status().await.unwrap();
        assert_eq!(open.shutter, Some(ShutterState::Open));

        roof.close_shutter().await.unwrap();
        let moving = roof.status().await.unwrap();
        assert_eq!(moving.shutter, Some(ShutterState::Closing));
        assert_eq!(moving.at_park, Some(false));
        driver.send(&park_update("Ok", true)).await;
        let closed = roof.status().await.unwrap();
        assert_eq!(closed.shutter, Some(ShutterState::Closed));
        assert_eq!(driver.writes(), ["DOME_PARK.UNPARK", "DOME_PARK.PARK"]);
    }

    #[tokio::test]
    async fn a_roof_that_loses_its_position_while_opening_is_a_failure() {
        let driver = MockDriver::start(PARKED, |frame| echo(frame, "Busy")).await;
        let mut roof = dome(&driver).await;
        roof.open_shutter().await.unwrap();
        driver.send(&park_update("Idle", false)).await;
        assert_eq!(roof.status().await.unwrap_err().kind, ErrorKind::Driver);
        assert_eq!(roof.status().await.unwrap().shutter, None);
    }

    #[tokio::test]
    async fn a_parked_dome_unparks_before_it_slews() {
        let driver =
            MockDriver::start(&format!("{PARKED}{AZIMUTH}"), |frame| echo(frame, "Busy")).await;
        let mut dome = dome(&driver).await;
        dome.slew_to(90.0).await.unwrap();
        let unparking = dome.status().await.unwrap();
        assert!(unparking.slewing);
        assert_eq!(unparking.at_park, Some(false));
        assert_eq!(driver.writes(), ["DOME_PARK.UNPARK"]);
        assert_eq!(dome.slew_to(20.0).await.unwrap_err().kind, ErrorKind::Busy);

        driver.send(&park_update("Ok", false)).await;
        assert!(dome.status().await.unwrap().slewing);
        assert_eq!(
            driver.writes(),
            [
                "DOME_PARK.UNPARK",
                "ABS_DOME_POSITION.DOME_ABSOLUTE_POSITION=90"
            ]
        );
        driver
            .send(r#"<setNumberVector device="Rig" name="ABS_DOME_POSITION" state="Ok"><oneNumber name="DOME_ABSOLUTE_POSITION">90</oneNumber></setNumberVector>"#)
            .await;
        assert!(!dome.status().await.unwrap().slewing);
    }

    #[tokio::test]
    async fn a_failed_unpark_stops_a_slew_but_not_the_closing_of_the_shutter() {
        let open = SHUTTER
            .replace(r#""SHUTTER_OPEN">Off"#, r#""SHUTTER_OPEN">On"#)
            .replace(r#""SHUTTER_CLOSE">On"#, r#""SHUTTER_CLOSE">Off"#);
        let driver = MockDriver::start(&format!("{PARKED}{AZIMUTH}{open}"), |frame| {
            echo(frame, "Busy")
        })
        .await;
        let mut dome = dome(&driver).await;
        dome.slew_to(90.0).await.unwrap();
        driver.send(&park_update("Alert", true)).await;
        assert_eq!(dome.status().await.unwrap_err().kind, ErrorKind::Driver);
        assert_eq!(driver.writes(), ["DOME_PARK.UNPARK"]);

        dome.close_shutter().await.unwrap();
        assert_eq!(
            dome.status().await.unwrap().shutter,
            Some(ShutterState::Closing)
        );
        driver.send(&park_update("Alert", true)).await;
        assert_eq!(
            dome.status().await.unwrap().shutter,
            Some(ShutterState::Closing)
        );
        assert_eq!(driver.writes()[1..], ["DOME_SHUTTER.SHUTTER_CLOSE"]);
    }

    #[tokio::test]
    async fn a_halt_during_the_unpark_drops_the_slew() {
        let driver = MockDriver::start(
            &format!(
                r#"{PARKED}{AZIMUTH}<defSwitchVector device="Rig" name="DOME_ABORT_MOTION" state="Ok" perm="rw" rule="AtMostOne"><defSwitch name="ABORT">Off</defSwitch></defSwitchVector>"#
            ),
            |frame| echo(frame, "Busy"),
        )
        .await;
        let mut dome = dome(&driver).await;
        dome.slew_to(90.0).await.unwrap();
        dome.halt().await.unwrap();
        driver.send(&park_update("Ok", false)).await;
        assert!(!dome.status().await.unwrap().slewing);
        assert_eq!(
            driver.writes(),
            ["DOME_PARK.UNPARK", "DOME_ABORT_MOTION.ABORT"]
        );
    }

    #[tokio::test]
    async fn following_by_the_driver_is_switched_off_before_a_slew() {
        let driver = MockDriver::start(
            &format!(
                r#"{AZIMUTH}<defSwitchVector device="Rig" name="DOME_AUTOSYNC" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="DOME_AUTOSYNC_ENABLE">On</defSwitch><defSwitch name="DOME_AUTOSYNC_DISABLE">Off</defSwitch></defSwitchVector>"#
            ),
            |frame| echo(frame, "Ok"),
        )
        .await;
        let mut dome = dome(&driver).await;
        dome.slew_to(90.0).await.unwrap();
        assert!(!dome.status().await.unwrap().slewing);
        dome.slew_to(20.0).await.unwrap();
        assert_eq!(
            driver.writes(),
            [
                "DOME_AUTOSYNC.DOME_AUTOSYNC_DISABLE",
                "ABS_DOME_POSITION.DOME_ABSOLUTE_POSITION=90",
                "ABS_DOME_POSITION.DOME_ABSOLUTE_POSITION=20"
            ]
        );
    }

    #[tokio::test]
    async fn a_dome_that_defines_its_position_late_can_slew() {
        let driver = MockDriver::start(PARKED, |frame| echo(frame, "Ok")).await;
        let late = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            driver.send(AZIMUTH).await;
        };
        let (mut dome, ()) = tokio::join!(dome(&driver), late);
        let caps = dome.capabilities().await.unwrap();
        assert!(caps.can_slew);
        assert!(!caps.can_set_shutter);
    }

    #[tokio::test]
    async fn a_rotator_syncs_with_the_standard_or_the_old_name() {
        for (vector, member) in ROTATOR_SYNCS {
            let driver = MockDriver::start(
                &format!(
                    r#"{ROTATOR}<defNumberVector device="Rig" name="{vector}" state="Ok" perm="rw"><defNumber name="{member}" min="0" max="360">0</defNumber></defNumberVector>"#
                ),
                |frame| echo(frame, "Ok"),
            )
            .await;
            let mut rotator =
                Rotator::new(driver.client.clone(), "Rig", TransportSettings::Current);
            rotator.connect().await.unwrap();
            assert!(rotator.capabilities().await.unwrap().can_sync);
            rotator.sync(45.0).await.unwrap();
            assert_eq!(driver.writes(), [format!("{vector}.{member}=45")]);
        }
    }
}
