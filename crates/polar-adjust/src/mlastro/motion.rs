// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/HardwareAligner.cs (AlignAsync, readiness, stop)
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-implement/Services/MlastroWebSocketService.cs (end of an align command)

//! The adjuster a client drives.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::sync::{oneshot, watch};

use super::link::{Link, Stopped, Timing, View};
use super::protocol::{Dialect, Telemetry};
use crate::adjuster::{
    AdjusterIdentity, AdjusterKind, AdjusterStatus, Axis, Capabilities, Direction, MotionPermit,
    MoveOutcome, PolarAdjuster, StopSupport,
};
use crate::engagement::EngagementState;
use crate::oapa::{LEGACY_MOVE_CAP_LIMIT, SelfAligning};
use crate::port::{Address, ControlLines, Opener};
use crate::settings::{AdjusterSettings, speed_range};

const KIND: AdjusterKind = AdjusterKind::MlastroRpa;
/// Largest hand move, in arcminutes.
const MAX_RELATIVE_MOVE: f64 = 120.0;
/// Largest move of an automated correction, in arcminutes.
const MAX_CORRECTION: f64 = 600.0;
/// A move this short may end without a change in the reported position, in arcseconds.
const SHORT_MOVE: i32 = 5;
/// Moves from this many arcseconds on show which way the positions count.
const LEARN_FROM: f64 = 3.0;
/// The first move home while that is unknown, in arcminutes.
const HOME_PROBE: f64 = 1.0;
/// Home is reached within this many arcseconds.
const HOME_REACHED: f64 = 3.0;
/// Moves per axis on the way home: the probe, the way and two for what is left.
const HOME_MOVES: u32 = 4;

/// An `MLAstro` RPA on a serial port or on its WebSocket.
///
/// It takes angles, so nothing has to be calibrated; backlash is compensated by its firmware.
pub struct MlastroAdjuster {
    dialect: Dialect,
    address: String,
    opener: Opener,
    timing: Timing,
    settings: Mutex<AdjusterSettings>,
    link: Mutex<Option<Arc<Link>>>,
    /// Held while connecting, disconnecting and changing settings.
    changing: tokio::sync::Mutex<()>,
    /// Held during a move.
    motion: tokio::sync::Mutex<()>,
    stops: Arc<watch::Sender<u64>>,
    engagement: EngagementState,
    /// Arcminutes as the controller counts them.
    home: Mutex<Option<[f64; 2]>>,
    /// Sign of the reported position after a positive move, per axis, once a move has shown it.
    counting: Mutex<[Option<f64>; 2]>,
}

impl MlastroAdjuster {
    /// An adjuster at `address`, a serial port or a WebSocket. Opens nothing.
    pub fn new(
        address: &Address,
        settings: AdjusterSettings,
        engagement: EngagementState,
    ) -> DeviceResult<Self> {
        let dialect = match address {
            Address::Serial(_) => Dialect::Serial,
            Address::WebSocket { .. } => Dialect::WebSocket,
            Address::Tcp { .. } => {
                return Err(DeviceError::not_supported(
                    "a plain TCP connection to the MLAstro RPA",
                ));
            }
        };
        Self::with_opener(
            dialect,
            address.to_string(),
            address.opener(ControlLines::Lowered),
            Timing::of(dialect),
            &settings,
            engagement,
        )
    }

    pub(super) fn with_opener(
        dialect: Dialect,
        address: String,
        opener: Opener,
        timing: Timing,
        settings: &AdjusterSettings,
        engagement: EngagementState,
    ) -> DeviceResult<Self> {
        Ok(Self {
            dialect,
            address,
            opener,
            timing,
            settings: Mutex::new(settings.normalized(KIND)?),
            link: Mutex::new(None),
            changing: tokio::sync::Mutex::new(()),
            motion: tokio::sync::Mutex::new(()),
            stops: Arc::new(watch::Sender::new(0)),
            engagement,
            home: Mutex::new(None),
            counting: Mutex::new([None; 2]),
        })
    }

    fn link(&self) -> DeviceResult<Arc<Link>> {
        self.link
            .lock()
            .clone()
            .ok_or_else(DeviceError::not_connected)
    }

    fn identify(&self, link: &Link) -> AdjusterIdentity {
        let view = link.view();
        AdjusterIdentity {
            kind: KIND,
            name: "MLAstro RPA",
            address: self.address.clone(),
            firmware: view.firmware,
            protocol: 0,
            move_cap_limit: LEGACY_MOVE_CAP_LIMIT,
            warning: (!view.faults.is_empty())
                .then(|| format!("The controller reports: {}.", view.faults.join(", "))),
        }
    }

    /// `amounts` in the directions of the controller.
    fn oriented(&self, amounts: [f64; 2]) -> [f64; 2] {
        let settings = self.settings();
        [Axis::Azimuth, Axis::Altitude].map(|axis| {
            let amount = amounts[axis.index()];
            if settings.axis(axis).reversed {
                -amount
            } else {
                amount
            }
        })
    }

    /// Move both axes by arcminutes in the directions of the controller, with one command.
    async fn align(&self, permit: u64, amounts: [f64; 2]) -> DeviceResult<MoveOutcome> {
        let link = self.link()?;
        let _motion = self.motion.lock().await;
        if permit != *self.stops.borrow() {
            return Err(DeviceError::cancelled());
        }
        #[allow(clippy::cast_possible_truncation, reason = "limited by the callers")]
        let arcsec = amounts.map(|amount| (amount * 60.0).round() as i32);
        if arcsec == [0, 0] {
            return Ok(MoveOutcome::Reached);
        }
        self.wait_ready(&link, permit).await?;
        let before = link.view();
        let guard = HaltOnDrop {
            motion: Some((&self.stops, &link)),
        };
        let result = self.carry_out(&link, permit, arcsec).await;
        guard.disarm();
        match result {
            Ok(MoveOutcome::Reached) => {
                self.catch_up(&link).await;
                self.learn_counting(&before, &link.view(), arcsec);
                Ok(MoveOutcome::Reached)
            }
            Ok(MoveOutcome::EndedEarly) => {
                self.halted(&link, link.send_stop()).await?;
                Ok(MoveOutcome::EndedEarly)
            }
            Err(error) if error.kind == ErrorKind::Cancelled => {
                // Whoever stopped has sent the stop already, and tells when it did not get there.
                if link.is_open() {
                    let reports = link.view().reports;
                    self.wait_rest(&link, reports).await?;
                }
                Err(error)
            }
            Err(error) => match self.halted(&link, link.send_stop()).await {
                Ok(()) => Err(error),
                Err(halt) => Err(DeviceError::new(error.kind, format!("{error}; {halt}"))
                    .with_reason("polar-adjuster-stop-failed")),
            },
        }
    }

    /// See whether the reported positions grow or shrink with a positive move: the sources do not
    /// tell, and a way home in the wrong direction would double the offset.
    fn learn_counting(&self, before: &View, after: &View, arcsec: [i32; 2]) {
        let (Some(from), Some(to)) = (&before.telemetry, &after.telemetry) else {
            return;
        };
        let mut counting = self.counting.lock();
        for (axis, known) in counting.iter_mut().enumerate() {
            let commanded = f64::from(arcsec[axis]);
            let moved = (to.position[axis] - from.position[axis]) * 60.0;
            if commanded.abs() >= LEARN_FROM && moved.abs() >= commanded.abs() / 2.0 {
                *known = Some((moved * commanded).signum());
            }
        }
    }

    /// Take one axis back to `home`. While it is unknown which way the positions count, the first
    /// move is a short one that shows it.
    async fn axis_home(&self, permit: u64, axis: Axis, home: f64) -> DeviceResult<MoveOutcome> {
        let index = axis.index();
        for _ in 0..HOME_MOVES {
            let link = self.link()?;
            // Only a position that has settled tells the way.
            self.wait_ready(&link, permit).await?;
            let position = link
                .view()
                .telemetry
                .map_or(home, |now| now.position[index]);
            let gap = home - position;
            if gap.abs() * 60.0 < HOME_REACHED {
                return Ok(MoveOutcome::Reached);
            }
            check(gap, MAX_CORRECTION)?;
            let mut amounts = [0.0; 2];
            let counting = self.counting.lock()[index];
            amounts[index] = match counting {
                Some(sign) => gap * sign,
                None => gap.clamp(-HOME_PROBE, HOME_PROBE),
            };
            let outcome = self.align(permit, amounts).await?;
            if outcome != MoveOutcome::Reached {
                return Ok(outcome);
            }
            if counting.is_none() && self.counting.lock()[index].is_none() {
                // The position did not follow: nothing tells the way.
                return Ok(MoveOutcome::EndedEarly);
            }
        }
        Ok(MoveOutcome::EndedEarly)
    }

    /// Over USB the completion comes before the report that shows the new position. Wait for that
    /// one, so that whoever asks next does not get the state of the move.
    async fn catch_up(&self, link: &Link) {
        let deadline = Instant::now() + self.timing.fresh;
        let reports = link.view().reports;
        loop {
            let view = link.view();
            let current = view.reports > reports && view.resting.is_some();
            if current || view.ended.is_some() || Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(self.timing.tick).await;
        }
    }

    /// Wait until fresh reports have shown the controller ready for long enough.
    async fn wait_ready(&self, link: &Link, permit: u64) -> DeviceResult<()> {
        let timing = &self.timing;
        let deadline = Instant::now() + timing.ready;
        let mut stopped = self.stops.subscribe();
        loop {
            let view = link.view();
            if let Some(why) = view.ended {
                return Err(lost(&why));
            }
            let ready = view.is_fresh(timing.fresh)
                && view.resting.is_some_and(|at| at.elapsed() >= timing.settle)
                && view.telemetry.as_ref().is_some_and(Telemetry::is_ready);
            if ready {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let state = view.telemetry.map_or_else(String::new, |now| now.state);
                return Err(DeviceError::new(
                    ErrorKind::Busy,
                    format!("the MLAstro RPA is not ready to move ({state})"),
                ));
            }
            tokio::select! {
                () = tokio::time::sleep(timing.tick) => {}
                _ = stopped.wait_for(|stops| *stops != permit) => {
                    return Err(DeviceError::cancelled());
                }
            }
        }
    }

    /// Send the align command, once, and wait for its end.
    async fn carry_out(
        &self,
        link: &Link,
        permit: u64,
        arcsec: [i32; 2],
    ) -> DeviceResult<MoveOutcome> {
        for axis in [Axis::Azimuth, Axis::Altitude] {
            let travel = arcsec[axis.index()];
            if travel != 0 {
                let direction = Direction::of(f64::from(travel));
                self.engagement.set(KIND, axis, direction);
            }
        }
        let command = self.dialect.align(arcsec);
        tracing::info!(command = command.trim_end(), "MLAstro RPA");
        let stops = Arc::clone(&self.stops);
        // A stop is counted before it is written, so none can come before a command allowed here.
        let allowed = move || *stops.borrow() == permit;
        let Some(before) = link.send(command, allowed).await? else {
            return Err(DeviceError::cancelled());
        };
        let began = Instant::now();
        let mut stopped = self.stops.subscribe();
        let mut reports = link.watch();
        loop {
            let view = reports.borrow_and_update().clone();
            if *self.stops.borrow() != permit {
                return Err(DeviceError::cancelled());
            }
            if let Some(outcome) = self.outcome(&before, &view, began, arcsec)? {
                return Ok(outcome);
            }
            tokio::select! {
                () = tokio::time::sleep(self.timing.tick) => {}
                _ = reports.changed() => {}
                _ = stopped.wait_for(|stops| *stops != permit) => {
                    return Err(DeviceError::cancelled());
                }
            }
        }
    }

    /// What the reports since the align command say about it.
    fn outcome(
        &self,
        before: &View,
        view: &View,
        began: Instant,
        arcsec: [i32; 2],
    ) -> DeviceResult<Option<MoveOutcome>> {
        let timing = &self.timing;
        if view.completions > before.completions {
            return Ok(Some(MoveOutcome::Reached));
        }
        if view.refusals > before.refusals {
            let error = DeviceError::new(
                ErrorKind::Driver,
                format!("the MLAstro RPA did not take the move: {}", view.refusal),
            );
            return Err(error.with_reason("polar-adjuster-refused"));
        }
        // A fault from before stays: this move may be the one that leaves a hard limit.
        if !view.faults.is_empty() && view.faults != before.faults {
            return Err(fault(&view.faults));
        }
        if let Some(why) = &view.ended {
            return Err(lost(why));
        }
        if began.elapsed() > timing.align {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "the MLAstro RPA did not finish the move; check the mechanics",
            )
            .with_reason("polar-adjuster-stuck"));
        }
        let (Some(now), true) = (&view.telemetry, view.reports > before.reports) else {
            return Ok(None);
        };
        if now.state == "ERROR" {
            return Err(fault(&["an error".to_owned()]));
        }
        if matches!(now.state.as_str(), "STOPPED" | "FORCED_STOP") {
            return Ok(Some(MoveOutcome::EndedEarly));
        }
        if !now.is_ready() {
            return Ok(None);
        }
        let was_busy = view.busy > before.busy;
        let moved = moved_enough(before, view, arcsec);
        match self.dialect {
            // Over USB an align command ends with its token. Rest without one is not an arrival.
            Dialect::Serial => {
                let waited = if was_busy {
                    view.resting
                        .is_some_and(|at| at.elapsed() >= 4 * timing.settle)
                } else {
                    began.elapsed() >= timing.short_move
                };
                Ok(waited.then_some(MoveOutcome::EndedEarly))
            }
            Dialect::WebSocket if was_busy => {
                // Positions count from home and mean nothing without one.
                let arrived = moved || !now.homed;
                Ok(Some(if arrived {
                    MoveOutcome::Reached
                } else {
                    MoveOutcome::EndedEarly
                }))
            }
            Dialect::WebSocket => Ok((began.elapsed() >= timing.short_move).then_some(if moved {
                MoveOutcome::Reached
            } else {
                MoveOutcome::EndedEarly
            })),
        }
    }

    /// Wait until a stop has reached the controller and the axes rest.
    async fn halted(
        &self,
        link: &Link,
        sent: oneshot::Receiver<DeviceResult<Stopped>>,
    ) -> DeviceResult<()> {
        let sent = sent.await.unwrap_or_else(|_| {
            Err(DeviceError::new(
                ErrorKind::Internal,
                "the stop was not sent: an axis may still be moving",
            ))
        })?;
        match sent {
            Stopped::Rested => Ok(()),
            Stopped::Sent(reports) => self.wait_rest(link, reports).await,
        }
    }

    async fn wait_rest(&self, link: &Link, reports: u64) -> DeviceResult<()> {
        let sent = Instant::now();
        loop {
            let view = link.view();
            if view.rests_since(sent, reports, self.timing.settle) {
                return Ok(());
            }
            if let Some(why) = view.ended {
                return Err(unconfirmed(&why));
            }
            if sent.elapsed() > self.timing.halt {
                return Err(unconfirmed("it did not come to rest"));
            }
            tokio::time::sleep(self.timing.tick).await;
        }
    }

    fn is_driving(&self) -> bool {
        self.motion.try_lock().is_err()
    }
}

/// At least half of the way on the axis with the longer one, or too short a way to tell.
fn moved_enough(before: &View, now: &View, arcsec: [i32; 2]) -> bool {
    let axis = usize::from(arcsec[1].abs() > arcsec[0].abs());
    if arcsec[axis].abs() < SHORT_MOVE {
        return true;
    }
    let position = |view: &View| view.telemetry.as_ref().map(|report| report.position[axis]);
    position(before)
        .zip(position(now))
        .is_some_and(|(then, now)| (now - then).abs() * 60.0 >= f64::from(arcsec[axis].abs()) / 2.0)
}

fn lost(why: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        format!("lost the connection to the MLAstro RPA: {why}"),
    )
    .with_reason("device-not-connected")
}

fn fault(faults: &[String]) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("the MLAstro RPA reports {}", faults.join(", ")),
    )
    .with_reason("polar-adjuster-fault")
}

fn unconfirmed(why: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Timeout,
        format!(
            "the MLAstro RPA was told to stop, but {why}: an axis may still be moving, cut its \
             power if it does not stop"
        ),
    )
    .with_reason("polar-adjuster-stop-failed")
}

fn check(amount: f64, limit: f64) -> DeviceResult<()> {
    if amount.is_finite() && amount.abs() <= limit {
        Ok(())
    } else {
        Err(DeviceError::invalid(format!(
            "a move must be between -{limit} and {limit}"
        )))
    }
}

impl PolarAdjuster for MlastroAdjuster {
    fn kind(&self) -> AdjusterKind {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            stop: StopSupport::Native,
            home: true,
            altitude_backlash: false,
            self_aligning: false,
            tcp: true,
            speed: speed_range(KIND),
            max_relative_move: MAX_RELATIVE_MOVE,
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
            let settings = settings.normalized(KIND)?;
            let previous = self.settings();
            let link = self.link.lock().clone();
            if let Some(link) = link.filter(|link| link.is_open()) {
                let Ok(_motion) = self.motion.try_lock() else {
                    return Err(DeviceError::busy(
                        "the settings cannot change while an axis moves",
                    ));
                };
                let level = settings.azimuth.speed;
                if level != previous.azimuth.speed {
                    // The device stores it, so it is sent only when it changes.
                    link.send(self.dialect.speed_level(level), || true).await?;
                }
            }
            *self.settings.lock() = settings;
            Ok(settings)
        })
    }

    fn connect(&self) -> BoxFuture<'_, DeviceResult<AdjusterIdentity>> {
        Box::pin(async move {
            let _changing = self.changing.lock().await;
            let present = self.link.lock().clone();
            if let Some(link) = present {
                if link.is_open() {
                    return Ok(self.identify(&link));
                }
                link.close().await;
                *self.link.lock() = None;
            }
            // Requests from before this connection may not move it.
            self.stops.send_modify(|stops| *stops += 1);
            *self.home.lock() = None;
            *self.counting.lock() = [None; 2];
            let (dialect, timing) = (self.dialect, self.timing.clone());
            let opener = Arc::clone(&self.opener);
            let link = tokio::task::spawn_blocking(move || Link::open(dialect, timing, opener))
                .await
                .unwrap_or_else(|error| {
                    Err(DeviceError::new(ErrorKind::Internal, error.to_string()))
                })
                .map_err(|error| {
                    DeviceError::new(error.kind, format!("{}: {error}", self.address))
                })?;
            if let Some(level) = link.view().level {
                let mut settings = self.settings.lock();
                let speeds = speed_range(KIND);
                settings.azimuth.speed = level.clamp(*speeds.start(), *speeds.end());
                settings.altitude.speed = settings.azimuth.speed;
            }
            let identity = self.identify(&link);
            tracing::info!(?identity, "polar adjuster connected");
            *self.link.lock() = Some(Arc::new(link));
            Ok(identity)
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            // Before waiting for anything else.
            let stopped = if self.is_driving() {
                self.stop().await
            } else {
                Ok(())
            };
            let _changing = self.changing.lock().await;
            let link = self.link.lock().take();
            if let Some(link) = link {
                self.stops.send_modify(|stops| *stops += 1);
                link.close().await;
            }
            stopped
        })
    }

    fn is_connected(&self) -> bool {
        self.link.lock().as_ref().is_some_and(|link| link.is_open())
    }

    fn identity(&self) -> Option<AdjusterIdentity> {
        let link = self.link.lock().clone()?;
        link.is_open().then(|| self.identify(&link))
    }

    fn status(&self) -> BoxFuture<'_, DeviceResult<AdjusterStatus>> {
        Box::pin(async move {
            let link = self.link()?;
            let deadline = Instant::now() + 2 * self.timing.fresh;
            let report = loop {
                let view = link.view();
                if let Some(why) = view.ended {
                    return Err(lost(&why));
                }
                if view.is_fresh(self.timing.fresh)
                    && let Some(report) = view.telemetry
                {
                    break report;
                }
                if Instant::now() >= deadline {
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        "the MLAstro RPA does not report its status",
                    ));
                }
                tokio::time::sleep(self.timing.tick).await;
            };
            let [azimuth, altitude] = report.position;
            Ok(AdjusterStatus {
                moving: !report.is_rest(),
                controller_run: false,
                azimuth,
                altitude,
                engaged: [Axis::Azimuth, Axis::Altitude]
                    .map(|axis| self.engagement.get(KIND, axis)),
                home: *self.home.lock(),
                state: report.state,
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
            check(amount, MAX_RELATIVE_MOVE)?;
            let amounts = match axis {
                Axis::Azimuth => [amount, 0.0],
                Axis::Altitude => [0.0, amount],
            };
            self.align(permit.0, self.oriented(amounts)).await
        })
    }

    fn move_axes(
        &self,
        permit: MotionPermit,
        azimuth: f64,
        altitude: f64,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            check(azimuth, MAX_CORRECTION)?;
            check(altitude, MAX_CORRECTION)?;
            // Nobody watches an automated correction.
            let faults = self.link()?.view().faults;
            if !faults.is_empty() {
                return Err(fault(&faults));
            }
            self.align(permit.0, self.oriented([azimuth, altitude]))
                .await
        })
    }

    fn stop(&self) -> BoxFuture<'_, DeviceResult<()>> {
        // Outside the future: it has to go out even if nobody polls.
        self.stops.send_modify(|stops| *stops += 1);
        let link = self.link.lock().clone();
        let sent = link.as_ref().map(|link| link.send_stop());
        Box::pin(async move {
            let (Some(link), Some(sent)) = (link, sent) else {
                return Err(DeviceError::not_connected());
            };
            self.halted(&link, sent).await
        })
    }

    fn request_stop(&self) {
        self.stops.send_modify(|stops| *stops += 1);
        if let Some(link) = self.link.lock().as_ref() {
            drop(link.send_stop());
        }
    }

    fn set_home(&self) -> BoxFuture<'_, DeviceResult<[f64; 2]>> {
        Box::pin(async move {
            // Kept here: the soft limits of the controller are measured from its own home.
            let status = self.status().await?;
            if status.moving || self.is_driving() {
                return Err(DeviceError::busy(
                    "home cannot be stored while an axis moves",
                ));
            }
            let home = [status.azimuth, status.altitude];
            *self.home.lock() = Some(home);
            Ok(home)
        })
    }

    fn go_home(&self, permit: MotionPermit) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            let home = (*self.home.lock()).ok_or_else(|| {
                DeviceError::new(ErrorKind::Conflict, "no home position is stored")
            })?;
            for axis in [Axis::Azimuth, Axis::Altitude] {
                let outcome = self.axis_home(permit.0, axis, home[axis.index()]).await?;
                if outcome != MoveOutcome::Reached {
                    return Ok(outcome);
                }
            }
            Ok(MoveOutcome::Reached)
        })
    }

    fn self_aligning(&self) -> Option<&dyn SelfAligning> {
        None
    }
}

/// Stops both axes unless the move came to an orderly end.
struct HaltOnDrop<'a> {
    motion: Option<(&'a watch::Sender<u64>, &'a Link)>,
}

impl HaltOnDrop<'_> {
    fn disarm(mut self) {
        self.motion = None;
    }
}

impl Drop for HaltOnDrop<'_> {
    fn drop(&mut self) {
        if let Some((stops, link)) = self.motion {
            stops.send_modify(|stops| *stops += 1);
            drop(link.send_stop());
        }
    }
}
