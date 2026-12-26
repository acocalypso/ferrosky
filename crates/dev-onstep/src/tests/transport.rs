// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/OnStepXTransportTest.cs

//! The transport on a port in memory.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, ErrorKind};
use parking_lot::Mutex;

use crate::error::CommandError;
use crate::port::{Port, PortReader, PortWriter};
use crate::transport::{Reply, Transport};

#[derive(Default)]
struct Line {
    written: Vec<String>,
    incoming: VecDeque<u8>,
    /// Queued when the next command is written.
    replies: VecDeque<&'static str>,
    unwritable: Option<&'static str>,
}

#[derive(Clone, Default)]
struct Wire(Arc<Mutex<Line>>);

impl PortReader for Wire {
    fn read_byte(&mut self, _timeout: Duration) -> io::Result<Option<u8>> {
        Ok(self.0.lock().incoming.pop_front())
    }

    fn discard(&mut self) -> io::Result<()> {
        self.0.lock().incoming.clear();
        Ok(())
    }
}

impl PortWriter for Wire {
    fn write_command(&mut self, command: &[u8]) -> io::Result<()> {
        let mut line = self.0.lock();
        let command = String::from_utf8_lossy(command).into_owned();
        if line.unwritable == Some(command.as_str()) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        line.written.push(command);
        let reply = line.replies.pop_front().unwrap_or_default();
        line.incoming.extend(reply.bytes());
        Ok(())
    }
}

fn transport(replies: &[&'static str]) -> (Wire, Transport) {
    let wire = Wire::default();
    wire.0.lock().replies.extend(replies);
    let port = Port {
        name: "test".into(),
        reader: Box::new(wire.clone()),
        writer: Box::new(wire.clone()),
        character_time: Duration::from_millis(1),
        inter_byte_timeout: Duration::from_millis(5),
    };
    (wire, Transport::new(port, Duration::from_millis(5)))
}

fn written(wire: &Wire) -> Vec<String> {
    wire.0.lock().written.clone()
}

fn reply(text: &str, terminated: bool) -> Reply {
    Reply {
        text: text.into(),
        terminated,
    }
}

#[test]
fn text_replies() {
    let (wire, transport) = transport(&["On-Step#", "0", ""]);
    // A late reply to the command before.
    wire.0.lock().incoming.extend(b"06:00:00#");
    let read = |command| transport.send_for_string(command).unwrap();
    assert_eq!(read(":GVP#"), reply("On-Step", true));
    assert_eq!(read(":GX#"), reply("0", false));
    assert_eq!(read(":GR#"), reply("", false));
}

#[test]
fn an_overlong_reply_is_cut_off() {
    let (wire, transport) = transport(&[]);
    let long: String = "x".repeat(200);
    wire.0
        .lock()
        .replies
        .push_back(Box::leak(long.into_boxed_str()));
    let cut = transport.send_for_string(":GU#").unwrap();
    assert_eq!((cut.text.len(), cut.terminated), (64, false));
}

#[test]
fn character_replies() {
    let (wire, transport) = transport(&["1rest#", ""]);
    assert_eq!(transport.send_for_char(":Te#", None).unwrap(), Some('1'));
    assert!(wire.0.lock().incoming.is_empty());
    assert_eq!(transport.send_for_char(":Te#", None).unwrap(), None);
}

#[test]
fn the_reason_is_asked_after_a_refusal_only() {
    let (wire, transport) = transport(&["1", "", "0", "09#", "", "17#"]);
    let ask = || transport.send_for_char_with_error(":hR#", None).unwrap();
    assert_eq!(ask(), (Some('1'), None));
    assert_eq!(ask(), (None, None));
    assert_eq!(ask(), (Some('0'), Some(CommandError::PARKED)));
    let error = transport.send_blind_then_error(":hC#", None).unwrap();
    assert_eq!(error, Some(CommandError(17)));
    assert_eq!(
        written(&wire),
        [":hR#", ":hR#", ":hR#", ":GE#", ":hC#", ":GE#"]
    );
}

#[test]
fn an_unwritable_question_leaves_the_reason_unknown() {
    let (wire, transport) = transport(&["0", ""]);
    wire.0.lock().unwritable = Some(":GE#");
    let refused = transport.send_for_char_with_error(":hP#", None).unwrap();
    assert_eq!(refused, (Some('0'), None));
    assert_eq!(transport.send_blind_then_error(":hC#", None).unwrap(), None);
}

#[test]
fn a_write_timeout_fails_the_command_not_the_port() {
    let (wire, transport) = transport(&["1"]);
    wire.0.lock().unwritable = Some("\u{6}");
    let error = transport.send_for_char("\u{6}", None).unwrap_err();
    assert!(error.to_string().contains("<ACK>"), "{error}");
    assert_eq!(DeviceError::from(error).kind, ErrorKind::Timeout);
    assert_eq!(transport.send_for_char(":Te#", None).unwrap(), Some('1'));
}

#[test]
fn a_pulse_is_on_the_line_after_its_characters() {
    let (wire, transport) = transport(&[]);
    let start = Instant::now();
    let first = transport.send_blind_now(":Mgn0100#").unwrap();
    assert!(first >= start + Duration::from_millis(9));
    // Behind the first one.
    let second = transport.send_blind_now(":Mge0100#").unwrap();
    assert!(second >= first + Duration::from_millis(9));
    wire.0.lock().unwritable = Some(":Q#");
    assert!(transport.send_stop(":Q#").is_err());
    let third = transport.send_blind_now(":Mgn0100#").unwrap();
    assert!(third < Instant::now() + Duration::from_millis(28));
}
