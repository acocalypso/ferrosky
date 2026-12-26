// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/UniversalPolarAlignmentBaseVM.cs (nudges and backlash clearing)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPAVM.cs (home, calibration result, parameter push)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (alignment commands)

//! The adjuster a client drives.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::aapa::{self, StepMoves};
use crate::adjuster::{
    AdjusterIdentity, AdjusterKind, AdjusterStatus, Axis, Capabilities, Direction, MotionPermit,
    MoveOutcome, PolarAdjuster, StopSupport,
};
use crate::backlash::compensation;
use crate::engagement::EngagementState;
use crate::oapa::{
    self, BoardEvents, CalibrationReport, CalibrationRequest, ControllerStatus, Event,
    MAX_PER_DRAIN, SelfAligning, protocol_warning, tolerance,
};
use crate::port::{Address, Opener};
use crate::session::{Family, Jog, Session};
use crate::settings::{AdjusterSettings, speed_range};
use crate::wire::{Sending, Timing};

/// Home in controller steps, so that a changed factor still leads back to the same place.
#[derive(Clone, Copy)]
struct Home {
    steps: [f32; 2],
    /// Dropouts when it was stored: the counters may restart with the controller.
    reopened: u64,
}

/// An Avalon UPA, OAPA or AAPA adjuster on a serial port or, for the latter two, in the network.
pub struct MotorAdjuster {
    family: &'static Family,
    address: String,
    opener: Opener,
    timing: Timing,
    settings: Mutex<AdjusterSettings>,
    session: Mutex<Option<Arc<Session>>>,
    /// Held while connecting, disconnecting and changing settings.
    changing: tokio::sync::Mutex<()>,
    stops: watch::Sender<u64>,
    engagement: EngagementState,
    home: Mutex<Option<Home>>,
    tolerance: Mutex<Option<f64>>,
    events: tokio::sync::Mutex<BoardEvents>,
}

impl MotorAdjuster {
    /// An adjuster at `address`. Opens nothing.
    ///
    /// `engagement` should live as long as the process, see [`EngagementState`].
    pub fn new(
        kind: AdjusterKind,
        address: &Address,
        settings: AdjusterSettings,
        engagement: EngagementState,
    ) -> DeviceResult<Self> {
        let family = family(kind)?;
        if kind == AdjusterKind::AvalonUpa && matches!(address, Address::Tcp { .. }) {
            return Err(DeviceError::not_supported(
                "a network connection to the UPA",
            ));
        }
        if matches!(address, Address::WebSocket { .. }) {
            return Err(DeviceError::not_supported(
                "a WebSocket connection to this adjuster",
            ));
        }
        Self::with_opener(
            family,
            address.to_string(),
            address.opener(family.control_lines),
            Timing::of(family),
            &settings,
            engagement,
        )
    }

    pub(crate) fn with_opener(
        family: &'static Family,
        address: String,
        opener: Opener,
        timing: Timing,
        settings: &AdjusterSettings,
        engagement: EngagementState,
    ) -> DeviceResult<Self> {
        Ok(Self {
            family,
            address,
            opener,
            timing,
            settings: Mutex::new(settings.normalized(family.kind)?),
            session: Mutex::new(None),
            changing: tokio::sync::Mutex::new(()),
            stops: watch::Sender::new(0),
            engagement,
            home: Mutex::new(None),
            tolerance: Mutex::new(None),
            events: tokio::sync::Mutex::new(BoardEvents::default()),
        })
    }

    fn session(&self) -> DeviceResult<Arc<Session>> {
        self.session
            .lock()
            .clone()
            .ok_or_else(DeviceError::not_connected)
    }

    fn identify(&self, session: &Session) -> AdjusterIdentity {
        let greeting = &session.greeting;
        AdjusterIdentity {
            kind: self.family.kind,
            name: self.family.name,
            address: self.address.clone(),
            firmware: greeting.firmware.clone(),
            protocol: greeting.protocol,
            move_cap_limit: greeting.move_cap_limit,
            warning: greeting.warning.clone(),
        }
    }

    /// The legs of a move and of the backlash compensation after it. OAPA gets plain hand moves:
    /// the controller compensates in its own alignment.
    fn compensated(
        &self,
        axis: Axis,
        settings: &AdjusterSettings,
        direction: Direction,
    ) -> Vec<Jog> {
        let play = match self.family.kind {
            AdjusterKind::AvalonUpa => settings.axis(axis).backlash,
            // AAPA adds its play to the move, see `aapa::steps_with_play`.
            AdjusterKind::Oapa | AdjusterKind::Aapa | AdjusterKind::MlastroRpa => 0.0,
        };
        compensation(play, direction)
            .into_iter()
            .flatten()
            .map(|leg| Jog::By(leg * settings.axis(axis).steps_per_unit))
            .collect()
    }

    /// A relative move without the limit for hand moves.
    pub(crate) async fn nudge(
        &self,
        permit: MotionPermit,
        axis: Axis,
        amount: f64,
    ) -> DeviceResult<MoveOutcome> {
        let session = self.session()?;
        let settings = self.settings();
        let axis_settings = settings.axis(axis);
        let amount = if axis_settings.reversed {
            -amount
        } else {
            amount
        };
        let steps = if self.family.kind == AdjusterKind::Aapa {
            {
                let side = self.engagement.known(self.family.kind, axis);
                aapa::steps_with_play(amount, axis_settings, side)?
            }
        } else {
            amount * axis_settings.steps_per_unit
        };
        let mut legs = vec![Jog::By(steps)];
        legs.extend(self.compensated(axis, &settings, Direction::of(amount)));
        let tolerance = *self.tolerance.lock();
        session
            .travel(permit.0, axis, &settings, tolerance, legs)
            .await
    }

    fn stored_home(&self, session: &Session) -> Option<Home> {
        let home = *self.home.lock();
        home.filter(|home| home.reopened == session.reopened())
    }

    fn in_units(settings: &AdjusterSettings, steps: [f32; 2]) -> [f64; 2] {
        [Axis::Azimuth, Axis::Altitude]
            .map(|axis| f64::from(steps[axis.index()]) / settings.axis(axis).steps_per_unit)
    }

    fn aligning_session(&self) -> DeviceResult<Arc<Session>> {
        let session = self.session()?;
        match protocol_warning(session.greeting.protocol) {
            None => Ok(session),
            Some(warning) => Err(DeviceError::new(ErrorKind::NotSupported, warning)),
        }
    }

    async fn steer(&self, permit: MotionPermit, command: String) -> DeviceResult<()> {
        let session = self.aligning_session()?;
        let tolerance = *self.tolerance.lock();
        session
            .ensure_configured(&self.settings(), tolerance)
            .await?;
        session.steer(command, permit.0).await?;
        Ok(())
    }
}

fn family(kind: AdjusterKind) -> DeviceResult<&'static Family> {
    match kind {
        AdjusterKind::AvalonUpa => Ok(&crate::avalon::FAMILY),
        AdjusterKind::Oapa => Ok(&oapa::FAMILY),
        AdjusterKind::Aapa => Ok(&aapa::FAMILY),
        AdjusterKind::MlastroRpa => Err(DeviceError::not_supported(
            "MLAstro RPA here (use `create_adjuster` or `MlastroAdjuster`)",
        )),
    }
}

impl StepMoves for MotorAdjuster {
    fn move_steps(
        &self,
        permit: MotionPermit,
        axis: Axis,
        steps: i32,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            if self.family.kind != AdjusterKind::Aapa {
                return Err(DeviceError::not_supported("a move in motor steps"));
            }
            if steps.unsigned_abs() > aapa::MAX_STEP_MOVE.unsigned_abs() {
                return Err(DeviceError::invalid(format!(
                    "a move may have at most {} steps",
                    aapa::MAX_STEP_MOVE
                )));
            }
            let legs = [Jog::By(f64::from(steps))];
            self.session()?
                .travel(permit.0, axis, &self.settings(), None, legs)
                .await
        })
    }
}

impl PolarAdjuster for MotorAdjuster {
    fn kind(&self) -> AdjusterKind {
        self.family.kind
    }

    fn capabilities(&self) -> Capabilities {
        let avalon = self.family.kind == AdjusterKind::AvalonUpa;
        Capabilities {
            stop: if avalon {
                StopSupport::JogCancel
            } else {
                StopSupport::Native
            },
            home: true,
            altitude_backlash: !avalon,
            self_aligning: self.runs_alignment(),
            tcp: !avalon,
            speed: speed_range(self.family.kind),
            max_relative_move: self.family.max_relative_move,
        }
    }

    fn settings(&self) -> AdjusterSettings {
        *self.settings.lock()
    }

    fn apply_settings(
        &self,
        settings: AdjusterSettings,
    ) -> BoxFuture<'_, DeviceResult<AdjusterSettings>> {
        Box::pin(async move {
            let _changing = self.changing.lock().await;
            let kind = self.family.kind;
            let previous = self.settings();
            let mut settings = settings.normalized(kind)?;
            if kind == AdjusterKind::Oapa {
                settings = settings.reconciled(&previous);
            }
            let session = self.session.lock().clone();
            if let Some(session) = session.filter(|session| session.is_open()) {
                if session.is_driving() {
                    return Err(DeviceError::busy(
                        "the settings cannot change while an axis moves",
                    ));
                }
                if kind == AdjusterKind::Oapa {
                    let limit = session.greeting.move_cap_limit;
                    settings.oapa.move_cap = settings.oapa.move_cap.min(limit);
                }
                if kind == AdjusterKind::Aapa {
                    aapa::adopt_microsteps(&mut settings, &session.last());
                }
                // Stored first: should the controller miss a part, the next move sends the rest.
                *self.settings.lock() = settings;
                let tolerance = *self.tolerance.lock();
                session.configure(&settings, tolerance).await?;
            } else {
                *self.settings.lock() = settings;
            }
            Ok(settings)
        })
    }

    fn connect(&self) -> BoxFuture<'_, DeviceResult<AdjusterIdentity>> {
        Box::pin(async move {
            let _changing = self.changing.lock().await;
            let present = self.session.lock().clone();
            if let Some(session) = present {
                if session.is_open() {
                    return Ok(self.identify(&session));
                }
                session.close().await;
                *self.session.lock() = None;
            }
            // Requests from before this connection may not move it.
            self.stops.send_modify(|stops| *stops += 1);
            *self.home.lock() = None;
            *self.tolerance.lock() = None;
            *self.events.lock().await = BoardEvents::default();
            if !self.family.keeps_engagement {
                self.engagement.forget(self.family.kind);
            }
            let session = Session::open(
                self.family,
                self.timing.clone(),
                Arc::clone(&self.opener),
                self.stops.clone(),
                self.engagement.clone(),
                &self.settings(),
            )
            .await
            .map_err(|error| DeviceError::new(error.kind, format!("{}: {error}", self.address)))?;
            if self.family.kind == AdjusterKind::Aapa {
                aapa::adopt_microsteps(&mut self.settings.lock(), &session.last());
            }
            let identity = self.identify(&session);
            tracing::info!(?identity, "polar adjuster connected");
            *self.session.lock() = Some(Arc::new(session));
            Ok(identity)
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let driving = self
                .session
                .lock()
                .as_ref()
                .is_some_and(|session| session.is_driving());
            // Before waiting for anything else.
            let stopped = if driving { self.stop().await } else { Ok(()) };
            let _changing = self.changing.lock().await;
            let session = self.session.lock().take();
            if let Some(session) = session {
                self.stops.send_modify(|stops| *stops += 1);
                if stopped.is_ok() && session.is_open() {
                    session.save_position().await;
                }
                session.close().await;
            }
            stopped
        })
    }

    fn is_connected(&self) -> bool {
        self.session
            .lock()
            .as_ref()
            .is_some_and(|session| session.is_open())
    }

    fn identity(&self) -> Option<AdjusterIdentity> {
        let session = self.session.lock().clone()?;
        session.is_open().then(|| self.identify(&session))
    }

    fn status(&self) -> BoxFuture<'_, DeviceResult<AdjusterStatus>> {
        Box::pin(async move {
            let session = self.session()?;
            let frame = session.poll().await?;
            let settings = self.settings();
            let [azimuth, altitude] = Self::in_units(&settings, frame.position);
            Ok(AdjusterStatus {
                moving: frame.is_moving(),
                controller_run: session.controller_run(),
                azimuth,
                altitude,
                engaged: session.engaged(),
                home: self
                    .stored_home(&session)
                    .map(|home| Self::in_units(&settings, home.steps)),
                state: frame.state,
            })
        })
    }

    fn permit(&self) -> MotionPermit {
        MotionPermit(*self.stops.borrow())
    }

    fn move_relative(
        &self,
        permit: MotionPermit,
        axis: Axis,
        amount: f64,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            let limit = self.family.max_relative_move;
            if !(amount.is_finite() && amount.abs() <= limit) {
                return Err(DeviceError::invalid(format!(
                    "a move must be between -{limit} and {limit}"
                )));
            }
            if amount == 0.0 {
                return Ok(MoveOutcome::Reached);
            }
            self.nudge(permit, axis, amount).await
        })
    }

    fn stop(&self) -> BoxFuture<'_, DeviceResult<()>> {
        // Outside the future: it has to go out even if nobody polls.
        self.stops.send_modify(|stops| *stops += 1);
        let session = self.session.lock().clone();
        let sent = session.as_ref().map(|session| session.send_stop());
        Box::pin(async move {
            let (Some(session), Some(sent)) = (session, sent) else {
                return Err(DeviceError::not_connected());
            };
            session.halted(sent).await
        })
    }

    fn request_stop(&self) {
        self.stops.send_modify(|stops| *stops += 1);
        if let Some(session) = self.session.lock().as_ref() {
            drop(session.send_stop());
        }
    }

    fn set_home(&self) -> BoxFuture<'_, DeviceResult<[f64; 2]>> {
        Box::pin(async move {
            let session = self.session()?;
            if session.is_driving() {
                return Err(DeviceError::busy(
                    "home cannot be stored while an axis moves",
                ));
            }
            // Asked now: a position from an earlier poll may be out of date.
            let steps = session.poll().await?.position;
            *self.home.lock() = Some(Home {
                steps,
                reopened: session.reopened(),
            });
            Ok(Self::in_units(&self.settings(), steps))
        })
    }

    fn go_home(&self, permit: MotionPermit) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            let session = self.session()?;
            let home = self.stored_home(&session).ok_or_else(|| {
                DeviceError::new(ErrorKind::Conflict, "no home position is stored")
            })?;
            let settings = self.settings();
            let tolerance = *self.tolerance.lock();
            for axis in [Axis::Azimuth, Axis::Altitude] {
                let target = home.steps[axis.index()];
                let position = session.poll().await?.position[axis.index()];
                let direction = Direction::of(f64::from(target - position));
                let mut legs = vec![Jog::To(target)];
                legs.extend(self.compensated(axis, &settings, direction));
                let outcome = session
                    .travel(permit.0, axis, &settings, tolerance, legs)
                    .await?;
                if outcome != MoveOutcome::Reached {
                    return Ok(outcome);
                }
            }
            Ok(MoveOutcome::Reached)
        })
    }

    fn self_aligning(&self) -> Option<&dyn SelfAligning> {
        (self.family.kind == AdjusterKind::Oapa).then_some(self)
    }

    fn step_moves(&self) -> Option<&dyn StepMoves> {
        (self.family.kind == AdjusterKind::Aapa).then_some(self)
    }
}

impl SelfAligning for MotorAdjuster {
    fn runs_alignment(&self) -> bool {
        self.family.kind == AdjusterKind::Oapa && self.aligning_session().is_ok()
    }

    fn sync_tolerance(&self, arcmin: f64) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let known = *self.tolerance.lock();
            let changed = known.is_none_or(|known| (known - arcmin).abs() > f64::EPSILON);
            // None or zero leaves the controller its own.
            if arcmin.is_finite() && arcmin > 0.0 && changed {
                let session = self.aligning_session()?;
                session.command(tolerance(arcmin), Sending::Plain).await?;
                *self.tolerance.lock() = Some(arcmin);
            }
            Ok(())
        })
    }

    fn forward_error(
        &self,
        permit: MotionPermit,
        azimuth_arcmin: f64,
        altitude_arcmin: f64,
    ) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            if !(azimuth_arcmin.is_finite() && altitude_arcmin.is_finite()) {
                return Err(DeviceError::invalid("the polar error must be a number"));
            }
            let command = format!("$E={azimuth_arcmin:.3},{altitude_arcmin:.3}");
            self.steer(permit, command).await
        })
    }

    fn controller_status(&self) -> BoxFuture<'_, DeviceResult<ControllerStatus>> {
        Box::pin(async move {
            let session = self.aligning_session()?;
            let reply = session.command("$L?".into(), Sending::Plain).await?;
            Ok(ControllerStatus::parse(&reply))
        })
    }

    fn request_calibration(
        &self,
        permit: MotionPermit,
        request: CalibrationRequest,
    ) -> BoxFuture<'_, DeviceResult<()>> {
        let command = match request {
            CalibrationRequest::ThenAlign => "$C=1",
            CalibrationRequest::Only => "$C=2",
        };
        Box::pin(self.steer(permit, command.into()))
    }

    fn stop_calibration(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let session = self.aligning_session()?;
            session.command("$C=0".into(), Sending::Plain).await?;
            Ok(())
        })
    }

    fn calibration_report(&self) -> BoxFuture<'_, DeviceResult<CalibrationReport>> {
        Box::pin(async move {
            let session = self.aligning_session()?;
            let reply = session.command("$K?".into(), Sending::Plain).await?;
            Ok(CalibrationReport::parse(&reply))
        })
    }

    fn take_calibration(&self) -> BoxFuture<'_, DeviceResult<Option<AdjusterSettings>>> {
        Box::pin(async move {
            let report = self.calibration_report().await?;
            let _changing = self.changing.lock().await;
            // Not sent back: the controller has these values already.
            Ok(report.result.map(|result| {
                let mut settings = self.settings.lock();
                *settings = settings.with_calibration(&result);
                tracing::info!(?result, "OAPA calibration taken over");
                *settings
            }))
        })
    }

    fn drain_events(&self) -> BoxFuture<'_, DeviceResult<Vec<String>>> {
        Box::pin(async move {
            let session = self.aligning_session()?;
            let mut events = self.events.lock().await;
            let mut lines = Vec::new();
            for _ in 0..MAX_PER_DRAIN {
                let Some(question) = events.question() else {
                    break;
                };
                let reply = session.command(question, Sending::Plain).await?;
                match events.answer(&reply) {
                    Event::Line(line) => {
                        tracing::info!("OAPA board: {line}");
                        lines.push(line);
                    }
                    Event::Restarted => {}
                    Event::End => break,
                }
            }
            Ok(lines)
        })
    }
}

impl Drop for MotorAdjuster {
    fn drop(&mut self) {
        // A move holds the session beyond this object.
        if self
            .session
            .lock()
            .as_ref()
            .is_some_and(|session| session.is_driving())
        {
            self.request_stop();
        }
    }
}
