// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A port to a simulated controller, for controllers with a protocol of their own.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::{Condvar, MappedMutexGuard, Mutex, MutexGuard};

use crate::port::{Opener, Port, PortReader, PortWriter};

/// Between two reports a controller sends by itself.
const TICK: Duration = Duration::from_millis(2);

pub(crate) trait Board: Send + 'static {
    /// Answer one line.
    fn receive(&mut self, line: &str, replies: &mut Vec<String>);
    /// Time passes: what the controller says unasked.
    fn tick(&mut self, _replies: &mut Vec<String>) {}
    /// Somebody opened the port.
    fn opened(&mut self) {}
}

struct State<B> {
    board: B,
    log: Vec<String>,
    output: Vec<u8>,
    ticked: Instant,
    dead: bool,
    die_on: Option<&'static str>,
    hold: Option<&'static str>,
    openings: usize,
    /// Every opening after the first fails.
    stays_dead: bool,
}

pub(crate) struct FakePort<B>(Arc<(Mutex<State<B>>, Condvar)>);

impl<B> Clone for FakePort<B> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<B: Board> FakePort<B> {
    pub(crate) fn new(board: B) -> Self {
        let state = State {
            board,
            log: Vec::new(),
            output: Vec::new(),
            ticked: Instant::now(),
            dead: false,
            die_on: None,
            hold: None,
            openings: 0,
            stays_dead: false,
        };
        Self(Arc::new((Mutex::new(state), Condvar::new())))
    }

    pub(crate) fn board(&self) -> MappedMutexGuard<'_, B> {
        MutexGuard::map(self.0.0.lock(), |state| &mut state.board)
    }

    /// The link dies on a line that starts like this.
    pub(crate) fn die_on(&self, start: &'static str) {
        self.0.0.lock().die_on = Some(start);
    }

    /// The link dies now.
    pub(crate) fn die(&self) {
        self.0.0.lock().dead = true;
        self.0.1.notify_all();
    }

    pub(crate) fn stay_dead(&self) {
        self.0.0.lock().stays_dead = true;
    }

    /// Lines that start like this get no reply.
    pub(crate) fn hold(&self, start: &'static str) {
        self.0.0.lock().hold = Some(start);
    }

    pub(crate) fn openings(&self) -> usize {
        self.0.0.lock().openings
    }

    /// Everything received so far but `question`, then forget it.
    pub(crate) fn take_commands(&self, question: &str) -> Vec<String> {
        let mut log = std::mem::take(&mut self.0.0.lock().log);
        log.retain(|line| line != question);
        log
    }

    /// Wait in real time for a line that starts with `start`.
    pub(crate) async fn received(&self, start: &'static str) {
        let fake = self.clone();
        let found = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut state = fake.0.0.lock();
            while !state.log.iter().any(|line| line.starts_with(start)) {
                if fake.0.1.wait_until(&mut state, deadline).timed_out() {
                    return false;
                }
            }
            true
        });
        assert!(found.await.unwrap(), "{start} was not sent");
    }

    pub(crate) fn opener(&self) -> Opener {
        let fake = self.clone();
        Arc::new(move || fake.open())
    }

    fn open(&self) -> DeviceResult<Port> {
        let mut state = self.0.0.lock();
        state.openings += 1;
        if state.stays_dead && state.openings > 1 {
            return Err(DeviceError::new(ErrorKind::NotFound, "no such port"));
        }
        state.dead = false;
        state.output.clear();
        state.board.opened();
        Ok(Port {
            reader: Box::new(self.clone()),
            writer: Box::new(self.clone()),
        })
    }
}

fn say(output: &mut Vec<u8>, replies: Vec<String>) {
    for reply in replies {
        output.extend(reply.bytes());
        output.extend(b"\r\n");
    }
}

impl<B: Board> PortReader for FakePort<B> {
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut state = self.0.0.lock();
        loop {
            if state.dead {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if state.ticked.elapsed() >= TICK {
                state.ticked = Instant::now();
                let mut replies = Vec::new();
                state.board.tick(&mut replies);
                say(&mut state.output, replies);
            }
            if !state.output.is_empty() {
                into.append(&mut state.output);
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            self.0.1.wait_until(&mut state, deadline.min(now + TICK));
        }
    }
}

impl<B: Board> PortWriter for FakePort<B> {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let mut state = self.0.0.lock();
        for line in std::str::from_utf8(data).unwrap().lines() {
            if state.dead {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            state.log.push(line.to_owned());
            if state.die_on.is_some_and(|start| line.starts_with(start)) {
                state.die_on = None;
                state.dead = true;
                self.0.1.notify_all();
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let mut replies = Vec::new();
            state.board.receive(line, &mut replies);
            if state.hold.is_none_or(|start| !line.starts_with(start)) {
                say(&mut state.output, replies);
            }
        }
        self.0.1.notify_all();
        Ok(())
    }
}
