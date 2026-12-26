// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Core/Utility/SerialCommunication/SerialSdk.cs

//! Line-oriented serial transport and the command/response exchange of the serial SDKs.
//!
//! Every call blocks; drivers run it on their [`ferrosky_equipment::DeviceThread`].

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

/// Number of extra reads after an empty line or a read timeout (`SerialSdk` retries).
const READ_RETRIES: u32 = 2;
/// Longest accepted response line; longer input is treated as garbage.
const MAX_LINE: usize = 256;

/// A blocking, line-oriented serial connection.
pub trait SerialLink: Send {
    /// Write the whole buffer.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Read up to and excluding `delimiter`. A read timeout is `io::ErrorKind::TimedOut`.
    fn read_until(&mut self, delimiter: u8) -> io::Result<String>;
    /// Read one line up to and excluding `\n`.
    fn read_line(&mut self) -> io::Result<String> {
        self.read_until(b'\n')
    }
    /// Take whatever input has arrived, without waiting. Fails when the port is gone.
    fn read_available(&mut self) -> io::Result<Vec<u8>>;
    /// Drop unread input.
    fn discard_input(&mut self) -> io::Result<()>;
    /// Set the RTS line.
    fn set_rts(&mut self, _level: bool) -> io::Result<()> {
        Ok(())
    }
}

/// Port parameters of a flat panel family (9600 8N1 without flow control).
#[derive(Clone, Copy, Debug)]
pub struct PortSettings {
    /// Read and write timeout.
    pub timeout: Duration,
    /// Wait after opening before RTS is cleared (Alnitak needs 2 s), if any.
    pub rts_delay: Option<Duration>,
}

/// A real serial port.
pub struct SerialPortLink {
    port: Box<dyn serialport::SerialPort>,
    pending: Vec<u8>,
}

impl SerialPortLink {
    /// Open `path` with `settings`. Blocks for `settings.rts_delay`.
    pub fn open(path: &str, settings: PortSettings) -> DeviceResult<Self> {
        Self::open_with_baud(path, 9600, settings)
    }

    /// Open `path` at `baud` (8N1, no flow control) with `settings`. Blocks for
    /// `settings.rts_delay`.
    pub fn open_with_baud(path: &str, baud: u32, settings: PortSettings) -> DeviceResult<Self> {
        let port = serialport::new(path, baud)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .dtr_on_open(false)
            .timeout(settings.timeout)
            .open()
            .map_err(|error| {
                let kind = match error.kind() {
                    serialport::ErrorKind::NoDevice => ErrorKind::NotFound,
                    _ => ErrorKind::Io,
                };
                DeviceError::new(kind, format!("cannot open serial port {path}: {error}"))
            })?;
        let mut link = Self {
            port,
            pending: Vec::new(),
        };
        if let Some(delay) = settings.rts_delay {
            // The device ignores RTS until it has been open for a while.
            std::thread::sleep(delay);
            link.set_rts(false)?;
        }
        Ok(link)
    }
}

impl SerialLink for SerialPortLink {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.port.write_all(data)?;
        self.port.flush()
    }

    fn read_until(&mut self, delimiter: u8) -> io::Result<String> {
        // Bytes trickling in without a delimiter must not keep the call alive for ever.
        let deadline = Instant::now() + self.port.timeout();
        loop {
            if let Some(end) = self.pending.iter().position(|&b| b == delimiter) {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line[..end]).into_owned());
            }
            if self.pending.len() > MAX_LINE {
                self.pending.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "response line too long",
                ));
            }
            if Instant::now() > deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no delimiter"));
            }
            let mut buf = [0u8; 64];
            let n = self.port.read(&mut buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no data from serial port",
                ));
            }
            self.pending.extend_from_slice(&buf[..n]);
        }
    }

    fn read_available(&mut self) -> io::Result<Vec<u8>> {
        let waiting = self.port.bytes_to_read().map_err(io::Error::from)?;
        let mut data = std::mem::take(&mut self.pending);
        if waiting > 0 {
            let mut buf = [0u8; 256];
            let n = self.port.read(&mut buf)?;
            data.extend_from_slice(&buf[..n]);
        }
        Ok(data)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.pending.clear();
        self.port
            .clear(serialport::ClearBuffer::Input)
            .map_err(io::Error::from)
    }

    fn set_rts(&mut self, level: bool) -> io::Result<()> {
        self.port
            .write_request_to_send(level)
            .map_err(io::Error::from)
    }
}

fn lost(command: &str, error: &io::Error) -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        format!(
            "serial port closed while sending {}: {error}",
            command.trim_end()
        ),
    )
}

/// Send `command` and read its one-line response (`SerialSdk.SendCommand`).
///
/// A write timeout is ignored because the command may still have arrived. Empty lines and
/// read timeouts are retried twice; the last timeout discards pending input and fails with
/// `Timeout`. Any other I/O error means the port is gone (`Disconnected`). The returned line
/// has trailing `\r` and `\n` removed.
pub fn transact(link: &mut dyn SerialLink, command: &str) -> DeviceResult<String> {
    if let Err(error) = link.write_all(command.as_bytes()) {
        if error.kind() != io::ErrorKind::TimedOut {
            return Err(lost(command, &error));
        }
        tracing::debug!(command = command.trim_end(), "serial write timed out");
    }
    let mut result = String::new();
    let mut retries = READ_RETRIES;
    loop {
        match link.read_line() {
            Ok(line) => line.trim_end_matches(['\r', '\n']).clone_into(&mut result),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                if retries == 0 {
                    if let Err(error) = link.discard_input() {
                        return Err(lost(command, &error));
                    }
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        format!("no response to {}", command.trim_end()),
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
            Err(error) => return Err(lost(command, &error)),
        }
        if !result.is_empty() || retries == 0 {
            return Ok(result);
        }
        retries -= 1;
    }
}

/// Error for a response that does not match the command (`InvalidDeviceResponseException`).
#[must_use]
pub fn invalid_response(command: &str, response: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!(
            "invalid response from flat device: command {} returned {response:?}",
            command.trim_end()
        ),
    )
}

#[cfg(test)]
pub(crate) mod fake {
    //! A scripted serial port that replays protocol transcripts.

    use std::collections::VecDeque;
    use std::io;
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::SerialLink;

    /// One scripted reply line, or a read timeout.
    #[derive(Clone, Debug)]
    pub(crate) enum Reply {
        Line(&'static str),
        Timeout,
        Gone,
    }

    #[derive(Default)]
    struct State {
        script: VecDeque<(&'static str, Vec<Reply>)>,
        replies: VecDeque<Reply>,
        writes: Vec<String>,
        discarded: usize,
    }

    /// Scripted link; clones share the transcript.
    #[derive(Clone, Default)]
    pub(crate) struct ScriptLink(Arc<Mutex<State>>);

    impl ScriptLink {
        /// Expect `command` next and answer with `replies`.
        pub(crate) fn expect(&self, command: &'static str, replies: &[Reply]) -> &Self {
            self.0.lock().script.push_back((command, replies.to_vec()));
            self
        }

        /// Shorthand for one reply line.
        pub(crate) fn reply(&self, command: &'static str, line: &'static str) -> &Self {
            self.expect(command, &[Reply::Line(line)])
        }

        pub(crate) fn writes(&self) -> Vec<String> {
            self.0.lock().writes.clone()
        }

        pub(crate) fn discarded(&self) -> usize {
            self.0.lock().discarded
        }

        /// Whether the whole script was consumed.
        pub(crate) fn finished(&self) -> bool {
            let state = self.0.lock();
            state.script.is_empty() && state.replies.is_empty()
        }
    }

    impl SerialLink for ScriptLink {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            let mut state = self.0.lock();
            let text = String::from_utf8_lossy(data).into_owned();
            state.writes.push(text.clone());
            let (expected, replies) = state.script.pop_front().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, format!("unexpected {text:?}"))
            })?;
            assert_eq!(text, expected, "unexpected command");
            state.replies = replies.into();
            Ok(())
        }

        fn read_until(&mut self, _delimiter: u8) -> io::Result<String> {
            match self.0.lock().replies.pop_front() {
                Some(Reply::Line(line)) => Ok(line.to_owned()),
                Some(Reply::Gone) => Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged")),
                Some(Reply::Timeout) | None => {
                    Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"))
                }
            }
        }

        fn read_available(&mut self) -> io::Result<Vec<u8>> {
            Ok(Vec::new())
        }

        fn discard_input(&mut self) -> io::Result<()> {
            let mut state = self.0.lock();
            state.discarded += 1;
            state.replies.clear();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Reply, ScriptLink};
    use super::*;

    #[test]
    fn retries_empty_lines_and_timeouts() {
        let link = ScriptLink::default();
        link.expect(
            ">SOOO\r",
            &[Reply::Timeout, Reply::Line(""), Reply::Line("*S99000\r")],
        );
        let mut port = link.clone();
        assert_eq!(transact(&mut port, ">SOOO\r").unwrap(), "*S99000");
        assert!(link.finished());
    }

    #[test]
    fn third_timeout_discards_input() {
        let link = ScriptLink::default();
        link.expect(">SOOO\r", &[Reply::Timeout, Reply::Timeout, Reply::Timeout]);
        let mut port = link.clone();
        let error = transact(&mut port, ">SOOO\r").unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert_eq!(link.discarded(), 1);
    }

    #[test]
    fn three_empty_lines_return_empty() {
        let link = ScriptLink::default();
        link.expect(
            ">SOOO\r",
            &[Reply::Line(""), Reply::Line(""), Reply::Line("")],
        );
        let mut port = link.clone();
        assert_eq!(transact(&mut port, ">SOOO\r").unwrap(), "");
    }

    #[test]
    fn io_failure_is_a_lost_device() {
        let link = ScriptLink::default();
        link.expect(">SOOO\r", &[Reply::Gone]);
        let mut port = link.clone();
        let error = transact(&mut port, ">SOOO\r").unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
    }
}
