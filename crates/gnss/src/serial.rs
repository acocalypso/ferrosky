// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyGPS/NMEAGps.cs

//! The NMEA serial connection flow of NINA's `NMEAGps`: find a port and baud rate that speak
//! NMEA (baud-major search, as in `FindPort`), then listen for fix sentences and give up when
//! none arrives within the sentence wait.
//!
//! Differences from NINA: the daemon stays connected and keeps delivering fixes instead of
//! stopping at the first one, `GNS` sentences count like `GGA`, and the sentence parser is our
//! own ([`crate::nmea`]).

use crate::fix::NoFix;
use crate::nmea::{NmeaAccumulator, NmeaError, Outcome, Sentence, parse_sentence};
use crate::reader::{GnssError, GnssEvent, Session};
use ferrosky_dev_serial::link::{PortSettings, SerialLink, SerialPortLink};
use std::io;
use std::time::Instant;

/// Baud rates tried when none is configured, in NINA's order (default rate first).
pub const BAUD_RATES: [u32; 7] = [9600, 4800, 2400, 19200, 38400, 57600, 115_200];

/// Lines that fail to parse before a port and baud combination is given up (the first line
/// after opening is usually cut off).
const JUNK_LIMIT: u32 = 3;

/// Access to serial ports; tests replace it with scripted links.
pub trait SerialOpener: Send + Sync {
    /// Names of the serial ports to search.
    fn ports(&self) -> Vec<String>;
    /// Open `port` at `baud` with `timeout` as the read timeout.
    fn open(
        &self,
        port: &str,
        baud: u32,
        timeout: std::time::Duration,
    ) -> io::Result<Box<dyn SerialLink>>;
}

/// The operating system's serial ports.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemSerial;

impl SerialOpener for SystemSerial {
    fn ports(&self) -> Vec<String> {
        let mut names: Vec<String> = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.port_name)
            .collect();
        names.sort();
        names
    }

    fn open(
        &self,
        port: &str,
        baud: u32,
        timeout: std::time::Duration,
    ) -> io::Result<Box<dyn SerialLink>> {
        let settings = PortSettings {
            timeout,
            rts_delay: None,
        };
        SerialPortLink::open_with_baud(port, baud, settings)
            .map(|link| Box::new(link) as Box<dyn SerialLink>)
            .map_err(|error| io::Error::other(error.to_string()))
    }
}

/// Listen on one port and baud rate until a fix sentence arrives (`NMEAGps.FindPort`). Returns
/// the sentences read so far, so the listener can replay them (the date comes from an RMC).
fn probe(
    link: &mut dyn SerialLink,
    session: &Session<'_>,
) -> Result<Option<Vec<String>>, GnssError> {
    let deadline = Instant::now() + session.env.options.probe_wait;
    let mut junk = 0;
    let mut lines = Vec::new();
    loop {
        session.check()?;
        match link.read_line() {
            Ok(line) => match parse_sentence(&line) {
                Ok(Sentence::Gga(_) | Sentence::Gns(_)) => {
                    lines.push(line);
                    return Ok(Some(lines));
                }
                Ok(_) => lines.push(line),
                Err(NmeaError::Unsupported(_)) => {}
                Err(_) => {
                    junk += 1;
                    if junk >= JUNK_LIMIT {
                        return Ok(None);
                    }
                }
            },
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                junk += 1;
                if junk >= JUNK_LIMIT {
                    return Ok(None);
                }
            }
            Err(_) => return Ok(None),
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
    }
}

type Found = (Box<dyn SerialLink>, String, u32, Vec<String>);

/// Search ports and baud rates, baud-major as NINA does.
fn discover(
    port: Option<&str>,
    baud: Option<u32>,
    session: &Session<'_>,
) -> Result<Found, GnssError> {
    let ports = match port {
        Some(port) => vec![port.to_owned()],
        None => session.env.opener.ports(),
    };
    if ports.is_empty() {
        return Err(GnssError::NotFound("no serial ports are available".into()));
    }
    let bauds: Vec<u32> = baud.map_or_else(|| BAUD_RATES.to_vec(), |b| vec![b]);
    let mut last_open_error = None;
    let mut opened_any = false;
    for &rate in &bauds {
        for name in &ports {
            session.check()?;
            let mut link =
                match session
                    .env
                    .opener
                    .open(name, rate, session.env.options.read_timeout)
                {
                    Ok(link) => link,
                    Err(error) => {
                        tracing::debug!(port = %name, rate, %error, "cannot open serial port");
                        last_open_error = Some(format!("{name}: {error}"));
                        continue;
                    }
                };
            opened_any = true;
            tracing::debug!(port = %name, rate, "listening for NMEA");
            if let Some(lines) = probe(link.as_mut(), session)? {
                return Ok((link, name.clone(), rate, lines));
            }
        }
    }
    if !opened_any && let Some(error) = last_open_error {
        return Err(GnssError::Connect(error));
    }
    Err(GnssError::NotFound(format!(
        "no NMEA fix sentence on {}",
        ports.join(", ")
    )))
}

/// Connect and deliver fixes until the link fails, no fix sentence arrives for the sentence
/// wait, or a stop is requested.
pub(crate) fn run(
    port: Option<&str>,
    baud: Option<u32>,
    session: &mut Session<'_>,
) -> Result<(), GnssError> {
    let (mut link, name, rate, replay) = discover(port, baud, session)?;
    (session.emit)(GnssEvent::Connected(format!("{name} at {rate} baud")));
    let mut accumulator = NmeaAccumulator::new();
    let wait = session.env.options.sentence_wait;
    let mut last_fix_sentence = Instant::now();
    let mut pending: std::collections::VecDeque<String> = replay.into();
    loop {
        session.check()?;
        let line = match pending.pop_front() {
            Some(line) => Ok(line),
            None => link.read_line(),
        };
        match line {
            Ok(line) => {
                let received_at = (session.env.now)();
                match accumulator.push_line(&line, received_at) {
                    Ok(Outcome::Fix(fix)) => {
                        last_fix_sentence = Instant::now();
                        (session.emit)(GnssEvent::Fix(fix));
                    }
                    Ok(Outcome::NoFix(reason)) => {
                        last_fix_sentence = Instant::now();
                        (session.emit)(GnssEvent::NoFix(describe(&reason)));
                    }
                    Ok(Outcome::Ignored) => {}
                    Err(error) => tracing::debug!(%error, "NMEA line skipped"),
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::InvalidData
                ) => {}
            Err(error) => return Err(GnssError::Io(error.to_string())),
        }
        if last_fix_sentence.elapsed() > wait {
            return Err(GnssError::NoFix(format!(
                "no GGA or GNS sentence for {} s",
                wait.as_secs_f64()
            )));
        }
    }
}

fn describe(reason: &NoFix) -> String {
    reason.describe().to_owned()
}
