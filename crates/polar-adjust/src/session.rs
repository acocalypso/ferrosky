// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/UniversalPolarAlignmentBase.cs (moves and their completion)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (completion tolerance, connect sequence)

//! One open connection: configuration, moves and stops.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use parking_lot::Mutex;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

use crate::aapa;
use crate::adjuster::{AdjusterKind, Axis, Direction, MoveOutcome};
use crate::engagement::EngagementState;
use crate::frame::{Frame, movement_timeout};
use crate::oapa::{
    self, LEGACY_MOVE_CAP_LIMIT, controller_parameters, driver_configuration, parse_move_cap_limit,
    parse_protocol_version, protocol_warning,
};
use crate::port::{ControlLines, Opener};
use crate::settings::AdjusterSettings;
use crate::wire::{Sending, Timing, Wire};

/// Between two looks at a moving axis.
const MOVE_POLL: Duration = Duration::from_millis(300);
/// Between two looks at an axis that should come to rest.
const HALT_POLL: Duration = Duration::from_millis(150);
/// Longest deceleration.
const HALT_TIMEOUT: Duration = Duration::from_secs(5);
/// Looks without motion after which the motor counts as stuck.
const STUCK_POLLS: u32 = 5;

/// What differs between the controllers.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent properties, not states"
)]
pub(crate) struct Family {
    pub(crate) kind: AdjusterKind,
    pub(crate) name: &'static str,
    /// Written at once to halt both axes.
    pub(crate) stop: &'static [u8],
    /// Written after `stop` to end a run of the controller.
    pub(crate) end_run: &'static [u8],
    /// Asks for the status without moving anything.
    pub(crate) question: &'static str,
    /// Recognises the status among the lines received.
    pub(crate) parse: fn(&str) -> Option<Frame>,
    /// An `ok` comes before or after the status.
    pub(crate) acknowledges_frame: bool,
    /// Arrival tolerance in units of the axis for a controller that counts whole steps.
    pub(crate) tolerance_arcmin: Option<f64>,
    /// `Idle` short of the target means that the move was ended.
    pub(crate) idle_ends_move: bool,
    /// A dropout during a move is an error at once, even if the link came back.
    pub(crate) dropout_ends_move: bool,
    /// The engaged side of the play is remembered beyond a connection.
    pub(crate) keeps_engagement: bool,
    pub(crate) control_lines: ControlLines,
    pub(crate) reply_timeout: Duration,
    /// Wait before asking again a controller that did not answer after the port opened.
    pub(crate) boot_delay: Duration,
    /// Pauses before each attempt to bring a dropped link back; none leaves it closed.
    pub(crate) reopen_delays: &'static [Duration],
    /// Largest hand move, in units of the axis.
    pub(crate) max_relative_move: f64,
}

impl Family {
    /// A motor cannot get closer than one step.
    fn arrival_tolerance(&self, steps_per_unit: f64) -> f64 {
        if self.kind == AdjusterKind::Aapa {
            // It is told whole steps and reports whole steps.
            return 0.5;
        }
        self.tolerance_arcmin
            .map_or(0.01, |tolerance| (tolerance * steps_per_unit).max(1.0))
    }

    /// Less than this between two looks is no motion.
    fn rest_delta(&self) -> f32 {
        if self.tolerance_arcmin.is_some() {
            1.0
        } else {
            0.01
        }
    }

    fn counts_whole_steps(&self) -> bool {
        self.tolerance_arcmin.is_some()
    }
}

/// What the controller said when it was connected.
#[derive(Clone, Debug)]
pub(crate) struct Greeting {
    pub(crate) firmware: Option<String>,
    pub(crate) protocol: u32,
    pub(crate) move_cap_limit: f64,
    /// Limitation the user should be told about.
    pub(crate) warning: Option<String>,
}

/// Where a jog goes, in controller steps.
#[derive(Clone, Copy)]
pub(crate) enum Jog {
    By(f64),
    To(f32),
}

/// A jog the controller has accepted, in controller steps.
struct Leg {
    start: f32,
    target: f32,
    /// How close to the target counts as there.
    arrival: f64,
    timeout: Duration,
    /// [`Wire::reopened`] when it began.
    reopened: u64,
    /// The controller started less than it was asked for.
    shortened: bool,
}

type StopReply = oneshot::Sender<DeviceResult<()>>;

pub(crate) struct Session {
    pub(crate) greeting: Greeting,
    family: &'static Family,
    wire: Arc<Wire>,
    thread: DeviceThread<Arc<Wire>>,
    /// A thread of its own writes the stops, so that they pass whatever `thread` waits for.
    stopper: mpsc::Sender<StopReply>,
    stops: watch::Sender<u64>,
    engagement: EngagementState,
    /// Held during a move with its compensation. Holds the stop count up to which the axes are
    /// known to be at rest.
    motion: tokio::sync::Mutex<Option<u64>>,
    last: Mutex<Frame>,
    /// [`Wire::reopened`] when the controller last got its configuration.
    configured: AtomicU64,
    unconfigured: AtomicBool,
    /// An axis was moved in this connection.
    moved: AtomicBool,
}

impl Session {
    pub(crate) async fn open(
        family: &'static Family,
        timing: Timing,
        opener: Opener,
        stops: watch::Sender<u64>,
        engagement: EngagementState,
        settings: &AdjusterSettings,
    ) -> DeviceResult<Self> {
        let permit = *stops.borrow();
        let settings = *settings;
        let wire_stops = stops.clone();
        let (tx, rx) = oneshot::channel();
        let thread = DeviceThread::spawn("polar-adjuster", move || {
            let (wire, frame) = Wire::open(family, timing, opener, wire_stops)?;
            let greeting = greet(&wire, &frame, family.kind, &settings)?;
            let _ = tx.send((frame, greeting));
            Ok(wire)
        })?;
        let wire = thread.call(|wire| Ok(Arc::clone(wire))).await?;
        let (frame, greeting) = rx
            .await
            .map_err(|_| DeviceError::new(ErrorKind::Internal, "the adjuster did not start"))?;
        let stopper = spawn_stopper(Arc::clone(&wire))?;
        Ok(Self {
            greeting,
            family,
            configured: AtomicU64::new(wire.reopened()),
            unconfigured: AtomicBool::new(false),
            moved: AtomicBool::new(false),
            wire,
            thread,
            stopper,
            stops,
            engagement,
            motion: tokio::sync::Mutex::new(Some(permit)),
            last: Mutex::new(frame),
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.wire.is_open()
    }

    pub(crate) fn controller_run(&self) -> bool {
        self.wire.controller_run()
    }

    /// A move is in progress or the controller drives the axes.
    pub(crate) fn is_driving(&self) -> bool {
        self.motion.try_lock().is_err() || self.controller_run()
    }

    pub(crate) fn engaged(&self) -> [Direction; 2] {
        [Axis::Azimuth, Axis::Altitude].map(|axis| self.engagement.get(self.family.kind, axis))
    }

    /// Dropouts bridged so far; counters of the controller may have restarted.
    pub(crate) fn reopened(&self) -> u64 {
        self.wire.reopened()
    }

    pub(crate) async fn close(&self) {
        let closed = self.thread.call(|wire| {
            wire.close();
            Ok(())
        });
        if let Err(error) = closed.await {
            tracing::debug!(%error, "closing the polar adjuster");
        }
    }

    pub(crate) async fn poll(&self) -> DeviceResult<Frame> {
        let frame = self.thread.call(|wire| wire.status()).await?;
        self.last.lock().clone_from(&frame);
        Ok(frame)
    }

    pub(crate) async fn command(&self, command: String, sending: Sending) -> DeviceResult<String> {
        self.thread
            .call(move |wire| wire.command(&command, sending))
            .await
    }

    /// A command after which the controller may move the axes on its own.
    pub(crate) async fn steer(&self, command: String, permit: u64) -> DeviceResult<String> {
        self.command(command, Sending::Steering(permit)).await
    }

    /// Send the volatile configuration again when the link was interrupted: the controller may
    /// have restarted with its defaults, and other microsteps would make every move wrong.
    pub(crate) async fn ensure_configured(
        &self,
        settings: &AdjusterSettings,
        tolerance: Option<f64>,
    ) -> DeviceResult<()> {
        let stale = self.unconfigured.load(Ordering::Acquire)
            || self.configured.load(Ordering::Acquire) != self.wire.reopened();
        if stale {
            self.configure(settings, tolerance).await?;
        }
        Ok(())
    }

    /// Send the whole configuration.
    pub(crate) async fn configure(
        &self,
        settings: &AdjusterSettings,
        tolerance: Option<f64>,
    ) -> DeviceResult<()> {
        if self.family.kind == AdjusterKind::AvalonUpa {
            return Ok(());
        }
        self.unconfigured.store(true, Ordering::Release);
        let kind = self.family.kind;
        let greeting = self.greeting.clone();
        let settings = *settings;
        let reopened = self
            .thread
            .call(move |wire| {
                let before = wire.reopened();
                push(wire, kind, &settings, tolerance, &greeting)?;
                Ok(before)
            })
            .await?;
        self.configured.store(reopened, Ordering::Release);
        self.unconfigured.store(false, Ordering::Release);
        Ok(())
    }

    /// Queue a stop. The receiver tells whether it was delivered.
    pub(crate) fn send_stop(&self) -> oneshot::Receiver<DeviceResult<()>> {
        let (tx, rx) = oneshot::channel();
        if self.stopper.send(tx).is_err() {
            tracing::error!("{}: the stop thread is gone", self.family.name);
        }
        rx
    }

    /// Halt the axes and wait until they rest.
    pub(crate) async fn halt(&self) -> DeviceResult<()> {
        self.halted(self.send_stop()).await
    }

    /// Wait until a sent stop is delivered and the axes rest.
    pub(crate) async fn halted(
        &self,
        sent: oneshot::Receiver<DeviceResult<()>>,
    ) -> DeviceResult<()> {
        sent.await.unwrap_or_else(|_| {
            Err(DeviceError::new(
                ErrorKind::Internal,
                "the stop was not sent: an axis may still be moving",
            ))
        })?;
        self.wait_halted().await
    }

    async fn wait_halted(&self) -> DeviceResult<()> {
        let mut deadline = Instant::now() + HALT_TIMEOUT;
        let mut braking = false;
        let mut previous: Option<Frame> = None;
        loop {
            let frame = self.poll().await?;
            if !std::mem::replace(&mut braking, true)
                && let Some(report) = &frame.aapa
            {
                deadline += report.coast();
            }
            let rests = !frame.is_moving()
                && previous
                    .as_ref()
                    .is_some_and(|then| frame.rests_at(then, self.family.rest_delta()));
            if rests {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    format!(
                        "the {} did not come to rest after the stop: an axis may still be moving, \
                         cut its power if it does not stop",
                        self.family.name
                    ),
                )
                .with_reason("polar-adjuster-stop-failed"));
            }
            previous = Some(frame);
            tokio::time::sleep(HALT_POLL).await;
        }
    }

    /// Move one axis through `legs`, one after the other.
    ///
    /// On an error, a stop or when the future is dropped, both axes are stopped.
    pub(crate) async fn travel(
        &self,
        permit: u64,
        axis: Axis,
        settings: &AdjusterSettings,
        tolerance: Option<f64>,
        legs: impl IntoIterator<Item = Jog>,
    ) -> DeviceResult<MoveOutcome> {
        let mut resting = self.motion.lock().await;
        let stops = *self.stops.borrow();
        if permit != stops {
            return Err(DeviceError::cancelled());
        }
        if self.controller_run() {
            return Err(DeviceError::busy(
                "the controller is aligning or calibrating; stop it first",
            ));
        }
        if *resting != Some(stops) {
            self.wait_halted().await?;
            *resting = Some(stops);
        }
        self.ensure_configured(settings, tolerance).await?;
        // Until the end of the move nothing is known to be at rest.
        *resting = None;
        let guard = HaltOnDrop {
            session: Some(self),
        };
        let mut result = Ok(MoveOutcome::Reached);
        for leg in legs {
            result = self.jog(permit, axis, settings, leg).await;
            if !matches!(result, Ok(MoveOutcome::Reached)) {
                break;
            }
        }
        guard.disarm();
        match result {
            Ok(outcome) => {
                *resting = Some(permit);
                Ok(outcome)
            }
            Err(error) if error.kind == ErrorKind::Cancelled => {
                // Whoever stopped has sent the stop already.
                self.wait_halted().await?;
                Err(error)
            }
            Err(error) => {
                if let Err(halt) = self.halt().await {
                    return Err(DeviceError::new(error.kind, format!("{error}; {halt}"))
                        .with_reason("polar-adjuster-stop-failed"));
                }
                *resting = Some(permit);
                Err(error)
            }
        }
    }

    async fn jog(
        &self,
        permit: u64,
        axis: Axis,
        settings: &AdjusterSettings,
        jog: Jog,
    ) -> DeviceResult<MoveOutcome> {
        let reopened = self.wire.reopened();
        let frame = self.poll().await?;
        let leg = if self.family.kind == AdjusterKind::Aapa {
            self.start_steps(permit, axis, settings, jog, &frame, reopened)
                .await?
        } else {
            self.start_feed(permit, axis, settings, jog, &frame, reopened)
                .await?
        };
        let outcome = self.arrive(permit, axis, &leg).await?;
        if leg.shortened {
            return Ok(MoveOutcome::EndedEarly);
        }
        Ok(outcome)
    }

    /// Send a G-code jog (Avalon, OAPA).
    async fn start_feed(
        &self,
        permit: u64,
        axis: Axis,
        settings: &AdjusterSettings,
        jog: Jog,
        frame: &Frame,
        reopened: u64,
    ) -> DeviceResult<Leg> {
        let axis_settings = settings.axis(axis);
        let speed = axis_settings.speed;
        let start = frame.position[axis.index()];
        let (mode, value, mut target) = match jog {
            Jog::By(steps) => {
                let steps = oapa::wire(steps);
                ("G91G21", steps, start + steps)
            }
            Jog::To(position) => ("G53", position, position),
        };
        if self.family.counts_whole_steps() {
            target = target.round_ties_even();
        }
        self.engage(axis, f64::from(target - start));
        let command = format!("$J={mode}{}{value}F{speed}", axis.letter());
        tracing::info!(command, "{}", self.family.name);
        self.command(command, Sending::Motion(permit)).await?;
        Ok(Leg {
            start,
            target,
            arrival: self.family.arrival_tolerance(axis_settings.steps_per_unit),
            timeout: movement_timeout(start, target, speed),
            reopened,
            shortened: false,
        })
    }

    /// Send a move in whole motor steps (AAPA).
    async fn start_steps(
        &self,
        permit: u64,
        axis: Axis,
        settings: &AdjusterSettings,
        jog: Jog,
        frame: &Frame,
        reopened: u64,
    ) -> DeviceResult<Leg> {
        let start = frame.position[axis.index()];
        let steps = aapa::steps_to_go(jog, axis, frame, &settings.aapa)?;
        let mut started = steps;
        if steps != 0 {
            self.engage(axis, f64::from(steps));
            self.moved.store(true, Ordering::Release);
            let command = format!("{}{steps}", axis.letter());
            tracing::info!(command, "{}", self.family.name);
            let reply = self.command(command, Sending::Motion(permit)).await?;
            started = aapa::accepted(&reply, axis, steps)?;
        }
        #[allow(clippy::cast_precision_loss, reason = "checked by steps_to_go")]
        let target = start + started as f32;
        Ok(Leg {
            start,
            target,
            arrival: self.family.arrival_tolerance(1.0),
            timeout: aapa::movement_timeout(steps, axis, frame, settings),
            reopened,
            shortened: started != steps,
        })
    }

    fn engage(&self, axis: Axis, travel: f64) {
        self.engagement
            .set(self.family.kind, axis, Direction::of(travel));
    }

    /// Wait until the axis is where `leg` goes.
    async fn arrive(&self, permit: u64, axis: Axis, leg: &Leg) -> DeviceResult<MoveOutcome> {
        let target = leg.target;
        let began = Instant::now();
        let mut stopped = self.stops.subscribe();
        let mut last = leg.start;
        let mut stuck = 0;
        let mut idle = 0;
        while f64::from((last - target).abs()) > leg.arrival {
            let frame = self.poll().await?;
            if *self.stops.borrow() != permit {
                return Err(DeviceError::cancelled());
            }
            let interrupted = self.wire.reopened() != leg.reopened;
            if interrupted && self.family.dropout_ends_move {
                return Err(self.interrupted());
            }
            let current = frame.position[axis.index()];
            if f64::from((current - target).abs()) <= leg.arrival {
                break;
            }
            idle = if frame.is_idle() { idle + 1 } else { 0 };
            if self.family.idle_ends_move && idle >= 2 {
                if interrupted {
                    return Err(self.interrupted());
                }
                tracing::warn!(current, target, "{}: move ended early", self.family.name);
                return Ok(MoveOutcome::EndedEarly);
            }
            stuck = if (current - last).abs() < self.family.rest_delta() {
                stuck + 1
            } else {
                0
            };
            if stuck > STUCK_POLLS {
                return Err(self.no_arrival("the motor appears stuck", current, target));
            }
            if began.elapsed() > leg.timeout {
                return Err(self.no_arrival("the move took too long", current, target));
            }
            last = current;
            tokio::select! {
                () = tokio::time::sleep(MOVE_POLL) => {}
                _ = stopped.wait_for(|stops| *stops != permit) => {
                    return Err(DeviceError::cancelled());
                }
            }
        }
        Ok(MoveOutcome::Reached)
    }

    fn interrupted(&self) -> DeviceError {
        DeviceError::new(
            ErrorKind::Disconnected,
            format!(
                "the link to the {} was interrupted and the move did not finish",
                self.family.name
            ),
        )
    }

    /// The last status received.
    pub(crate) fn last(&self) -> Frame {
        self.last.lock().clone()
    }

    /// Let an AAPA store where the altitude axis is: a homed controller goes on from the stored
    /// position after a restart, and its limits with it.
    pub(crate) async fn save_position(&self) {
        if self.family.kind != AdjusterKind::Aapa || !self.moved.load(Ordering::Acquire) {
            return;
        }
        let saved = async {
            let frame = self.poll().await?;
            let homed = frame.aapa.and_then(|report| report.homed) == Some(true);
            if frame.is_moving() || !homed {
                return Ok(());
            }
            let reply = self.command(":SAVE".into(), Sending::Plain).await?;
            tracing::info!(reply, "AAPA position stored");
            DeviceResult::Ok(())
        };
        if let Err(error) = saved.await {
            tracing::warn!(%error, "the AAPA did not store its position");
        }
    }

    fn no_arrival(&self, what: &str, current: f32, target: f32) -> DeviceError {
        DeviceError::new(
            ErrorKind::Timeout,
            format!(
                "{}: {what} at step {current} on the way to {target}; check the mechanics and the \
                 end stops",
                self.family.name
            ),
        )
        .with_reason("polar-adjuster-stuck")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.controller_run() {
            // Delivered before the stop thread sees that the session is gone.
            drop(self.send_stop());
        }
    }
}

/// Stops both axes unless the move came to an orderly end.
struct HaltOnDrop<'a> {
    session: Option<&'a Session>,
}

impl HaltOnDrop<'_> {
    fn disarm(mut self) {
        self.session = None;
    }
}

impl Drop for HaltOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(session) = self.session {
            session.stops.send_modify(|stops| *stops += 1);
            drop(session.send_stop());
        }
    }
}

fn spawn_stopper(wire: Arc<Wire>) -> DeviceResult<mpsc::Sender<StopReply>> {
    let (tx, rx) = mpsc::channel::<StopReply>();
    std::thread::Builder::new()
        .name("polar-adjuster-stop".into())
        .spawn(move || {
            for reply in rx {
                let result = wire.stop();
                if let Err(error) = &result {
                    tracing::error!(%error);
                }
                let _ = reply.send(result);
            }
        })
        .map_err(DeviceError::from)?;
    Ok(tx)
}

/// Identify the controller and give it its configuration.
fn greet(
    wire: &Wire,
    frame: &Frame,
    kind: AdjusterKind,
    settings: &AdjusterSettings,
) -> DeviceResult<Greeting> {
    let mut greeting = Greeting {
        firmware: frame.version.clone(),
        protocol: 0,
        move_cap_limit: LEGACY_MOVE_CAP_LIMIT,
        warning: None,
    };
    if kind == AdjusterKind::Oapa {
        let ask = |question| match wire.command(question, Sending::Plain) {
            Err(error) if error.kind == ErrorKind::Timeout => Ok(String::new()),
            reply => reply,
        };
        greeting.protocol = parse_protocol_version(&ask("$P?")?);
        if greeting.protocol >= oapa::ALIGNMENT_PROTOCOL {
            greeting.move_cap_limit = parse_move_cap_limit(&ask("$M?")?);
        }
        greeting.warning = protocol_warning(greeting.protocol);
    }
    if kind == AdjusterKind::Aapa {
        greeting.warning = aapa::warning(frame, settings);
    }
    push(wire, kind, settings, None, &greeting)?;
    Ok(greeting)
}

fn push(
    wire: &Wire,
    kind: AdjusterKind,
    settings: &AdjusterSettings,
    tolerance: Option<f64>,
    greeting: &Greeting,
) -> DeviceResult<()> {
    match kind {
        AdjusterKind::AvalonUpa | AdjusterKind::MlastroRpa => {}
        AdjusterKind::Oapa => {
            let mut commands = driver_configuration(settings).to_vec();
            if greeting.protocol >= oapa::ALIGNMENT_PROTOCOL {
                commands.extend(controller_parameters(
                    settings,
                    tolerance,
                    greeting.move_cap_limit,
                ));
            }
            for command in commands {
                wire.command(&command, Sending::Plain)?;
            }
        }
        AdjusterKind::Aapa => {
            for command in aapa::configuration(settings) {
                match wire.command(&command, Sending::Plain) {
                    Ok(reply) if aapa::refused(&reply) => {
                        tracing::warn!(command, reply, "the AAPA keeps its own value");
                    }
                    Ok(_) => {}
                    Err(error) if error.kind == ErrorKind::Timeout => {
                        tracing::warn!(command, "no reply; the AAPA may keep its own value");
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(())
}
