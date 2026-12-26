// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-implement/Services/SerialConnectionService.cs (handshake, polling)
// Ported-From: pins-mlastro-rpa@0385fc33b974291f1240fd35b52e6fd1ba476158 src/Pins.MLAstro.Plugin/CommunicationWatchdog.cs (poll rate, silence)

//! One open connection. The controller reports by itself or when polled; a thread keeps the
//! latest report, and a second one writes the stops so that they wait for nothing.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use tokio::sync::{oneshot, watch};

use super::protocol::{Dialect, Event, Telemetry};
use crate::port::{Opener, PortReader, PortWriter};

/// More without a line end is garbage. The longest message is the configuration snapshot.
const MAX_PENDING: usize = 64 * 1024;
/// Until a closed link has given its port back.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Times of the exchange; tests shorten them.
#[derive(Clone, Debug)]
pub(super) struct Timing {
    /// Longest wait for received data at once.
    pub(super) tick: Duration,
    /// Between two status questions. The firmware stops the axes when they stay away.
    pub(super) poll: Duration,
    /// For the answer to one handshake.
    pub(super) handshake: Duration,
    pub(super) handshakes: u32,
    /// Without telemetry for so long, the link is dead.
    pub(super) silence: Duration,
    /// Older telemetry does not authorize a move.
    pub(super) fresh: Duration,
    /// Rest must hold for so long: the firmware reports it while the axes still coast.
    pub(super) settle: Duration,
    /// For the controller to become ready for a move.
    pub(super) ready: Duration,
    /// For the completion of an align command.
    pub(super) align: Duration,
    /// Ready without having been busy counts as an answer after so long.
    pub(super) short_move: Duration,
    /// For the axes to rest after a stop.
    pub(super) halt: Duration,
    /// Pauses before each attempt to deliver a stop over a new connection.
    pub(super) reopen: Vec<Duration>,
}

impl Timing {
    pub(super) fn of(dialect: Dialect) -> Self {
        let (handshake, handshakes) = match dialect {
            // The board may restart when the port opens and needs a moment until it answers.
            Dialect::Serial => (Duration::from_millis(1000), 5),
            Dialect::WebSocket => (Duration::from_secs(5), 1),
        };
        Self {
            tick: Duration::from_millis(20),
            poll: Duration::from_millis(200),
            handshake,
            handshakes,
            silence: Duration::from_secs(15),
            fresh: Duration::from_secs(1),
            settle: Duration::from_millis(500),
            ready: Duration::from_secs(15),
            align: Duration::from_secs(90),
            short_move: match dialect {
                Dialect::Serial => Duration::from_secs(5),
                Dialect::WebSocket => Duration::from_millis(1500),
            },
            halt: Duration::from_secs(10),
            reopen: [0, 1, 2, 3].map(Duration::from_secs).to_vec(),
        }
    }
}

/// What the controller said so far.
#[derive(Clone, Debug, Default)]
pub(super) struct View {
    /// The connection has ended, and why.
    pub(super) ended: Option<String>,
    pub(super) identified: bool,
    pub(super) firmware: Option<String>,
    pub(super) rejected: Option<String>,
    pub(super) telemetry: Option<Telemetry>,
    pub(super) received: Option<Instant>,
    /// Reports received.
    pub(super) reports: u64,
    /// Reports received that show an axis at work.
    pub(super) busy: u64,
    /// Since when every report shows a rest at the same place.
    pub(super) resting: Option<Instant>,
    pub(super) completions: u64,
    pub(super) refusals: u64,
    pub(super) refusal: String,
    pub(super) faults: Vec<String>,
    pub(super) level: Option<u32>,
}

impl View {
    fn apply(&mut self, event: Event) {
        match event {
            Event::Identified(firmware) => {
                self.identified = true;
                self.firmware = firmware;
            }
            Event::Rejected(reason) => self.rejected = Some(reason),
            Event::Telemetry(now) => {
                let unmoved = self.telemetry.as_ref().is_some_and(|then| {
                    let moved = |axis: usize| then.position[axis] - now.position[axis];
                    moved(0).abs() <= 0.0 && moved(1).abs() <= 0.0
                });
                self.reports += 1;
                self.received = Some(Instant::now());
                if !now.is_rest() {
                    self.busy += 1;
                    self.resting = None;
                } else if !unmoved || self.resting.is_none() {
                    self.resting = self.received;
                }
                self.telemetry = Some(now);
            }
            Event::Completed => self.completions += 1,
            Event::Refused(why) => {
                self.refusals += 1;
                self.refusal = why;
            }
            Event::Faults(faults) => self.faults = faults,
            Event::SpeedLevel(level) => self.level = Some(level),
            // Ends the reading thread, which then says so.
            Event::Lost(_) => {}
        }
    }

    /// The axes rest, and have done so for `settle` after `sent`, when `reports` had arrived.
    pub(super) fn rests_since(&self, sent: Instant, reports: u64, settle: Duration) -> bool {
        self.reports > reports
            && self
                .resting
                .is_some_and(|resting| resting.max(sent).elapsed() >= settle)
    }

    pub(super) fn is_fresh(&self, within: Duration) -> bool {
        self.received.is_some_and(|at| at.elapsed() <= within)
    }
}

/// What became of a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stopped {
    /// Written after this many reports.
    Sent(u64),
    /// Delivered over a new connection, on which the axes were seen to rest.
    Rested,
}

pub(super) type StopReply = oneshot::Sender<DeviceResult<Stopped>>;

struct Shared {
    dialect: Dialect,
    timing: Timing,
    opener: Opener,
    writer: Mutex<Option<Box<dyn PortWriter>>>,
    view: watch::Sender<View>,
    closing: AtomicBool,
    /// A stop went out over a new connection after this one had ended.
    rescued: AtomicBool,
}

/// Dropping it delivers the stops asked for, then closes the connection.
pub(super) struct Link {
    shared: Arc<Shared>,
    stopper: mpsc::Sender<StopReply>,
}

impl Link {
    /// Open the connection and prove that an `MLAstro` RPA answers. Blocks; moves nothing.
    pub(super) fn open(dialect: Dialect, timing: Timing, opener: Opener) -> DeviceResult<Self> {
        let shared = Shared::open(dialect, timing, opener)?;
        let (tx, rx) = mpsc::channel::<StopReply>();
        let own = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("mlastro-rpa-stop".into())
            .spawn(move || {
                for reply in rx {
                    let result = own.stop();
                    if let Err(error) = &result {
                        tracing::error!(%error);
                    }
                    let _ = reply.send(result);
                }
                own.close();
            })
            .map_err(|error| {
                shared.close();
                DeviceError::from(error)
            })?;
        Ok(Self {
            shared,
            stopper: tx,
        })
    }

    pub(super) fn is_open(&self) -> bool {
        self.shared.view.borrow().ended.is_none()
    }

    pub(super) fn view(&self) -> View {
        self.shared.view.borrow().clone()
    }

    pub(super) fn watch(&self) -> watch::Receiver<View> {
        self.shared.view.subscribe()
    }

    /// Queue a stop; it goes out even if nobody waits for the reply.
    pub(super) fn send_stop(&self) -> oneshot::Receiver<DeviceResult<Stopped>> {
        let (tx, rx) = oneshot::channel();
        if self.stopper.send(tx).is_err() {
            tracing::error!("MLAstro RPA: the stop thread is gone");
        }
        rx
    }

    /// Write one command if `allowed` still holds when nothing else can come between. Returns the
    /// view from just before it, or `None` when it was not allowed.
    pub(super) async fn send(
        &self,
        command: String,
        allowed: impl FnOnce() -> bool + Send + 'static,
    ) -> DeviceResult<Option<View>> {
        let shared = Arc::clone(&self.shared);
        blocking(move || {
            let mut writer = shared.writer.lock();
            if !allowed() {
                return Ok(None);
            }
            let before = shared.view.borrow().clone();
            let port = writer.as_mut().ok_or_else(|| shared.lost("it is closed"))?;
            port.write(command.as_bytes())
                .map_err(|error| shared.lost(&error.to_string()))?;
            Ok(Some(before))
        })
        .await
    }

    /// Give the control back and close.
    pub(super) async fn close(&self) {
        let shared = Arc::clone(&self.shared);
        let closed = blocking(move || {
            shared.close();
            Ok(())
        });
        if let Err(error) = closed.await {
            tracing::warn!(%error, "closing the MLAstro RPA");
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> DeviceResult<T> + Send + 'static,
) -> DeviceResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(DeviceError::new(ErrorKind::Internal, error.to_string())))
}

impl Shared {
    fn open(dialect: Dialect, timing: Timing, opener: Opener) -> DeviceResult<Arc<Self>> {
        let port = opener()?;
        let shared = Arc::new(Self {
            dialect,
            timing,
            opener,
            writer: Mutex::new(Some(port.writer)),
            view: watch::Sender::new(View::default()),
            closing: AtomicBool::new(false),
            rescued: AtomicBool::new(false),
        });
        let own = Arc::clone(&shared);
        let reader = port.reader;
        std::thread::Builder::new()
            .name("mlastro-rpa".into())
            .spawn(move || own.receive(reader))
            .map_err(DeviceError::from)?;
        match shared.greet() {
            Ok(()) => Ok(shared),
            Err(error) => {
                // Nothing more is sent to a device that is not ours.
                shared.closing.store(true, Ordering::Release);
                shared.wait_ended();
                Err(error)
            }
        }
    }

    fn greet(&self) -> DeviceResult<()> {
        let mut identified = false;
        for _ in 0..self.timing.handshakes {
            self.write(self.dialect.handshake())
                .map_err(|error| self.lost(&error.to_string()))?;
            identified = self.wait(self.timing.handshake, |view| {
                view.identified || view.rejected.is_some()
            });
            if identified || !self.is_open() {
                break;
            }
        }
        let view = self.view.borrow().clone();
        if let Some(reason) = view.rejected {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("the MLAstro RPA refused the connection: {reason}"),
            ));
        }
        if let Some(why) = &view.ended {
            return Err(self.lost(why));
        }
        if !identified {
            return Err(DeviceError::new(
                ErrorKind::NotFound,
                "no MLAstro RPA controller answers there",
            ));
        }
        if self.wait(self.timing.ready, |view| view.telemetry.is_some()) {
            return Ok(());
        }
        Err(DeviceError::new(
            ErrorKind::Timeout,
            "the MLAstro RPA does not report its status",
        ))
    }

    fn is_open(&self) -> bool {
        self.view.borrow().ended.is_none()
    }

    /// Block until `done`; `false` after `timeout` or when the connection ends.
    fn wait(&self, timeout: Duration, done: impl Fn(&View) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            {
                let view = self.view.borrow();
                if done(&view) {
                    return true;
                }
                if view.ended.is_some() || Instant::now() >= deadline {
                    return false;
                }
            }
            std::thread::sleep(self.timing.tick.min(Duration::from_millis(10)));
        }
    }

    fn write(&self, command: &str) -> io::Result<()> {
        let mut writer = self.writer.lock();
        let port = writer.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        port.write(command.as_bytes())
    }

    /// The reading thread.
    fn receive(&self, mut reader: Box<dyn PortReader>) {
        let why = self.listen(&mut *reader);
        drop(reader);
        *self.writer.lock() = None;
        if self.closing.load(Ordering::Acquire) {
            tracing::debug!("MLAstro RPA: closed");
        } else {
            tracing::warn!(why, "MLAstro RPA: connection lost");
        }
        self.view.send_modify(|view| view.ended = Some(why));
    }

    /// Read until the connection ends, and say why it did.
    fn listen(&self, reader: &mut dyn PortReader) -> String {
        let began = Instant::now();
        let mut asked: Option<Instant> = None;
        let mut pending = Vec::new();
        let mut lost = None;
        while !self.closing.load(Ordering::Acquire) {
            if let Some(question) = self.dialect.question()
                && self.view.borrow().identified
                && asked.is_none_or(|at| at.elapsed() >= self.timing.poll)
            {
                asked = Some(Instant::now());
                if let Err(error) = self.write(question) {
                    return error.to_string();
                }
            }
            if let Err(error) = reader.read(&mut pending, self.timing.tick) {
                return error.to_string();
            }
            while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let events = self.dialect.parse(String::from_utf8_lossy(&line).trim());
                if events.is_empty() {
                    continue;
                }
                self.view.send_modify(|view| {
                    for event in events {
                        if let Event::Lost(why) = event {
                            lost = Some(why);
                        } else {
                            view.apply(event);
                        }
                    }
                });
            }
            if let Some(why) = lost {
                return why.to_owned();
            }
            if pending.len() > MAX_PENDING {
                pending.clear();
            }
            let last = self.view.borrow().received.unwrap_or(began);
            if last.elapsed() > self.timing.silence {
                return "it reports nothing any more".to_owned();
            }
        }
        "it was closed".to_owned()
    }

    /// Stop both axes, over a new connection when this one has ended.
    fn stop(&self) -> DeviceResult<Stopped> {
        let sent = {
            let mut writer = self.writer.lock();
            let reports = self.view.borrow().reports;
            writer.as_mut().and_then(|port| {
                port.write(self.dialect.stop().as_bytes())
                    .is_ok()
                    .then_some(reports)
            })
        };
        if let Some(reports) = sent {
            tracing::info!("MLAstro RPA: stop sent");
            return Ok(Stopped::Sent(reports));
        }
        if self.rescued.load(Ordering::Acquire) {
            return Ok(Stopped::Rested);
        }
        // The port has to be free first.
        self.closing.store(true, Ordering::Release);
        self.wait_ended();
        for delay in &self.timing.reopen {
            std::thread::sleep(*delay);
            match self.rescue() {
                Ok(()) => {
                    self.rescued.store(true, Ordering::Release);
                    tracing::info!("MLAstro RPA: stopped over a new connection");
                    return Ok(Stopped::Rested);
                }
                Err(error) => tracing::warn!(%error, "MLAstro RPA: no link for the stop"),
            }
        }
        Err(DeviceError::new(
            ErrorKind::Disconnected,
            "the stop did not reach the MLAstro RPA: an axis may still be moving, cut its power \
             if it does not stop",
        )
        .with_reason("polar-adjuster-stop-failed"))
    }

    fn rescue(&self) -> DeviceResult<()> {
        let link = Self::open(self.dialect, self.timing.clone(), Arc::clone(&self.opener))?;
        let reports = link.view.borrow().reports;
        let written = link.write(self.dialect.stop());
        let sent = Instant::now();
        let rests = written.is_ok()
            && link.wait(self.timing.halt, |view| {
                view.rests_since(sent, reports, self.timing.settle)
            });
        link.close();
        if rests {
            Ok(())
        } else {
            Err(DeviceError::new(
                ErrorKind::Timeout,
                "the axes were not seen to rest",
            ))
        }
    }

    /// Give the control back and close. Blocks until the port is free.
    fn close(&self) {
        if !self.closing.load(Ordering::Acquire)
            && self.is_open()
            && let Err(error) = self.write(self.dialect.release())
        {
            tracing::debug!(%error, "releasing the MLAstro RPA");
        }
        self.closing.store(true, Ordering::Release);
        self.wait_ended();
    }

    fn wait_ended(&self) {
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while self.is_open() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn lost(&self, why: &str) -> DeviceError {
        let why = self.view.borrow().ended.clone().unwrap_or(why.to_owned());
        DeviceError::new(
            ErrorKind::Disconnected,
            format!("lost the connection to the MLAstro RPA: {why}"),
        )
        .with_reason("device-not-connected")
    }
}
