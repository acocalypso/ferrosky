// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A simulated MGEN-2 behind a [`MgenLink`], answering as the interface protocol describes.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use crate::link::MgenLink;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Power {
    Off,
    Application,
    Boot,
}

#[derive(Clone, Copy)]
enum Pending {
    Sub(u8),
    Params(u8, u8),
}

#[allow(clippy::struct_excessive_bools)] // Independent fault and device switches.
pub(super) struct State {
    pub(super) power: Power,
    pub(super) has_cbus: bool,
    pub(super) cbus: Vec<u8>,
    pub(super) unplugged: bool,
    /// Answers every byte with `A`: some other serial device.
    pub(super) stranger: bool,
    pub(super) camera: bool,
    pub(super) window: bool,
    pub(super) guiding: bool,
    /// Stars as (x, y, pixels).
    pub(super) stars: Vec<(u16, u16, u8)>,
    pub(super) calibrated: bool,
    /// Queries until a running calibration ends; `None` none runs.
    pub(super) calibrating: Option<u32>,
    pub(super) calibration_polls: u32,
    /// Error byte a calibration ends with.
    pub(super) calibration_error: u8,
    pub(super) star_seen: bool,
    /// Drift of the following frames in 1/256 pixel; the last one repeats.
    pub(super) drift: VecDeque<i16>,
    /// Dither state queries that still report an active dither.
    pub(super) dithering: u32,
    /// Status byte answered to a sub-command instead of carrying it out.
    pub(super) refuse: Option<((u8, u8), u8)>,
    /// (group, sub-command) of every grouped command received.
    pub(super) log: Vec<(u8, u8)>,
    pub(super) buttons: Vec<u8>,
    pub(super) imaging: Vec<u8>,
    pub(super) position: Vec<u8>,
    frame: u8,
    normal: bool,
    baud: u32,
    pending: Option<Pending>,
    replies: VecDeque<u8>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            power: Power::Application,
            has_cbus: false,
            cbus: Vec::new(),
            unplugged: false,
            stranger: false,
            camera: false,
            window: false,
            guiding: false,
            stars: vec![(5, 5, 10), (300, 200, 12)],
            calibrated: false,
            calibrating: None,
            calibration_polls: 2,
            calibration_error: 0,
            star_seen: true,
            drift: VecDeque::from([25]),
            dithering: 0,
            refuse: None,
            log: Vec::new(),
            buttons: Vec::new(),
            imaging: Vec::new(),
            position: Vec::new(),
            frame: 0,
            normal: false,
            baud: 9600,
            pending: None,
            replies: VecDeque::new(),
        }
    }
}

impl State {
    fn command(&mut self, data: &[u8]) {
        if self.stranger {
            self.replies.push_back(b'A');
            return;
        }
        if self.power == Power::Off {
            return;
        }
        if self.baud == 9600 {
            if data == [0x42] {
                self.normal = true;
            }
            return;
        }
        if !self.normal {
            return;
        }
        match self.pending.take() {
            None => self.first(data[0]),
            Some(Pending::Sub(group)) => self.sub(group, data[0]),
            Some(Pending::Params(group, sub)) => self.params(group, sub, data),
        }
    }

    fn first(&mut self, code: u8) {
        let boot = self.power == Power::Boot;
        match code {
            0xff => self.replies.push_back(if boot { 0x00 } else { 0xff }),
            0x00 => self.replies.push_back(if boot { 0xff } else { 0x00 }),
            0x03 => self.replies.extend([0x03, 0x12, 0x02]),
            0xca | 0xa8 | 0x5d if !boot => {
                self.replies.push_back(code);
                self.pending = Some(Pending::Sub(code));
            }
            _ => {}
        }
    }

    fn sub(&mut self, group: u8, sub: u8) {
        self.log.push((group, sub));
        if let Some((what, status)) = self.refuse
            && what == (group, sub)
        {
            self.replies.push_back(status);
            return;
        }
        let params = Some(Pending::Params(group, sub));
        match (group, sub) {
            (0xca, 0xc1) => {
                self.camera = true;
                self.replies.push_back(0);
            }
            (0xca, 0xc0) => {
                self.camera = false;
                self.window = false;
                self.replies.push_back(0);
            }
            (0xca, 0x30 | 0x39 | 0x3f | 0x91 | 0x10) => {
                self.replies.push_back(0);
                self.pending = params;
            }
            (0xca, 0x92) => self.replies.extend([0, 4, 0xe8, 0x03, 20]),
            (0xca, 0x03) => {
                if self.window && self.star_seen {
                    self.guiding = true;
                    self.replies.push_back(0);
                } else {
                    self.replies.push_back(1);
                }
            }
            (0xca, 0x01) => {
                self.guiding = false;
                self.replies.push_back(0);
            }
            (0xca, 0x20) => {
                self.calibrating = Some(self.calibration_polls);
                self.calibrated = false;
                self.replies.push_back(0);
            }
            (0xca, 0x2c) => {
                if self.calibrating.take().is_some() {
                    self.calibration_error = 1;
                }
                self.replies.push_back(0);
            }
            (0xca, 0x29) => {
                let (state, error) = match self.calibrating {
                    Some(0) => {
                        self.calibrating = None;
                        self.calibrated = self.calibration_error == 0;
                        (0xff, self.calibration_error)
                    }
                    Some(n) => {
                        self.calibrating = Some(n - 1);
                        (0x04, 0)
                    }
                    None if self.calibrated => (0xff, 0),
                    None => (0x00, 0),
                };
                self.replies.extend([0, state, error]);
            }
            (0xa8, 0x00) => {
                let state = if self.dithering > 0 { 0x10 } else { 0x40 };
                self.dithering = self.dithering.saturating_sub(1);
                self.replies.push_back(state);
            }
            (0xa8, 0x01) => self.replies.extend([0, 0x10]),
            (0xa8, 0x02) => self.replies.extend([3, 0x50, 50, 2]),
            (0x5d, 0x01 | 0x0a | 0x0d) => self.pending = params,
            _ => self.replies.push_back(0xe0),
        }
    }

    fn params(&mut self, group: u8, sub: u8, data: &[u8]) {
        match (group, sub) {
            (0xca, 0x30) => {
                let count = if self.camera { self.stars.len() } else { 0 };
                self.replies.push_back(u8::try_from(count).unwrap());
            }
            (0xca, 0x39) => {
                let Some(&(x, y, pixels)) = self.stars.get(usize::from(data[0])) else {
                    self.replies.push_back(0xff);
                    return;
                };
                self.replies.push_back(data[0]);
                self.replies.extend(x.to_le_bytes());
                self.replies.extend(y.to_le_bytes());
                self.replies.extend([0x00, 0x81, pixels, 200]);
            }
            (0xca, 0x3f) => {
                self.window = true;
                self.position = data.to_vec();
            }
            (0xca, 0x91) => self.imaging = data.to_vec(),
            (0xca, 0x10) => {
                if data[0] & 2 != 0 {
                    self.replies.push_back(u8::from(self.guiding));
                }
                if data[0] & 4 != 0 {
                    self.frame = (self.frame + 1) % 64;
                    let index = self.frame | if self.star_seen { 0x40 } else { 0 };
                    let drift = if self.drift.len() > 1 {
                        self.drift.pop_front().unwrap()
                    } else {
                        self.drift[0]
                    };
                    let [low, high] = drift.to_le_bytes();
                    self.replies.push_back(index);
                    self.replies
                        .extend([0, 1, 0, 0, 2, 0, low, high, 0, 0, 100]);
                }
            }
            (0x5d, 0x01) => self.buttons.push(data[0]),
            (0x5d, 0x0a) => self.replies.push_back(1 | 4 | 32),
            (0x5d, 0x0d) => {
                let address = u16::from_le_bytes([data[0], data[1]]);
                let mut chunk = vec![0; usize::from(data[2])];
                if address == 0 {
                    chunk[0] = 0b0000_0011;
                }
                self.replies.extend(chunk);
            }
            _ => {}
        }
    }
}

/// The device side; clones share it.
#[derive(Clone, Default)]
pub(super) struct Fake(pub(super) Arc<Mutex<State>>);

impl Fake {
    pub(super) fn with(change: impl FnOnce(&mut State)) -> Self {
        let fake = Self::default();
        change(&mut fake.0.lock());
        fake
    }

    pub(super) fn count(&self, group: u8, sub: u8) -> usize {
        self.0
            .lock()
            .log
            .iter()
            .filter(|c| **c == (group, sub))
            .count()
    }

    fn check(&self) -> io::Result<()> {
        if self.0.lock().unplugged {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        }
    }
}

impl MgenLink for Fake {
    fn set_line(&mut self, baud: u32, _timeout: Duration) -> io::Result<()> {
        self.check()?;
        self.0.lock().baud = baud;
        Ok(())
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.check()?;
        self.0.lock().command(data);
        Ok(())
    }
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let mut state = self.0.lock();
        let n = buffer.len().min(state.replies.len());
        for (slot, byte) in buffer.iter_mut().zip(state.replies.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.check()?;
        self.0.lock().replies.clear();
        Ok(())
    }
    fn set_cbus(&mut self, mask: u8) -> io::Result<bool> {
        let mut state = self.0.lock();
        if !state.has_cbus {
            return Ok(false);
        }
        state.cbus.push(mask);
        // Releasing ESC has switched it on.
        if mask == 0x20 && state.power == Power::Off {
            state.power = Power::Application;
        }
        Ok(true)
    }
}
