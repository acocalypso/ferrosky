// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/UniversalPolarAlignmentBase.cs (wire transactions and link recovery)

//! One command and its reply at a time, with a way past for the stop.
//!
//! The controller answers every line in order. A stop is written while another command waits for
//! its reply, so its own answer turns up later; after a stop, a missing reply or a dropout the
//! next command first finds its place again.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::frame::Frame;
use crate::port::{Opener, PortReader, PortWriter};
use crate::session::Family;

/// Lines read at most while looking for a status frame.
const MAX_LINES: usize = 32;
/// More without a line end is garbage.
const MAX_LINE: usize = 512;
const PROBES: usize = 3;
const PLACE_ATTEMPTS: usize = 2;

enum Fault {
    Link(io::Error),
    NoReply,
    Stopped,
}

struct ReadSide {
    reader: Option<Box<dyn PortReader>>,
    pending: Vec<u8>,
    /// No reply is outstanding.
    in_step: bool,
    /// Stops written when the place was last found.
    stops_seen: u64,
}

struct WriteSide {
    writer: Option<Box<dyn PortWriter>>,
    stops_written: u64,
    /// A stop could not be written; it goes out first when the link is back.
    stop_owed: bool,
}

/// Pauses of the exchange; tests shorten them.
#[derive(Clone, Debug)]
pub(crate) struct Timing {
    pub(crate) reply: Duration,
    /// Silence after which no reply is outstanding.
    pub(crate) quiet: Duration,
    pub(crate) boot: Duration,
    pub(crate) reopen: Vec<Duration>,
}

impl Timing {
    pub(crate) fn of(family: &Family) -> Self {
        Self {
            reply: family.reply_timeout,
            quiet: Duration::from_millis(150),
            boot: family.boot_delay,
            reopen: family.reopen_delays.to_vec(),
        }
    }
}

/// How a command is treated when a stop or a dropout comes between.
#[derive(Clone, Copy)]
pub(crate) enum Sending {
    /// Moves nothing.
    Plain,
    /// May make the controller move, but may be sent twice. Refused after a stop.
    Steering(u64),
    /// A move: refused after a stop and never sent twice, since it may already have started.
    Motion(u64),
}

pub(crate) struct Wire {
    family: &'static Family,
    timing: Timing,
    open: Opener,
    /// Held for a command and its reply.
    read: Mutex<ReadSide>,
    /// Held only while one command is written. Always the inner lock.
    write: Mutex<WriteSide>,
    /// Stops requested so far, for all connections of the adjuster.
    stops: watch::Sender<u64>,
    /// The controller runs an alignment or calibration that a stop has to end.
    controller_run: AtomicBool,
    reopened: AtomicU64,
    closed: AtomicBool,
}

impl Wire {
    /// Open the link and wait for a status frame. Blocks; sends nothing but the status question.
    pub(crate) fn open(
        family: &'static Family,
        timing: Timing,
        open: Opener,
        stops: watch::Sender<u64>,
    ) -> DeviceResult<(Arc<Self>, Frame)> {
        let port = open()?;
        let wire = Self {
            family,
            timing,
            open,
            read: Mutex::new(ReadSide {
                reader: Some(port.reader),
                pending: Vec::new(),
                in_step: true,
                stops_seen: 0,
            }),
            write: Mutex::new(WriteSide {
                writer: Some(port.writer),
                stops_written: 0,
                stop_owed: false,
            }),
            stops,
            controller_run: AtomicBool::new(false),
            reopened: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        };
        let frame = wire.probe()?;
        Ok((Arc::new(wire), frame))
    }

    fn probe(&self) -> DeviceResult<Frame> {
        let mut side = self.read.lock();
        for attempt in 1..=PROBES {
            let answer = discard(&mut side)
                .and_then(|()| self.write_line(self.family.question))
                .and_then(|_| self.read_frame(&mut side));
            match answer {
                Ok(frame) => {
                    // An answer to an earlier question may still come.
                    side.in_step &= attempt == 1;
                    return Ok(frame);
                }
                Err(Fault::Link(error)) => return Err(self.lost(&error)),
                Err(_) if attempt < PROBES => std::thread::sleep(self.timing.boot),
                Err(_) => {}
            }
        }
        Err(DeviceError::new(
            ErrorKind::NotFound,
            format!("no {} controller answers there", self.family.name),
        ))
    }

    pub(crate) fn is_open(&self) -> bool {
        self.write.lock().writer.is_some()
    }

    /// Close for good. Blocks until a pending exchange ends.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let mut side = self.read.lock();
        side.reader = None;
        self.write.lock().writer = None;
    }

    /// Dropouts bridged so far. The controller may have restarted in between.
    pub(crate) fn reopened(&self) -> u64 {
        self.reopened.load(Ordering::Acquire)
    }

    pub(crate) fn controller_run(&self) -> bool {
        self.controller_run.load(Ordering::Acquire)
    }

    /// Ask for the state and the position.
    pub(crate) fn status(&self) -> DeviceResult<Frame> {
        self.exchange(self.family.question, Sending::Plain, Self::read_frame)
    }

    /// Send a command and return its reply line.
    pub(crate) fn command(&self, command: &str, sending: Sending) -> DeviceResult<String> {
        let reply = self.exchange(command, sending, Self::read_line)?;
        tracing::debug!(command, reply, "{}", self.family.name);
        Ok(reply)
    }

    /// Halt both axes and end the controller's own run. Waits for nothing but a command being
    /// written; over a broken link it is delivered as soon as the link is back.
    pub(crate) fn stop(&self) -> DeviceResult<()> {
        if self.write_stop(&mut self.write.lock()).is_ok() {
            return Ok(());
        }
        if !self.timing.reopen.is_empty() {
            // The question makes the link come back, which sends the stop first.
            if let Err(error) = self.status() {
                tracing::debug!(%error, "{}: no link for the stop", self.family.name);
            }
            if !self.write.lock().stop_owed {
                return Ok(());
            }
        }
        Err(DeviceError::new(
            ErrorKind::Disconnected,
            format!(
                "the stop did not reach the {}: an axis may still be moving, cut its power if it \
                 does not stop",
                self.family.name
            ),
        )
        .with_reason("polar-adjuster-stop-failed"))
    }

    fn write_stop(&self, side: &mut WriteSide) -> io::Result<()> {
        side.stop_owed = true;
        send(side, self.family.stop)?;
        side.stops_written += 1;
        if self.controller_run() {
            send(side, self.family.end_run)?;
            self.controller_run.store(false, Ordering::Release);
        }
        side.stop_owed = false;
        tracing::info!("{}: stop sent", self.family.name);
        Ok(())
    }

    fn exchange<T>(
        &self,
        command: &str,
        sending: Sending,
        reply: impl Fn(&Self, &mut ReadSide) -> Result<T, Fault>,
    ) -> DeviceResult<T> {
        let mut side = self.read.lock();
        let mut answer = self.attempt(&mut side, command, sending, &reply);
        if let Err(Fault::Link(error)) = &answer {
            let error = self.lost(error);
            tracing::warn!(%error, "{}", self.family.name);
            if !self.reopen(&mut side) || matches!(sending, Sending::Motion(_)) {
                return Err(error);
            }
            answer = self.attempt(&mut side, command, sending, &reply);
        }
        answer.map_err(|fault| match fault {
            Fault::Link(error) => {
                self.disconnect(&mut side);
                self.lost(&error)
            }
            Fault::NoReply => DeviceError::new(
                ErrorKind::Timeout,
                format!("no reply from the {} to {command}", self.family.name),
            ),
            Fault::Stopped => DeviceError::cancelled(),
        })
    }

    fn attempt<T>(
        &self,
        side: &mut ReadSide,
        command: &str,
        sending: Sending,
        reply: impl Fn(&Self, &mut ReadSide) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        self.start(side, command, sending)?;
        let answer = reply(self, side);
        side.in_step &= answer.is_ok();
        answer
    }

    /// Write the command once no other reply is outstanding.
    fn start(&self, side: &mut ReadSide, command: &str, sending: Sending) -> Result<(), Fault> {
        loop {
            if !side.in_step || side.stops_seen != self.write.lock().stops_written {
                self.find_place(side)?;
            }
            discard(side)?;
            let mut write = self.write.lock();
            if write.stops_written != side.stops_seen {
                continue;
            }
            if let Sending::Motion(permit) | Sending::Steering(permit) = sending
                && permit != *self.stops.borrow()
            {
                return Err(Fault::Stopped);
            }
            // Under the lock of the stop, which ends the run only when it knows of it.
            if matches!(sending, Sending::Steering(_)) {
                self.controller_run.store(true, Ordering::Release);
            }
            return send(&mut write, format!("{command}\n").as_bytes()).map_err(Fault::Link);
        }
    }

    /// Ask for the status and read everything away until the line is silent.
    fn find_place(&self, side: &mut ReadSide) -> Result<(), Fault> {
        side.in_step = false;
        for _ in 0..PLACE_ATTEMPTS {
            let stops = self.write_line(self.family.question)?;
            match self.read_frame(side) {
                Ok(_) => {}
                Err(Fault::NoReply) => continue,
                Err(fault) => return Err(fault),
            }
            for _ in 0..MAX_LINES {
                match read_line_within(side, self.timing.quiet) {
                    Ok(_) => {}
                    Err(Fault::NoReply) => {
                        side.in_step = true;
                        side.stops_seen = stops;
                        return Ok(());
                    }
                    Err(fault) => return Err(fault),
                }
            }
        }
        Err(Fault::NoReply)
    }

    /// Returns the number of stops written before the line.
    fn write_line(&self, command: &str) -> Result<u64, Fault> {
        let mut write = self.write.lock();
        send(&mut write, format!("{command}\n").as_bytes()).map_err(Fault::Link)?;
        Ok(write.stops_written)
    }

    /// The frame and the `ok` around it, which may come first.
    fn read_frame(&self, side: &mut ReadSide) -> Result<Frame, Fault> {
        let mut acknowledged = !self.family.acknowledges_frame;
        for _ in 0..MAX_LINES {
            let line = self.read_line(side)?;
            if let Some(frame) = (self.family.parse)(&line) {
                if !acknowledged {
                    match self.read_line(side) {
                        Ok(_) => {}
                        Err(Fault::NoReply) => side.in_step = false,
                        Err(fault) => return Err(fault),
                    }
                }
                return Ok(frame);
            }
            acknowledged |= line.eq_ignore_ascii_case("ok");
        }
        Err(Fault::NoReply)
    }

    fn read_line(&self, side: &mut ReadSide) -> Result<String, Fault> {
        read_line_within(side, self.timing.reply)
    }

    fn disconnect(&self, side: &mut ReadSide) {
        side.reader = None;
        side.pending.clear();
        side.in_step = false;
        self.write.lock().writer = None;
    }

    /// Bring a dropped link back within the schedule of the family.
    fn reopen(&self, side: &mut ReadSide) -> bool {
        self.disconnect(side);
        for delay in &self.timing.reopen {
            std::thread::sleep(*delay);
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            let port = match (self.open)() {
                Ok(port) => port,
                Err(error) => {
                    tracing::warn!(%error, "{}: the link is still down", self.family.name);
                    continue;
                }
            };
            let mut write = self.write.lock();
            write.writer = Some(port.writer);
            if write.stop_owed && self.write_stop(&mut write).is_err() {
                write.writer = None;
                continue;
            }
            side.reader = Some(port.reader);
            self.reopened.fetch_add(1, Ordering::AcqRel);
            tracing::info!("{}: link back", self.family.name);
            return true;
        }
        false
    }

    fn lost(&self, error: &io::Error) -> DeviceError {
        DeviceError::new(
            ErrorKind::Disconnected,
            format!("lost the connection to the {}: {error}", self.family.name),
        )
        .with_reason("device-not-connected")
    }
}

/// The next line that is not blank.
fn read_line_within(side: &mut ReadSide, timeout: Duration) -> Result<String, Fault> {
    let deadline = Instant::now() + timeout;
    loop {
        while let Some(end) = side.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = side.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line).trim().to_owned();
            if !line.is_empty() {
                return Ok(line);
            }
        }
        if side.pending.len() > MAX_LINE {
            side.pending.clear();
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fault::NoReply);
        }
        receive(side, left)?;
    }
}

fn discard(side: &mut ReadSide) -> Result<(), Fault> {
    for _ in 0..MAX_LINES {
        side.pending.clear();
        receive(side, Duration::ZERO)?;
        if side.pending.is_empty() {
            break;
        }
    }
    side.pending.clear();
    Ok(())
}

fn send(side: &mut WriteSide, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    side.writer.as_mut().ok_or_else(not_open)?.write(data)
}

fn receive(side: &mut ReadSide, timeout: Duration) -> Result<(), Fault> {
    side.reader
        .as_mut()
        .ok_or_else(not_open)
        .and_then(|reader| reader.read(&mut side.pending, timeout))
        .map_err(Fault::Link)
}

fn not_open() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the link is closed")
}
