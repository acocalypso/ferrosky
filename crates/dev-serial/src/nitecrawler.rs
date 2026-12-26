// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/RotatorSDKs/NitecrawlerSDK/NitecrawlerSDK.cs
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerProtocol.cpp
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerSDK.cpp

//! The Moonlite Nitecrawler protocol (57600 8N1, FTDI FT230X) and the one connection its
//! rotator and focuser share. Commands and replies end with `#`; motor 1 is the focuser,
//! motor 2 the rotator.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;

use crate::link::SerialLink;
use crate::port::{Opener, Registry, unplugged};

const NAME: &str = "Nitecrawler";
const BAUD: u32 = 57_600;
const TIMEOUT: Duration = Duration::from_millis(500);
const ATTEMPTS: u32 = 3;
const RETRY_GAP: Duration = Duration::from_millis(100);
/// Unanswered queries in a row after which the device counts as gone.
const MAX_FAILURES: u32 = 3;

/// The focuser motor.
pub(crate) const FOCUSER: u8 = 1;
/// The rotator motor.
pub(crate) const ROTATOR: u8 = 2;

/// Rotator steps of one revolution, by the product model (WR25, WR30, WR35).
fn steps_per_revolution(model: &str) -> i64 {
    if model.contains("2.5") || model.contains("25") {
        374_920
    } else if model.contains("3.0") || model.contains("30") {
        444_080
    } else {
        505_960
    }
}

fn exchange(link: &mut dyn SerialLink, command: &str) -> io::Result<String> {
    link.discard_input()?;
    link.write_all(command.as_bytes())?;
    link.read_until(b'#').map(|reply| reply.trim().to_owned())
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::InvalidData
    )
}

/// The open connection.
pub(crate) struct Bus {
    link: Option<Box<dyn SerialLink>>,
    failures: u32,
    pub(crate) model: String,
    pub(crate) firmware: String,
    pub(crate) steps_per_revolution: i64,
}

impl Bus {
    /// Whether the port is still usable.
    pub(crate) fn is_open(&self) -> bool {
        self.link.is_some()
    }

    fn lose(&mut self) -> DeviceError {
        self.link = None;
        unplugged(NAME)
    }

    /// Send `command` until it is answered.
    fn request(&mut self, command: &str) -> DeviceResult<String> {
        let mut attempt = 1;
        loop {
            let link = self.link.as_deref_mut().ok_or_else(|| unplugged(NAME))?;
            match exchange(link, command) {
                Ok(reply) => {
                    self.failures = 0;
                    return Ok(reply);
                }
                Err(error) if !is_timeout(&error) => return Err(self.lose()),
                Err(_) if attempt < ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(RETRY_GAP);
                }
                Err(_) => {
                    self.failures += 1;
                    if self.failures >= MAX_FAILURES {
                        return Err(self.lose());
                    }
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        format!("the Nitecrawler does not answer {command}"),
                    ));
                }
            }
        }
    }

    /// A query with a whole number as reply.
    pub(crate) fn number(&mut self, command: &str) -> DeviceResult<i64> {
        let reply = self.request(command)?;
        reply.parse().map_err(|_| invalid(command, &reply))
    }

    /// A command the device acknowledges with a bare `#`.
    fn action(&mut self, command: &str) -> DeviceResult<()> {
        let reply = self.request(command)?;
        if reply.is_empty() {
            Ok(())
        } else {
            Err(invalid(command, &reply))
        }
    }

    pub(crate) fn position(&mut self, motor: u8) -> DeviceResult<i64> {
        self.number(&format!("{motor}GP#"))
    }

    pub(crate) fn moving(&mut self, motor: u8) -> DeviceResult<bool> {
        Ok(self.number(&format!("{motor}GM#"))? != 0)
    }

    pub(crate) fn move_to(&mut self, motor: u8, position: i64) -> DeviceResult<()> {
        self.action(&format!("{motor}SN {position}#"))?;
        self.action(&format!("{motor}SM 0#"))
    }

    pub(crate) fn halt(&mut self, motor: u8) -> DeviceResult<()> {
        self.action(&format!("{motor}SQ#"))
    }

    /// External probe temperature in degrees Celsius; the device reports tenths.
    pub(crate) fn temperature(&mut self) -> DeviceResult<Option<f64>> {
        match self.number("GT#") {
            Ok(tenths) => Ok(i32::try_from(tenths).ok().map(|t| f64::from(t) / 10.0)),
            Err(error) if error.kind == ErrorKind::Disconnected => Err(error),
            Err(_) => Ok(None),
        }
    }
}

fn invalid(command: &str, reply: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("the Nitecrawler answered {command} with {reply:?}"),
    )
}

/// `#` is answered with `NACK`: a Moonlite quirk, and the success reply.
fn handshake(link: &mut dyn SerialLink) -> bool {
    for _ in 0..ATTEMPTS {
        match exchange(link, "#") {
            Ok(reply) if reply.starts_with("NACK") => return true,
            Err(error) if !is_timeout(&error) => return false,
            _ => std::thread::sleep(RETRY_GAP),
        }
    }
    false
}

/// Whether a Nitecrawler is on `port`.
pub(crate) fn probe(open: &Opener, port: &str) -> bool {
    open(port, BAUD, TIMEOUT).is_ok_and(|mut link| handshake(link.as_mut()))
}

/// The connection on `port`: the one the other device opened, or a new one.
pub(crate) fn connect(
    port: &str,
    open: &Opener,
    registry: &Registry,
) -> DeviceResult<Arc<Mutex<Bus>>> {
    let slot = registry.port(port);
    let mut slot = slot.lock();
    if let Some(bus) = slot.nitecrawler.upgrade()
        && bus.lock().is_open()
    {
        return Ok(bus);
    }
    slot.require_free(port)?;
    let mut link = open(port, BAUD, TIMEOUT)?;
    if !handshake(link.as_mut()) {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            format!("no Nitecrawler answers on {port}"),
        ));
    }
    let mut bus = Bus {
        link: Some(link),
        failures: 0,
        model: "Moonlite Nitecrawler".into(),
        firmware: "Unknown".into(),
        steps_per_revolution: 0,
    };
    let model = bus.request("PF#")?;
    if !model.is_empty() && !model.starts_with("NACK") {
        bus.model = model;
    }
    bus.steps_per_revolution = steps_per_revolution(&bus.model);
    match bus.request("PV#") {
        Ok(firmware) => bus.firmware = firmware,
        Err(error) if error.kind == ErrorKind::Disconnected => return Err(error),
        Err(error) => tracing::warn!(%error, "cannot read the Nitecrawler firmware version"),
    }
    let bus = Arc::new(Mutex::new(bus));
    slot.nitecrawler = Arc::downgrade(&bus);
    Ok(bus)
}

#[cfg(test)]
pub(crate) mod fake {
    //! A Nitecrawler with two motors that move when told and stop when polled often enough.

    use std::sync::Arc;

    use parking_lot::Mutex;

    use crate::port::mock::Mock;

    #[derive(Default)]
    pub(crate) struct Motors {
        pub(crate) position: [i64; 2],
        pub(crate) target: [i64; 2],
        pub(crate) moving: [bool; 2],
    }

    pub(crate) fn device() -> (Mock, Arc<Mutex<Motors>>) {
        let motors = Arc::new(Mutex::new(Motors::default()));
        let shared = Arc::clone(&motors);
        let mock = Mock::new(move |command| {
            let mut m = shared.lock();
            let text = command.trim_end_matches('#');
            let motor = usize::from(text.starts_with('2'));
            Some(match text {
                "" => "NACK#".into(),
                "PF" => "WR30#".into(),
                "PV" => "1.2#".into(),
                "GT" => "-55#".into(),
                "1GP" | "2GP" => format!("{}#", m.position[motor]),
                "1GM" | "2GM" => format!("0{}#", u8::from(m.moving[motor])),
                "1SQ" | "2SQ" => {
                    m.moving[motor] = false;
                    "#".into()
                }
                "1SM 0" | "2SM 0" => {
                    m.moving[motor] = true;
                    "#".into()
                }
                _ => {
                    let target = text.get(1..).and_then(|t| t.strip_prefix("SN "))?;
                    m.target[motor] = target.parse().ok()?;
                    "#".into()
                }
            })
        });
        (mock, motors)
    }

    /// Let motor `index` (0 focuser, 1 rotator) reach its target.
    pub(crate) fn arrive(motors: &Mutex<Motors>, index: usize) {
        let mut m = motors.lock();
        m.position[index] = m.target[index];
        m.moving[index] = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_once_and_closes_with_the_last_user() {
        let (mock, _) = fake::device();
        let registry = Registry::default();
        let opener = mock.opener();
        let first = connect("COM5", &opener, &registry).unwrap();
        let second = connect("COM5", &opener, &registry).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(mock.opened(), 1);
        assert_eq!(mock.bauds(), [57_600]);
        assert_eq!(first.lock().steps_per_revolution, 444_080);
        assert_eq!(first.lock().temperature().unwrap(), Some(-5.5));
        drop(first);
        assert_eq!(mock.closed(), 0);
        drop(second);
        assert_eq!(mock.closed(), 1);
        connect("COM5", &opener, &registry).unwrap();
        assert_eq!(mock.opened(), 2);
    }

    #[test]
    fn three_unanswered_queries_lose_the_device() {
        let (mock, _) = fake::device();
        let registry = Registry::default();
        let bus = connect("COM5", &mock.opener(), &registry).unwrap();
        let mut bus = bus.lock();
        // The device does not know this query and stays silent.
        for _ in 0..2 {
            assert_eq!(bus.number("XX#").unwrap_err().kind, ErrorKind::Timeout);
        }
        assert_eq!(bus.number("XX#").unwrap_err().kind, ErrorKind::Disconnected);
        assert!(!bus.is_open());
        assert_eq!(mock.closed(), 1);
    }

    #[test]
    fn unplugged_and_wrong_device() {
        let (mock, _) = fake::device();
        let registry = Registry::default();
        let bus = connect("COM5", &mock.opener(), &registry).unwrap();
        mock.unplug();
        let error = bus.lock().position(FOCUSER).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
        let other = crate::port::mock::Mock::new(|_| Some("OK#".into()));
        let result = connect("COM6", &other.opener(), &registry);
        assert_eq!(result.err().map(|e| e.kind), Some(ErrorKind::Driver));
        assert_eq!(other.closed(), 1);
    }
}
