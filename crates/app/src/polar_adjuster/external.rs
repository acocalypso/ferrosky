// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Another program that moves the axes while Ferrosky measures.
//!
//! The program announces itself and repeats that as its sign of life. During an alignment it gets
//! one request at a time and answers it when its axes rest again. A stop withdraws the request;
//! the program then confirms that the axes rest. The idea of the contract (one pending request,
//! silence instead of a total duration as the limit, a confirmed stop) comes from the external
//! correction of the N.I.N.A. Three Point Polar Alignment plugin.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind, ErrorReason};
use ferrosky_core::units::Angle;
use ferrosky_polar::workflow::seams::{
    PaAdjuster, PaAdjusterOutcome, PaAdjusterSample, PaAdjusterStep,
};
use ferrosky_proto::{
    PolarControllerAnswer, PolarControllerDto, PolarControllerOrders, PolarControllerOutcome,
    PolarControllerRequest, PolarCorrectionRequest, Timestamp,
};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::DropGuard;
use uuid::Uuid;

use super::{Operating, PolarAdjusterService, busy};
use crate::events::Event;

/// Longest pause between two signs of life that the contract allows.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// Silence after which the controller counts as gone.
const SILENCE: Duration = Duration::from_secs(15);
/// Time to confirm a stop.
const STOP: Duration = Duration::from_secs(5);
/// Longest time for one request, for a controller that is alive but hangs in its move.
const LONGEST: Duration = Duration::from_mins(10);
const MAX_NAME: usize = 64;
const MAX_DETAIL: usize = 200;

struct Controller {
    name: String,
    ready: bool,
    detail: Option<String>,
    seen: Instant,
    /// Ends the watch over its signs of life together with this entry.
    _watch: DropGuard,
}

/// How a request ended.
#[derive(Clone, Debug, PartialEq)]
enum Closed {
    Answered(PolarControllerAnswer),
    Stopped,
    Left,
    Silent,
}

/// A stop that is not confirmed yet.
struct Stopping {
    name: String,
    /// An answer to the controller has asked for it. A `stopped` from before that is an old one.
    told: bool,
    /// A request was open: the axes may be moving.
    moving: bool,
}

#[derive(Default)]
struct State {
    controller: Option<Controller>,
    open: Option<PolarCorrectionRequest>,
    /// The last request and its end.
    closed: Option<(Uuid, Closed)>,
    stopping: Option<Stopping>,
    /// Stops so far.
    stops: u64,
}

impl State {
    fn close(&mut self, how: Closed) -> bool {
        let open = self.open.take();
        let was_open = open.is_some();
        if let Some(open) = open {
            self.closed = Some((open.id, how));
        }
        was_open
    }

    /// Withdraw the request and ask the controller to stop.
    fn stop(&mut self, how: Closed) {
        self.stops += 1;
        let moving = self.close(how);
        if let Some(stopping) = &mut self.stopping {
            stopping.moving |= moving;
        } else if let Some(controller) = &self.controller {
            self.stopping = Some(Stopping {
                name: controller.name.clone(),
                told: false,
                moving,
            });
        }
    }
}

/// The desk between the alignment and the controller.
pub(super) struct External {
    bus: EventBus<Event>,
    state: watch::Sender<State>,
}

impl External {
    pub(super) fn new(bus: EventBus<Event>) -> Self {
        Self {
            bus,
            state: watch::Sender::new(State::default()),
        }
    }

    /// The controller that is there.
    pub(super) fn controller(&self) -> Option<PolarControllerDto> {
        let state = self.state.borrow();
        state
            .controller
            .as_ref()
            .map(|controller| PolarControllerDto {
                name: controller.name.clone(),
                ready: controller.ready,
                detail: controller.detail.clone(),
            })
    }

    /// Name of the controller when it can take a request.
    pub(super) fn ready(&self) -> DeviceResult<String> {
        match self.controller() {
            Some(controller) if controller.ready => Ok(controller.name),
            Some(controller) => Err(DeviceError::new(
                ErrorKind::NotConnected,
                format!("{} is not ready to move the axes", controller.name),
            )
            .with_reason("polar-controller-not-ready")
            .with_arg("name", controller.name)),
            None => Err(DeviceError::new(
                ErrorKind::NotConnected,
                "no program that moves the axes has announced itself",
            )
            .with_reason("polar-controller-missing")),
        }
    }

    /// Stops so far: a session does not use the motors when one came after its start.
    pub(super) fn stops(&self) -> u64 {
        self.state.borrow().stops
    }

    /// What the controller has to do now.
    pub(super) fn orders(&self, selected: bool) -> PolarControllerOrders {
        let state = self.state.borrow();
        PolarControllerOrders {
            request: state.open.clone(),
            stop: state.stopping.is_some(),
            selected,
            heartbeat_s: HEARTBEAT.as_secs_f64(),
            silence_s: SILENCE.as_secs_f64(),
            stop_s: STOP.as_secs_f64(),
        }
    }

    /// Take the announcement or the sign of life of a controller.
    pub(super) fn announce(self: &Arc<Self>, request: PolarControllerRequest) -> DeviceResult<()> {
        let name = request.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(DeviceError::invalid(format!(
                "a controller needs a name of 1 to {MAX_NAME} characters"
            ))
            .with_reason("polar-controller-name"));
        }
        let detail = shortened(request.detail);
        let mut taken = None;
        let mut changed = false;
        self.state.send_modify(|state| {
            let present = state.controller.as_ref();
            if let Some(other) = present.filter(|present| present.name != name) {
                taken = Some(other.name.clone());
                return;
            }
            changed = present
                .is_none_or(|present| present.ready != request.ready || present.detail != detail);
            match &mut state.controller {
                Some(controller) => {
                    controller.ready = request.ready;
                    controller.detail = detail;
                    controller.seen = Instant::now();
                }
                None => {
                    state.controller = Some(Controller {
                        name: name.clone(),
                        ready: request.ready,
                        detail,
                        seen: Instant::now(),
                        _watch: self.watch(),
                    });
                }
            }
            // Another program knows nothing of the axes of the one before.
            state
                .stopping
                .take_if(|stopping| stopping.name != name || (stopping.told && request.stopped));
            if let Some(stopping) = &mut state.stopping {
                stopping.told = true;
            }
        });
        if let Some(other) = taken {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("{other} already moves the axes"),
            )
            .with_reason("polar-controller-taken")
            .with_arg("name", other));
        }
        if changed {
            self.bus.emit(Event::PolarAdjuster);
        }
        Ok(())
    }

    /// Notice when the controller falls silent.
    fn watch(self: &Arc<Self>) -> DropGuard {
        let ended = CancellationToken::new();
        let guard = ended.clone().drop_guard();
        let desk = self.clone();
        tokio::spawn(async move {
            loop {
                let Some(seen) = desk.seen() else { return };
                tokio::select! {
                    () = ended.cancelled() => return,
                    () = tokio::time::sleep_until(seen + SILENCE) => {}
                }
                let silent = desk.state.send_if_modified(|state| {
                    let silent = !ended.is_cancelled()
                        && state
                            .controller
                            .as_ref()
                            .is_some_and(|controller| controller.seen.elapsed() >= SILENCE);
                    if silent {
                        // When it comes back it has to stop what it was doing.
                        if state.open.is_some() {
                            state.stop(Closed::Silent);
                        }
                        state.controller = None;
                    }
                    silent
                });
                if silent {
                    desk.changed();
                    return;
                }
            }
        });
        guard
    }

    fn seen(&self) -> Option<Instant> {
        let state = self.state.borrow();
        state.controller.as_ref().map(|controller| controller.seen)
    }

    fn changed(&self) {
        self.bus.emit(Event::PolarAdjuster);
        self.bus.emit(Event::PolarController);
    }

    /// The controller says goodbye.
    pub(super) fn leave(&self) {
        let left = self.state.send_if_modified(|state| {
            state.close(Closed::Left);
            state.stopping = None;
            state.controller.take().is_some()
        });
        if left {
            self.changed();
        }
    }

    /// Take the answer to the open request. The same answer again is fine: the first one may have
    /// arrived although the controller did not hear so.
    pub(super) fn answer(&self, mut answer: PolarControllerAnswer) -> DeviceResult<()> {
        answer.detail = shortened(answer.detail);
        let mut accepted = false;
        self.state.send_modify(|state| {
            if let Some(controller) = &mut state.controller {
                controller.seen = Instant::now();
            }
            let open = state.open.as_ref().map(|open| open.id);
            if open == Some(answer.request_id) {
                state.close(Closed::Answered(answer.clone()));
            }
            accepted =
                matches!(&state.closed, Some((_, Closed::Answered(last))) if *last == answer);
        });
        if !accepted {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "this request is closed: it was answered, withdrawn or never made",
            )
            .with_reason("polar-controller-request-closed"));
        }
        Ok(())
    }

    /// Withdraw an open request and tell the controller to stop, without waiting.
    pub(super) fn request_stop(&self) {
        let told = self.state.send_if_modified(|state| {
            state.stop(Closed::Stopped);
            state.stopping.is_some()
        });
        if told {
            self.bus.emit(Event::PolarController);
        }
    }

    /// Wait until the axes rest after a stop. Without a request at the time of the stop they
    /// rested already.
    pub(super) async fn at_rest(&self) -> DeviceResult<()> {
        let mut state = self.state.subscribe();
        let rests = state.wait_for(|state| {
            !state
                .stopping
                .as_ref()
                .is_some_and(|stopping| stopping.moving)
        });
        if tokio::time::timeout(STOP, rests).await.is_ok() {
            return Ok(());
        }
        Err(DeviceError::new(
            ErrorKind::Timeout,
            "the program that moves the axes did not confirm the stop: an axis may still be moving",
        )
        .with_reason("polar-controller-stop-unconfirmed"))
    }

    /// Hand a request to the controller and wait for its answer. `cancellation` stops the axes;
    /// the call returns when they rest.
    async fn correct(
        &self,
        request: PolarCorrectionRequest,
        cancellation: &CancellationToken,
    ) -> DeviceResult<PolarControllerAnswer> {
        let id = request.id;
        let name = self.ready()?;
        let mut state = self.state.subscribe();
        self.state.send_modify(|state| state.open = Some(request));
        self.bus.emit(Event::PolarController);
        let _withdraw = Withdraw { desk: self, id };
        let closed = async {
            let ended = state
                .wait_for(|state| {
                    state
                        .closed
                        .as_ref()
                        .is_some_and(|(closed, _)| *closed == id)
                })
                .await;
            ended.ok().and_then(|state| state.closed.clone())
        };
        let closed = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                self.request_stop();
                Some((id, Closed::Stopped))
            }
            closed = closed => closed,
            () = tokio::time::sleep(LONGEST) => {
                self.request_stop();
                self.at_rest().await?;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    format!("{name} did not finish its move in time"),
                )
                .with_reason("polar-controller-timeout")
                .with_arg("name", name));
            }
        };
        match closed {
            Some((_, Closed::Answered(answer))) => Ok(answer),
            Some((_, Closed::Silent)) => Err(DeviceError::new(
                ErrorKind::Timeout,
                format!("{name} does not answer any more: an axis may still be moving"),
            )
            .with_reason("polar-controller-silent")
            .with_arg("name", name)),
            Some((_, Closed::Left)) => Err(DeviceError::new(
                ErrorKind::Disconnected,
                format!("{name} has left the alignment"),
            )
            .with_reason("polar-controller-left")
            .with_arg("name", name)),
            Some((_, Closed::Stopped)) | None => {
                self.at_rest().await?;
                Err(DeviceError::cancelled())
            }
        }
    }
}

/// Withdraws the request when nobody waits for its answer any more.
struct Withdraw<'a> {
    desk: &'a External,
    id: Uuid,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        let open = {
            let state = self.desk.state.borrow();
            state.open.as_ref().is_some_and(|open| open.id == self.id)
        };
        if open {
            self.desk.request_stop();
        }
    }
}

fn shortened(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().chars().take(MAX_DETAIL).collect::<String>())
        .filter(|text| !text.is_empty())
}

/// The controller as the motors of one session.
pub(super) struct ExternalMotors {
    pub(super) service: Arc<PolarAdjusterService>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) job: Uuid,
    pub(super) session: Uuid,
    /// Where the mount stands.
    pub(super) latitude: Angle,
    /// Stops before the request that started the session, until the first run begins.
    pub(super) stops: Mutex<Option<u64>>,
    /// Reserves the adjuster while a run lasts.
    pub(super) active: Mutex<Option<Operating>>,
}

impl ExternalMotors {
    fn request(&self, sample: PaAdjusterSample) -> PolarCorrectionRequest {
        PolarCorrectionRequest {
            id: Uuid::now_v7(),
            session_id: self.session,
            azimuth_error_arcmin: sample.azimuth.arcmin(),
            altitude_error_arcmin: sample.altitude.arcmin(),
            tolerance_arcmin: sample.tolerance.arcmin(),
            northern: self.latitude.rad() > 0.0,
            sample_index: sample.sample_index,
            deadline: Timestamp(self.clock.now() + LONGEST),
        }
    }

    fn end(&self, error: &DeviceError) {
        self.active.lock().take();
        self.service.note_error(error);
    }
}

fn explained(outcome: PaAdjusterOutcome, id: &'static str) -> PaAdjusterStep {
    PaAdjusterStep {
        reason: Some(ErrorReason {
            id: id.into(),
            ..ErrorReason::default()
        }),
        ..PaAdjusterStep::new(outcome)
    }
}

impl PaAdjuster for ExternalMotors {
    fn begin(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let desk = &self.service.external;
            if self
                .stops
                .lock()
                .take()
                .is_some_and(|before| before != desk.stops())
            {
                return Err(DeviceError::cancelled());
            }
            desk.ready()
                .inspect_err(|error| self.service.note_error(error))?;
            // It has not confirmed the last stop yet.
            if desk.state.borrow().stopping.is_some() {
                return Err(busy());
            }
            *self.active.lock() = Some(self.service.begin_alignment(self.job)?);
            Ok(())
        })
    }

    fn correct<'a>(
        &'a self,
        sample: PaAdjusterSample,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, DeviceResult<PaAdjusterStep>> {
        Box::pin(async move {
            if self.active.lock().is_none() {
                return Err(DeviceError::cancelled());
            }
            let total = sample.azimuth.arcmin().hypot(sample.altitude.arcmin());
            if !sample.stable {
                return Ok(explained(PaAdjusterOutcome::Skipped, "unstable"));
            }
            if sample.near_east_west {
                return Ok(explained(PaAdjusterOutcome::Skipped, "near-east-west"));
            }
            if total <= sample.tolerance.arcmin() {
                return Ok(explained(PaAdjusterOutcome::Held, "within-tolerance"));
            }
            let desk = &self.service.external;
            let answer = desk
                .correct(self.request(sample), cancellation)
                .await
                .inspect_err(|error| self.end(error))?;
            match answer.outcome {
                PolarControllerOutcome::Moved => Ok(PaAdjusterStep {
                    azimuth: answer.azimuth_arcmin,
                    altitude: answer.altitude_arcmin,
                    detail: answer.detail,
                    ..PaAdjusterStep::new(PaAdjusterOutcome::Moved)
                }),
                PolarControllerOutcome::Held => Ok(PaAdjusterStep {
                    detail: answer.detail,
                    ..explained(PaAdjusterOutcome::Held, "no-useful-move")
                }),
                PolarControllerOutcome::Failed => {
                    let detail = answer.detail.unwrap_or_else(|| "no details".to_owned());
                    let error = DeviceError::new(
                        ErrorKind::Driver,
                        format!("the program that moves the axes failed: {detail}"),
                    )
                    .with_reason("polar-controller-failed")
                    .with_arg("detail", detail);
                    self.end(&error);
                    Err(error)
                }
            }
        })
    }

    fn finish(&self) -> BoxFuture<'_, DeviceResult<()>> {
        // Every answer says that the axes rest.
        self.active.lock().take();
        Box::pin(async { Ok(()) })
    }

    fn cancel(&self) -> BoxFuture<'_, DeviceResult<()>> {
        self.active.lock().take();
        Box::pin(self.service.external.at_rest())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> Arc<External> {
        Arc::new(External::new(EventBus::new(
            16,
            Arc::new(ferrosky_core::clock::SystemClock),
        )))
    }

    fn sign(name: &str) -> PolarControllerRequest {
        PolarControllerRequest {
            name: name.into(),
            ready: true,
            ..PolarControllerRequest::default()
        }
    }

    fn request() -> PolarCorrectionRequest {
        PolarCorrectionRequest {
            id: Uuid::now_v7(),
            session_id: Uuid::nil(),
            azimuth_error_arcmin: 5.0,
            altitude_error_arcmin: -3.0,
            tolerance_arcmin: 1.0,
            northern: true,
            sample_index: 1,
            deadline: Timestamp(jiff::Timestamp::UNIX_EPOCH),
        }
    }

    fn answer(request_id: Uuid) -> PolarControllerAnswer {
        PolarControllerAnswer {
            request_id,
            outcome: PolarControllerOutcome::Moved,
            azimuth_arcmin: Some(-5.0),
            altitude_arcmin: None,
            detail: None,
        }
    }

    fn reason<T: std::fmt::Debug>(result: DeviceResult<T>) -> String {
        result.unwrap_err().reason.unwrap().id.into_owned()
    }

    /// Start a correction and wait until the request is open.
    async fn opened(
        desk: &Arc<External>,
        token: &CancellationToken,
    ) -> (
        Uuid,
        tokio::task::JoinHandle<DeviceResult<PolarControllerAnswer>>,
    ) {
        let request = request();
        let id = request.id;
        let (desk_, token) = (desk.clone(), token.clone());
        let task = tokio::spawn(async move { desk_.correct(request, &token).await });
        let mut state = desk.state.subscribe();
        state.wait_for(|state| state.open.is_some()).await.unwrap();
        (id, task)
    }

    #[tokio::test(start_paused = true)]
    async fn a_controller_lives_as_long_as_it_shows_itself() {
        let desk = desk();
        assert_eq!(reason(desk.ready()), "polar-controller-missing");
        for wrong in ["", "  ", "a\nb", &"x".repeat(65)] {
            assert_eq!(reason(desk.announce(sign(wrong))), "polar-controller-name");
        }
        desk.announce(PolarControllerRequest {
            ready: false,
            ..sign("one")
        })
        .unwrap();
        assert_eq!(reason(desk.ready()), "polar-controller-not-ready");
        for _ in 0..5 {
            desk.announce(sign("one")).unwrap();
            tokio::time::sleep(Duration::from_secs(14)).await;
            assert_eq!(desk.ready().unwrap(), "one");
        }
        assert_eq!(reason(desk.announce(sign("two"))), "polar-controller-taken");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(desk.controller(), None);
        desk.announce(sign("two")).unwrap();
        desk.leave();
        assert_eq!(desk.controller(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn silence_ends_the_request_and_a_returning_controller_has_to_stop() {
        let desk = desk();
        desk.announce(sign("one")).unwrap();
        let (id, task) = opened(&desk, &CancellationToken::new()).await;
        // Alive for much longer than the silence limit.
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            desk.announce(sign("one")).unwrap();
        }
        assert!(!task.is_finished());
        assert_eq!(reason(task.await.unwrap()), "polar-controller-silent");
        assert_eq!(
            reason(desk.answer(answer(id))),
            "polar-controller-request-closed"
        );
        desk.announce(sign("one")).unwrap();
        assert!(desk.orders(true).stop);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_for_a_fresh_confirmation() {
        let desk = desk();
        let token = CancellationToken::new();
        desk.announce(sign("one")).unwrap();
        let (_, task) = opened(&desk, &token).await;
        token.cancel();
        let mut state = desk.state.subscribe();
        state
            .wait_for(|state| state.stopping.is_some())
            .await
            .unwrap();
        let rests = PolarControllerRequest {
            stopped: true,
            ..sign("one")
        };
        // This one can be from before the stop.
        desk.announce(rests.clone()).unwrap();
        let orders = desk.orders(true);
        assert!(orders.stop && orders.request.is_none());
        assert!(!task.is_finished());
        desk.announce(rests).unwrap();
        assert!(!desk.orders(true).stop);
        assert_eq!(task.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);

        let (_, task) = opened(&desk, &CancellationToken::new()).await;
        desk.request_stop();
        let both = tokio::join!(desk.at_rest(), task);
        assert_eq!(reason(both.0), "polar-controller-stop-unconfirmed");
        assert_eq!(reason(both.1.unwrap()), "polar-controller-stop-unconfirmed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_ends_at_its_deadline_and_with_a_goodbye() {
        let desk = desk();
        desk.announce(sign("one")).unwrap();
        let (_, task) = opened(&desk, &CancellationToken::new()).await;
        desk.leave();
        assert_eq!(reason(task.await.unwrap()), "polar-controller-left");

        desk.announce(sign("one")).unwrap();
        let (_, task) = opened(&desk, &CancellationToken::new()).await;
        let alive = async {
            loop {
                tokio::time::sleep(HEARTBEAT).await;
                let stopped = desk.orders(true).stop;
                desk.announce(PolarControllerRequest {
                    stopped,
                    ..sign("one")
                })
                .unwrap();
                if stopped {
                    desk.announce(PolarControllerRequest {
                        stopped,
                        ..sign("one")
                    })
                    .unwrap();
                }
            }
        };
        let started = Instant::now();
        tokio::select! {
            () = alive => {}
            result = task => assert_eq!(reason(result.unwrap()), "polar-controller-timeout"),
        }
        assert!(started.elapsed() >= LONGEST);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_counts_once_and_may_be_repeated() {
        let desk = desk();
        desk.announce(sign("one")).unwrap();
        let (id, task) = opened(&desk, &CancellationToken::new()).await;
        assert_eq!(
            reason(desk.answer(answer(Uuid::now_v7()))),
            "polar-controller-request-closed"
        );
        desk.answer(answer(id)).unwrap();
        desk.answer(answer(id)).unwrap();
        let other = PolarControllerAnswer {
            outcome: PolarControllerOutcome::Held,
            ..answer(id)
        };
        assert_eq!(
            reason(desk.answer(other)),
            "polar-controller-request-closed"
        );
        assert_eq!(task.await.unwrap().unwrap(), answer(id));
    }
}
