// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXTransport.cs

//! One command and its reply at a time, with a way past for stops and guide pulses.
//!
//! Every command starts from an empty input buffer. After a command that stayed without a
//! (complete) reply, the next one first asks for the product name or version and reads until that
//! comes back: replies come in order, so a late reply cannot be taken for a later command's.

use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::error::{CommandError, OnStepError};
use crate::port::{Port, PortReader, PortWriter};

/// Wait for the first byte of a reply. Controllers answer within 25 ms.
pub(crate) const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(1);
/// A longer reply is cut off.
const MAX_REPLY: usize = 64;
/// The rest of a longer reply to a one-character read is read away until `#` or this long
/// without a byte.
const DRAIN_QUIET: Duration = Duration::from_millis(20);
/// Slower writes are logged: the process was stalled, not the line.
const SLOW_WRITE: Duration = Duration::from_millis(250);
/// Late replies read away at most while finding the place again.
const MAX_LATE_REPLIES: usize = 8;

/// A reply up to `#`, without it. Not terminated: empty is a timeout, `0` the answer to an
/// unknown command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) text: String,
    pub(crate) terminated: bool,
}

struct ReadSide {
    reader: Box<dyn PortReader>,
    /// The last command got no complete reply, so one may still come.
    unanswered: bool,
    /// Which of the two questions finds the place next; alternating keeps their answers apart.
    second_question: bool,
}

struct WriteSide {
    writer: Box<dyn PortWriter>,
    /// When the last byte written so far is on the line.
    line_free_at: Option<Instant>,
}

pub(crate) struct Transport {
    name: String,
    first_byte_timeout: Duration,
    inter_byte_timeout: Duration,
    character_time: Duration,
    /// Held for a command and its reply.
    read: Mutex<ReadSide>,
    /// Held from a command to the `:GE#` after it, so that no pulse overwrites the error first.
    /// Stops do not wait for it.
    error_pending: Mutex<()>,
    /// Held only while one command is written. Always the innermost lock.
    write: Mutex<WriteSide>,
    /// Stops sent so far; changed only while `write` is held.
    stops: AtomicU64,
    /// Product name and version.
    identity: OnceLock<[String; 2]>,
}

impl Transport {
    pub(crate) fn new(port: Port, first_byte_timeout: Duration) -> Self {
        Self {
            name: port.name,
            first_byte_timeout,
            inter_byte_timeout: port.inter_byte_timeout,
            character_time: port.character_time,
            read: Mutex::new(ReadSide {
                reader: port.reader,
                unanswered: false,
                second_question: false,
            }),
            error_pending: Mutex::new(()),
            write: Mutex::new(WriteSide {
                writer: port.writer,
                line_free_at: None,
            }),
            stops: AtomicU64::new(0),
            identity: OnceLock::new(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Stops sent so far. A motion command given this number is not sent after a later stop.
    pub(crate) fn stops(&self) -> u64 {
        self.stops.load(Ordering::Acquire)
    }

    /// The replies to `:GVP#` and `:GVN#`, for finding the place after a missing reply.
    pub(crate) fn set_identity(&self, product: &str, version: &str) {
        if !product.is_empty() && !version.is_empty() {
            let _ = self.identity.set([product.to_owned(), version.to_owned()]);
        }
    }

    /// A command without a reply. `motion` is the number of stops the motion may follow.
    pub(crate) fn send_blind(&self, command: &str, motion: Option<u64>) -> Result<(), OnStepError> {
        let mut side = self.read.lock();
        self.start(&mut side, command, motion)?;
        tracing::trace!(command, "OnStep");
        Ok(())
    }

    /// A command without a reply, written at once even while another command waits for its reply.
    /// Returns when its last character is on the line: the controller acts on it from then on.
    pub(crate) fn send_blind_now(&self, command: &str) -> Result<Instant, OnStepError> {
        let _error = self.error_pending.lock();
        self.write(command, None)
    }

    /// A stop: it waits for nothing but a command being written.
    pub(crate) fn send_stop(&self, command: &str) -> Result<(), OnStepError> {
        let mut side = self.write.lock();
        self.stops.fetch_add(1, Ordering::AcqRel);
        self.write_locked(&mut side, command)?;
        tracing::debug!(command, "OnStep stop");
        Ok(())
    }

    /// A command answered with one character; `None` without an answer.
    pub(crate) fn send_for_char(
        &self,
        command: &str,
        motion: Option<u64>,
    ) -> Result<Option<char>, OnStepError> {
        let mut side = self.read.lock();
        self.start(&mut side, command, motion)?;
        self.read_char(&mut side, command)
    }

    /// A command answered with `1` or `0`; on `0` the controller's reason is read right after.
    pub(crate) fn send_for_char_with_error(
        &self,
        command: &str,
        motion: Option<u64>,
    ) -> Result<(Option<char>, Option<CommandError>), OnStepError> {
        let mut side = self.read.lock();
        let _error = self.error_pending.lock();
        self.start(&mut side, command, motion)?;
        let reply = self.read_char(&mut side, command)?;
        let error = if reply == Some('0') {
            self.read_last_error(&mut side)?
        } else {
            None
        };
        Ok((reply, error))
    }

    /// A command without a reply that still records an error, read right after it; `None` when
    /// the error is unreadable.
    pub(crate) fn send_blind_then_error(
        &self,
        command: &str,
        motion: Option<u64>,
    ) -> Result<Option<CommandError>, OnStepError> {
        let mut side = self.read.lock();
        let _error = self.error_pending.lock();
        self.start(&mut side, command, motion)?;
        self.read_last_error(&mut side)
    }

    /// A command answered with text up to `#`.
    pub(crate) fn send_for_string(&self, command: &str) -> Result<Reply, OnStepError> {
        let mut side = self.read.lock();
        self.start(&mut side, command, None)?;
        let reply = self.read_text(&mut side)?;
        tracing::trace!(command, reply = reply.text, "OnStep");
        Ok(reply)
    }

    fn start(
        &self,
        side: &mut ReadSide,
        command: &str,
        motion: Option<u64>,
    ) -> Result<(), OnStepError> {
        if side.unanswered {
            self.find_place(side)?;
        }
        side.reader.discard().map_err(|error| self.lost(error))?;
        self.write(command, motion)?;
        Ok(())
    }

    /// Read late replies away until the answer to a question of our own.
    fn find_place(&self, side: &mut ReadSide) -> Result<(), OnStepError> {
        let Some([product, version]) = self.identity.get() else {
            side.unanswered = false;
            return Ok(());
        };
        let (question, answer) = if side.second_question {
            (":GVN#", version)
        } else {
            (":GVP#", product)
        };
        side.second_question = !side.second_question;
        side.reader.discard().map_err(|error| self.lost(error))?;
        self.write(question, None)?;
        for _ in 0..MAX_LATE_REPLIES {
            let reply = self.read_text(side)?;
            // A late bare "1" or "0" has no '#' and sits in front of the answer.
            if reply.terminated && reply.text.ends_with(answer.as_str()) {
                side.unanswered = false;
                return Ok(());
            }
            if !reply.terminated && reply.text.is_empty() {
                break;
            }
            tracing::debug!(reply = reply.text, "OnStep: late reply dropped");
        }
        side.unanswered = true;
        Err(OnStepError::NoReply(question.to_owned()))
    }

    fn write(&self, command: &str, motion: Option<u64>) -> Result<Instant, OnStepError> {
        let mut side = self.write.lock();
        if motion.is_some_and(|stops| stops != self.stops()) {
            return Err(OnStepError::Stopped(printable(command)));
        }
        self.write_locked(&mut side, command)
    }

    fn write_locked(&self, side: &mut WriteSide, command: &str) -> Result<Instant, OnStepError> {
        let started = Instant::now();
        if let Err(error) = side.writer.write_command(command.as_bytes()) {
            return Err(match error.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                    OnStepError::WriteTimeout(printable(command))
                }
                _ => self.lost(error),
            });
        }
        let now = Instant::now();
        let took = now.saturating_duration_since(started);
        if took > SLOW_WRITE {
            tracing::warn!(command, ?took, "OnStep: slow write");
        }
        let start = side.line_free_at.map_or(now, |free| free.max(now));
        let characters = u32::try_from(command.len()).unwrap_or(u32::MAX);
        let on_line = start + self.character_time * characters;
        side.line_free_at = Some(on_line);
        Ok(on_line)
    }

    fn read_char(&self, side: &mut ReadSide, command: &str) -> Result<Option<char>, OnStepError> {
        let first = self.read_byte(side, self.first_byte_timeout)?;
        side.unanswered = first.is_none();
        if first.is_some_and(|byte| byte != b'#') {
            for _ in 0..MAX_REPLY {
                if matches!(self.read_byte(side, DRAIN_QUIET)?, None | Some(b'#')) {
                    break;
                }
            }
        }
        let reply = first.map(char::from);
        tracing::trace!(command, ?reply, "OnStep");
        Ok(reply)
    }

    /// `:GE#` without clearing the input first: the reply before it is already read. A question
    /// that cannot be written leaves the reason unknown; the command before it already went out.
    fn read_last_error(&self, side: &mut ReadSide) -> Result<Option<CommandError>, OnStepError> {
        match self.write(":GE#", None) {
            Ok(_) => {}
            Err(OnStepError::WriteTimeout(_)) => {
                tracing::warn!("OnStep: the reason for the last command could not be asked");
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        let reply = self.read_text(side)?;
        let digits = reply.terminated && reply.text.bytes().all(|byte| byte.is_ascii_digit());
        Ok(digits
            .then(|| reply.text.parse().ok().map(CommandError))
            .flatten())
    }

    fn read_text(&self, side: &mut ReadSide) -> Result<Reply, OnStepError> {
        let mut text = String::new();
        let mut timeout = self.first_byte_timeout;
        let mut terminated = false;
        for _ in 0..MAX_REPLY {
            match self.read_byte(side, timeout)? {
                None => break,
                Some(b'#') => {
                    terminated = true;
                    break;
                }
                Some(byte) => text.push(char::from(byte)),
            }
            timeout = self.inter_byte_timeout;
        }
        side.unanswered = !terminated;
        Ok(Reply { text, terminated })
    }

    fn read_byte(&self, side: &mut ReadSide, timeout: Duration) -> Result<Option<u8>, OnStepError> {
        side.reader
            .read_byte(timeout)
            .map_err(|error| self.lost(error))
    }

    fn lost(&self, source: io::Error) -> OnStepError {
        OnStepError::Port {
            port: self.name.clone(),
            source,
        }
    }
}

/// A command for a message, control characters spelled out.
fn printable(command: &str) -> String {
    command.replace('\u{6}', "<ACK>")
}
