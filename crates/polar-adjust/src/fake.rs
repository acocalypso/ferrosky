// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaWireIntegrationTest.cs (FakeFirmwareLink)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/SerialLinkRecoveryTest.cs (DroppableLink)

//! A scripted controller behind the port.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::port::{Opener, Port, PortReader, PortWriter};
use crate::wire::Timing;

/// What a jog does.
#[derive(Clone, Copy)]
pub(crate) enum Motion {
    /// Arrives at once.
    Arrive,
    /// Ends `Idle` after this many steps.
    Short(f32),
    /// Reports `Run` and never gets anywhere.
    Stuck,
    /// Moves this many steps with every status question.
    Creep(f32),
}

pub(crate) struct Script {
    /// Every line received; a jog cancel counts as the line `0x85`.
    pub(crate) log: Vec<String>,
    pub(crate) position: [f32; 2],
    pub(crate) target: [f32; 2],
    pub(crate) state: &'static str,
    pub(crate) motion: Motion,
    pub(crate) protocol: &'static str,
    pub(crate) move_cap: &'static str,
    pub(crate) statuses: VecDeque<String>,
    pub(crate) status: String,
    pub(crate) calibrations: VecDeque<String>,
    pub(crate) calibration: String,
    pub(crate) event: String,
    /// Replies to lines that start like this are kept back until a stop arrives.
    pub(crate) hold: Option<&'static str>,
    /// The link dies on a line that starts like this.
    pub(crate) die_on: Option<&'static str>,
    /// The attempt to open it again that succeeds.
    pub(crate) revive_on: usize,
    pub(crate) reopen_calls: usize,
    dead: bool,
    opened: bool,
    line: Vec<u8>,
    held: Vec<u8>,
    output: Vec<u8>,
}

impl Script {
    fn receive(&mut self, data: &[u8]) -> io::Result<()> {
        for byte in data {
            match byte {
                b'\n' => {
                    let line = std::mem::take(&mut self.line);
                    self.handle(&String::from_utf8(line).unwrap())?;
                }
                0x85 => {
                    self.log.push("0x85".into());
                    self.halt();
                }
                _ => self.line.push(*byte),
            }
            if self.dead {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
        Ok(())
    }

    fn halt(&mut self) {
        self.state = "Idle";
        self.target = self.position;
        let held = std::mem::take(&mut self.held);
        self.output.extend(held);
        self.hold = None;
    }

    fn handle(&mut self, line: &str) -> io::Result<()> {
        if !line.is_empty() {
            self.log.push(line.to_owned());
        }
        if self.die_on.is_some_and(|start| line.starts_with(start)) {
            self.die_on = None;
            self.dead = true;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let reply = match line {
            "?" => {
                self.advance();
                let [x, y] = self.position;
                format!("<{}|MPos:{x:.2},{y:.2},0.00|V:1.3.3|>\nok", self.state)
            }
            "!" => {
                self.halt();
                "ok".into()
            }
            "$P?" => self.protocol.into(),
            "$M?" => self.move_cap.into(),
            "$L?" => self
                .statuses
                .pop_front()
                .unwrap_or_else(|| self.status.clone()),
            "$K?" => self
                .calibrations
                .pop_front()
                .unwrap_or_else(|| self.calibration.clone()),
            _ if line.starts_with("$G=") => self.event.clone(),
            _ => {
                if let Some(jog) = line.strip_prefix("$J=") {
                    self.jog(jog);
                }
                "ok".into()
            }
        };
        let held = self.hold.is_some_and(|start| line.starts_with(start));
        let sink = if held {
            &mut self.held
        } else {
            &mut self.output
        };
        sink.extend(format!("{reply}\n").bytes());
        Ok(())
    }

    fn jog(&mut self, jog: &str) {
        let (relative, rest) = match jog.strip_prefix("G91G21") {
            Some(rest) => (true, rest),
            None => (false, jog.strip_prefix("G53").unwrap()),
        };
        let axis = usize::from(rest.starts_with('Y'));
        let value: f32 = rest[1..].split_once('F').unwrap().0.parse().unwrap();
        let start = if relative { self.position[axis] } else { 0.0 };
        self.target[axis] = start + value;
        match self.motion {
            Motion::Arrive => self.position = self.target,
            Motion::Short(steps) => self.position[axis] += steps,
            Motion::Stuck | Motion::Creep(_) => self.state = "Run",
        }
    }

    fn advance(&mut self) {
        let Motion::Creep(steps) = self.motion else {
            return;
        };
        for (position, target) in self.position.iter_mut().zip(self.target) {
            *position += (target - *position).clamp(-steps, steps);
        }
        if (self.position[0] - self.target[0]).abs() + (self.position[1] - self.target[1]).abs()
            < 0.001
        {
            self.state = "Idle";
        }
    }
}

#[derive(Clone)]
pub(crate) struct Fake(Arc<(Mutex<Script>, Condvar)>);

impl Fake {
    /// An OAPA with the current firmware.
    pub(crate) fn new() -> Self {
        let script = Script {
            log: Vec::new(),
            position: [0.0; 2],
            target: [0.0; 2],
            state: "Idle",
            motion: Motion::Arrive,
            protocol: "<P|protocol:1|>",
            move_cap: "<M|max:180|>",
            statuses: VecDeque::new(),
            status: loop_status("waiting", 0),
            calibrations: VecDeque::new(),
            calibration: "ok".into(),
            event: "ok".into(),
            hold: None,
            die_on: None,
            revive_on: 1,
            reopen_calls: 0,
            dead: false,
            opened: false,
            line: Vec::new(),
            held: Vec::new(),
            output: Vec::new(),
        };
        Self(Arc::new((Mutex::new(script), Condvar::new())))
    }

    pub(crate) fn script(&self) -> MutexGuard<'_, Script> {
        self.0.0.lock()
    }

    /// Everything received so far but the status questions, then forget it.
    pub(crate) fn take_commands(&self) -> Vec<String> {
        let mut log = std::mem::take(&mut self.script().log);
        log.retain(|line| line != "?");
        log
    }

    /// Wait in real time for a line that starts with `start`.
    pub(crate) async fn received(&self, start: &'static str) {
        let fake = self.clone();
        let found = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut script = fake.script();
            while !script.log.iter().any(|line| line.starts_with(start)) {
                if fake.0.1.wait_until(&mut script, deadline).timed_out() {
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
        let mut script = self.script();
        if script.opened {
            script.reopen_calls += 1;
            if script.reopen_calls < script.revive_on {
                return Err(DeviceError::new(ErrorKind::NotFound, "no such port"));
            }
        }
        script.opened = true;
        script.dead = false;
        script.line.clear();
        script.output.clear();
        Ok(Port {
            reader: Box::new(self.clone()),
            writer: Box::new(self.clone()),
        })
    }
}

impl PortReader for Fake {
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut script = self.script();
        loop {
            if script.dead {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if !script.output.is_empty() {
                into.append(&mut script.output);
                return Ok(());
            }
            if self.0.1.wait_until(&mut script, deadline).timed_out() {
                return Ok(());
            }
        }
    }
}

impl PortWriter for Fake {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let mut script = self.script();
        let result = if script.dead {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            script.receive(data)
        };
        self.0.1.notify_all();
        result
    }
}

pub(crate) fn loop_status(phase: &str, moves: u32) -> String {
    format!(
        "<L|phase:{phase}|outcome:none|source:nina|moves:{moves}|az:1.00|alt:1.00|plan:0.50,0.50|\
         reason:r|>"
    )
}

pub(crate) fn timing() -> Timing {
    Timing {
        reply: Duration::from_millis(200),
        quiet: Duration::from_millis(5),
        boot: Duration::from_millis(1),
        reopen: vec![Duration::ZERO; 3],
    }
}
