// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/FakeOnStepXPort.cs

//! An `OnStepX` controller on a local TCP port, with the replies of a `UMi17S` and motions that
//! take time. It works its commands off in order and notes them when they arrive.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::port::Address;
use crate::transport::Transport;

#[derive(Clone, Copy, PartialEq)]
enum Goal {
    Goto,
    Park,
    Home,
}

struct Slew {
    goal: Goal,
    from: (f64, f64),
    to: (f64, f64),
    start: Instant,
}

pub(super) struct Mount {
    pub(super) ra: f64,
    pub(super) dec: f64,
    pub(super) tracking: bool,
    /// `p`, `I`, `P` or `F`.
    pub(super) park: char,
    pub(super) pier: char,
    pub(super) error: char,
    pub(super) compensation: &'static str,
    pub(super) goto_time: Duration,
    /// How much longer than asked a pulse runs.
    pub(super) pulse_extra: Duration,
    pub(super) clock_set: bool,
    pub(super) latitude: String,
    pub(super) longitude: String,
    rate: &'static str,
    move_rate: char,
    at_home: bool,
    target: (f64, f64),
    slew: Option<Slew>,
    pulse_until: Option<Instant>,
    moves: [Option<char>; 2],
    moved_at: Instant,
    date: String,
    time: String,
    offset: String,
    elevation: String,
}

impl Mount {
    fn new() -> Self {
        Self {
            ra: 3.0,
            dec: 40.0,
            tracking: false,
            park: 'p',
            pier: 'W',
            error: '0',
            compensation: "",
            goto_time: Duration::from_millis(300),
            pulse_extra: Duration::ZERO,
            clock_set: true,
            latitude: "+48*40:00.000".into(),
            longitude: "-008*14:00.000".into(),
            rate: "",
            move_rate: '6',
            at_home: false,
            target: (0.0, 0.0),
            slew: None,
            pulse_until: None,
            moves: [None; 2],
            moved_at: Instant::now(),
            date: "10/09/26".into(),
            time: "22:57:00".into(),
            offset: "-02:00".into(),
            elevation: "350.0".into(),
        }
    }

    /// Move on to now.
    fn advance(&mut self) {
        if let Some(slew) = &self.slew {
            let done = (slew.start.elapsed().as_secs_f64() / self.goto_time.as_secs_f64()).min(1.0);
            self.ra = slew.from.0 + (slew.to.0 - slew.from.0) * done;
            self.dec = slew.from.1 + (slew.to.1 - slew.from.1) * done;
            if done >= 1.0 {
                match slew.goal {
                    Goal::Goto => {}
                    Goal::Park => {
                        self.park = 'P';
                        self.tracking = false;
                    }
                    Goal::Home => {
                        self.at_home = true;
                        self.tracking = false;
                    }
                }
                self.slew = None;
            }
        }
        let passed = self.moved_at.elapsed().as_secs_f64();
        self.moved_at = Instant::now();
        let speed = if self.move_rate > '6' { 3.5 } else { 0.0 };
        for direction in self.moves.into_iter().flatten() {
            match direction {
                'e' => self.ra += speed / 15.0 * passed,
                'w' => self.ra -= speed / 15.0 * passed,
                'n' => self.dec += speed * passed,
                _ => self.dec -= speed * passed,
            }
        }
        if self
            .pulse_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.pulse_until = None;
        }
    }

    fn moving(&self) -> bool {
        self.slew.is_some() || self.moves != [None; 2]
    }

    /// Stop everything on the way.
    pub(super) fn halt(&mut self) {
        self.slew = None;
        self.moves = [None; 2];
        self.pulse_until = None;
        if self.park == 'I' {
            self.park = 'p';
        }
    }

    fn start(&mut self, goal: Goal, to: (f64, f64)) {
        self.at_home = false;
        self.slew = Some(Slew {
            goal,
            from: (self.ra, self.dec),
            to,
            start: Instant::now(),
        });
    }

    fn status(&self) -> String {
        let mut flags = String::new();
        let mut flag = |on: bool, text: &str| {
            if on {
                flags.push_str(text);
            }
        };
        let slow = self.move_rate <= '3';
        let manual = self.moves != [None; 2];
        flag(!self.tracking, "n");
        flag(self.slew.is_none(), "N");
        flag(true, &self.park.to_string());
        flag(self.at_home, "H");
        flag(
            self.slew.as_ref().is_some_and(|s| s.goal == Goal::Home),
            "h",
        );
        flag(self.pulse_until.is_some() || manual && slow, "G");
        flag(manual && !slow, "g");
        flag(true, self.compensation);
        flag(true, self.rate);
        flag(true, "E");
        flag(true, &self.pier.to_string());
        format!("{flags}2{}{}#", self.move_rate, self.error)
    }

    fn answer(&mut self, command: &str) -> Option<String> {
        self.advance();
        let one = Some("1".to_owned());
        let zero = Some("0".to_owned());
        let body = command.trim_start_matches(':').trim_end_matches('#');
        match body {
            "\u{6}" => Some("P".into()),
            "GVP" => Some("On-Step#".into()),
            "GVN" => Some("10.20a#".into()),
            "GVD" => Some("Dec  1 2025#".into()),
            "GVT" => Some("11:55:45#".into()),
            "GU" => Some(self.status()),
            "GR" => Some(sexagesimal(self.ra.rem_euclid(24.0), ':', "")),
            "GD" => Some(sexagesimal(self.dec, '*', "+")),
            "GA" => Some("+48*00:00#".into()),
            "GZ" => Some("180*00:00#".into()),
            "GS" => Some("06:00:00#".into()),
            "GX90" => Some("1.00#".into()),
            "GX97" => Some("3.5#".into()),
            "GX89" => Some(if self.clock_set { "0#" } else { "1#" }.into()),
            "GX96" => Some("E#".into()),
            "Gh" => Some("-10*#".into()),
            "Go" => Some("85*#".into()),
            "GXE9" => Some("60#".into()),
            "GXEA" => Some("40#".into()),
            "GtH" => Some(format!("{}#", self.latitude)),
            "GgH" => Some(format!("{}#", self.longitude)),
            "Gv" => Some(format!("{}#", self.elevation)),
            "GC" => Some(format!("{}#", self.date)),
            "GL" => Some(format!("{}#", self.time)),
            "GG" => Some(format!("{}#", self.offset)),
            "GE" => Some("00#".into()),
            "MS" => {
                if self.park == 'P' {
                    return Some("4".into());
                }
                if self.moving() {
                    self.halt();
                    return Some("5".into());
                }
                self.start(Goal::Goto, self.target);
                zero
            }
            "CM" => {
                (self.ra, self.dec) = self.target;
                Some("N/A#".into())
            }
            "Q" => {
                self.halt();
                None
            }
            "hP" => {
                if self.moving() {
                    return zero;
                }
                self.park = 'I';
                self.start(Goal::Park, (self.ra, 80.0));
                one
            }
            "hR" => {
                self.park = 'p';
                one
            }
            "hC" => {
                self.start(Goal::Home, (self.ra, 90.0));
                None
            }
            "Te" => {
                self.tracking = true;
                one
            }
            "Td" => {
                self.tracking = false;
                one
            }
            "TQ" | "TL" | "TS" | "TK" => {
                self.rate = match body {
                    "TL" => "(",
                    "TS" => "O",
                    "TK" => "k",
                    _ => "",
                };
                if body != "TQ" {
                    self.compensation = "";
                }
                None
            }
            "Tr" => {
                self.compensation = "r";
                one
            }
            "hQ" | "T1" | "T2" => one,
            _ => self.answer_with_value(body),
        }
    }

    fn answer_with_value(&mut self, body: &str) -> Option<String> {
        let one = Some("1".to_owned());
        let axis = |direction: char| usize::from(matches!(direction, 'n' | 's'));
        let last = body.chars().last().unwrap_or(' ');
        if let Some(pulse) = body.strip_prefix("Mg") {
            let ms = pulse[1..].parse().unwrap();
            self.pulse_until = Some(Instant::now() + Duration::from_millis(ms) + self.pulse_extra);
            return None;
        }
        match (&body[..1], body.len()) {
            ("M", 2) => {
                self.moves[axis(last)] = Some(last);
                return None;
            }
            ("Q", 2) => {
                self.moves[axis(last)] = None;
                return None;
            }
            ("R", 2) => {
                self.move_rate = last;
                return None;
            }
            _ => {}
        }
        let (name, value) = body.split_at(body.len().min(2));
        let number = || crate::format::parse_sexagesimal(value).unwrap();
        match name {
            "Sr" => self.target.0 = number(),
            "Sd" => self.target.1 = number(),
            "Sg" => value.clone_into(&mut self.longitude),
            "St" => value.clone_into(&mut self.latitude),
            "Sv" => value.clone_into(&mut self.elevation),
            "SG" => value.clone_into(&mut self.offset),
            "SL" => value.clone_into(&mut self.time),
            "SC" => {
                value.clone_into(&mut self.date);
                self.clock_set = true;
            }
            _ => return Some("0".into()),
        }
        one
    }
}

fn sexagesimal(value: f64, separator: char, plus: &str) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let seconds = (value.abs() * 3600.0).round() as u32;
    let sign = if value < 0.0 { "-" } else { plus };
    format!(
        "{sign}{:02}{separator}{:02}:{:02}#",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[derive(Default)]
struct Script {
    /// The next replies to a command, instead of the mount's; `None` is no reply.
    answers: HashMap<String, VecDeque<Option<String>>>,
    /// The mount acts on the next one of these commands, but its reply is lost.
    swallowed: Vec<String>,
    /// The next one of these commands is worked on only after a while.
    delays: HashMap<String, Duration>,
    muted: bool,
}

struct Shared {
    mount: Mutex<Mount>,
    script: Mutex<Script>,
    arrived: Mutex<Vec<String>>,
    streams: Mutex<Vec<TcpStream>>,
    port: u16,
}

#[derive(Clone)]
pub(super) struct Controller(Arc<Shared>);

impl Controller {
    pub(super) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let shared = Arc::new(Shared {
            mount: Mutex::new(Mount::new()),
            script: Mutex::default(),
            arrived: Mutex::default(),
            streams: Mutex::default(),
            port: listener.local_addr().unwrap().port(),
        });
        let served = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                served.streams.lock().push(stream.try_clone().unwrap());
                serve(&served, stream);
            }
        });
        Self(shared)
    }

    pub(super) fn address(&self) -> Address {
        Address::Tcp {
            host: "127.0.0.1".into(),
            port: self.0.port,
        }
    }

    pub(super) fn transport(&self, reply: Duration) -> Transport {
        Transport::new(self.address().open().unwrap(), reply)
    }

    pub(super) fn edit(&self, edit: impl FnOnce(&mut Mount)) {
        let mut mount = self.0.mount.lock();
        mount.advance();
        edit(&mut mount);
    }

    pub(super) fn moving(&self) -> bool {
        let mut mount = self.0.mount.lock();
        mount.advance();
        mount.moving()
    }

    pub(super) fn answer(&self, command: &str, replies: &[Option<&str>]) {
        let replies = replies.iter().map(|r| r.map(str::to_owned)).collect();
        let answers = &mut self.0.script.lock().answers;
        answers.insert(command.to_owned(), replies);
    }

    pub(super) fn swallow(&self, command: &str) {
        self.0.script.lock().swallowed.push(command.to_owned());
    }

    pub(super) fn delay(&self, command: &str, delay: Duration) {
        self.0
            .script
            .lock()
            .delays
            .insert(command.to_owned(), delay);
    }

    pub(super) fn mute(&self, muted: bool) {
        self.0.script.lock().muted = muted;
    }

    /// Cut the connection; the mount goes on by itself.
    pub(super) fn unplug(&self) {
        for stream in self.0.streams.lock().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn commands(&self) -> Vec<String> {
        self.0.arrived.lock().clone()
    }

    pub(super) fn forget_commands(&self) {
        self.0.arrived.lock().clear();
    }

    pub(super) fn count(&self, command: &str) -> usize {
        self.0
            .arrived
            .lock()
            .iter()
            .filter(|c| *c == command)
            .count()
    }

    pub(super) fn sent(&self, command: &str) -> bool {
        self.count(command) > 0
    }
}

fn serve(shared: &Arc<Shared>, mut stream: TcpStream) {
    stream.set_nodelay(true).unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    let mut replies = stream.try_clone().unwrap();
    let worker = shared.clone();
    std::thread::spawn(move || {
        for command in rx {
            let delay = worker.script.lock().delays.remove(&command);
            if let Some(delay) = delay {
                std::thread::sleep(delay);
            }
            let scripted = worker
                .script
                .lock()
                .answers
                .get_mut(&command)
                .and_then(VecDeque::pop_front);
            let mut reply = scripted.unwrap_or_else(|| worker.mount.lock().answer(&command));
            {
                let mut script = worker.script.lock();
                if let Some(index) = script.swallowed.iter().position(|c| *c == command) {
                    script.swallowed.remove(index);
                    reply = None;
                }
                if script.muted {
                    reply = None;
                }
            }
            if let Some(reply) = reply
                && replies.write_all(reply.as_bytes()).is_err()
            {
                return;
            }
        }
    });
    let shared = shared.clone();
    std::thread::spawn(move || {
        let mut command = String::new();
        let mut buffer = [0_u8; 256];
        while let Ok(read @ 1..) = stream.read(&mut buffer) {
            for byte in &buffer[..read] {
                command.push(char::from(*byte));
                if matches!(*byte, b'#' | 6) {
                    let command = std::mem::take(&mut command);
                    shared.arrived.lock().push(command.clone());
                    if tx.send(command).is_err() {
                        return;
                    }
                }
            }
        }
    });
}
