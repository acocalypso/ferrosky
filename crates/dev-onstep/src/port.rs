// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/IOnStepXPort.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXSerialPort.cs

//! The byte stream to a controller, split so that a stop can be written while a reply is read.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use serialport::SerialPort;

/// The TCP port of the controller's command channel.
pub const DEFAULT_TCP_PORT: u16 = 9999;

/// `OnStepX`'s default rate on its serial ports.
const BAUD_RATE: u32 = 9600;
/// A stalled process must not fail a write of a few characters.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Pause between two looks at the serial input buffer.
const SERIAL_POLL: Duration = Duration::from_millis(2);

/// The receiving half of a connection.
pub(crate) trait PortReader: Send {
    /// The next byte, or `None` when none arrived within `timeout`.
    fn read_byte(&mut self, timeout: Duration) -> io::Result<Option<u8>>;
    /// Drop everything received so far.
    fn discard(&mut self) -> io::Result<()>;
}

/// The sending half of a connection.
pub(crate) trait PortWriter: Send {
    /// Write a whole command; returns once it is queued.
    fn write_command(&mut self, command: &[u8]) -> io::Result<()>;
}

/// An open connection.
pub(crate) struct Port {
    pub(crate) name: String,
    pub(crate) reader: Box<dyn PortReader>,
    pub(crate) writer: Box<dyn PortWriter>,
    /// How long one character takes on the line.
    pub(crate) character_time: Duration,
    /// Longest pause within a reply.
    pub(crate) inter_byte_timeout: Duration,
}

/// Where a controller is connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// A serial port (`COM5`, `/dev/ttyUSB0`), 9600 baud 8N1.
    Serial(String),
    /// The command channel over Wi-Fi or Ethernet.
    Tcp {
        /// Host name or IP address, IPv6 without brackets.
        host: String,
        /// TCP port.
        port: u16,
    },
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Serial(path) => f.write_str(path),
            Self::Tcp { host, port } if host.contains(':') => write!(f, "[{host}]:{port}"),
            Self::Tcp { host, port } => write!(f, "{host}:{port}"),
        }
    }
}

impl Address {
    /// Open the connection. Blocks.
    pub(crate) fn open(&self) -> DeviceResult<Port> {
        match self {
            Self::Serial(path) => open_serial(path),
            Self::Tcp { host, port } => open_tcp(host, *port),
        }
    }
}

fn open_serial(path: &str) -> DeviceResult<Port> {
    let failed = |error: serialport::Error| {
        let kind = match error.kind() {
            serialport::ErrorKind::NoDevice => ErrorKind::NotFound,
            _ => ErrorKind::Io,
        };
        DeviceError::new(kind, format!("cannot open serial port {path}: {error}"))
    };
    let mut writer = serialport::new(path, BAUD_RATE)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        // The auto-reset circuit of an ESP32 board resets the controller while RTS is set and DTR
        // is not. DTR first, then RTS, and neither is touched again.
        .dtr_on_open(true)
        .timeout(WRITE_TIMEOUT)
        .open()
        .map_err(failed)?;
    if let Err(error) = writer.write_request_to_send(true) {
        tracing::debug!(port = path, %error, "cannot raise RTS");
    }
    let reader = writer.try_clone().map_err(failed)?;
    Ok(Port {
        name: path.to_owned(),
        reader: Box::new(SerialReader {
            port: reader,
            pending: VecDeque::new(),
        }),
        writer: Box::new(SerialWriter(writer)),
        // Start, eight data bits and one stop bit.
        character_time: Duration::from_secs(10) / BAUD_RATE,
        inter_byte_timeout: Duration::from_millis(100),
    })
}

struct SerialReader {
    port: Box<dyn SerialPort>,
    pending: VecDeque<u8>,
}

impl PortReader for SerialReader {
    fn read_byte(&mut self, timeout: Duration) -> io::Result<Option<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(byte) = self.pending.pop_front() {
                return Ok(Some(byte));
            }
            // Never wait inside the read: Windows runs one operation at a time on a port, so a
            // waiting read would hold up a stop written meanwhile.
            let waiting = self.port.bytes_to_read().map_err(io::Error::from)?;
            if waiting > 0 {
                let mut buffer = [0_u8; 64];
                let wanted = usize::try_from(waiting).map_or(buffer.len(), |n| n.min(buffer.len()));
                let read = self.port.read(&mut buffer[..wanted])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.pending.extend(&buffer[..read]);
            } else if Instant::now() >= deadline {
                return Ok(None);
            } else {
                std::thread::sleep(SERIAL_POLL);
            }
        }
    }

    fn discard(&mut self) -> io::Result<()> {
        self.pending.clear();
        self.port
            .clear(serialport::ClearBuffer::Input)
            .map_err(io::Error::from)
    }
}

struct SerialWriter(Box<dyn SerialPort>);

impl PortWriter for SerialWriter {
    fn write_command(&mut self, command: &[u8]) -> io::Result<()> {
        self.0.write_all(command)
    }
}

fn open_tcp(host: &str, port: u16) -> DeviceResult<Port> {
    let name = Address::Tcp {
        host: host.to_owned(),
        port,
    }
    .to_string();
    let failed = |kind, error: &io::Error| {
        DeviceError::new(kind, format!("cannot connect to {name}: {error}"))
    };
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| failed(ErrorKind::NotFound, &error))?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    for address in addresses {
        match TcpStream::connect_timeout(&address, TCP_CONNECT_TIMEOUT) {
            Ok(stream) => {
                return tcp_port(stream, name.clone())
                    .map_err(|error| failed(ErrorKind::Io, &error));
            }
            Err(error) => last = error,
        }
    }
    Err(failed(ErrorKind::Io, &last))
}

fn tcp_port(stream: TcpStream, name: String) -> io::Result<Port> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let mut receiver = stream.try_clone()?;
    let writer = stream.try_clone()?;
    let (tx, rx) = mpsc::channel();
    // Ends when the connection does; dropping the reader shuts the connection down.
    std::thread::Builder::new()
        .name("onstep-tcp".into())
        .spawn(move || {
            let mut buffer = [0_u8; 256];
            loop {
                let received = match receiver.read(&mut buffer) {
                    Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(n) => Ok(buffer[..n].to_vec()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => Err(error),
                };
                let ended = received.is_err();
                if tx.send(received).is_err() || ended {
                    return;
                }
            }
        })?;
    Ok(Port {
        name,
        reader: Box::new(TcpReader {
            received: rx,
            pending: VecDeque::new(),
            stream,
        }),
        writer: Box::new(TcpWriter(writer)),
        character_time: Duration::ZERO,
        // Wi-Fi may deliver a reply in pieces.
        inter_byte_timeout: Duration::from_millis(300),
    })
}

struct TcpReader {
    received: mpsc::Receiver<io::Result<Vec<u8>>>,
    pending: VecDeque<u8>,
    stream: TcpStream,
}

impl PortReader for TcpReader {
    fn read_byte(&mut self, timeout: Duration) -> io::Result<Option<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(byte) = self.pending.pop_front() {
                return Ok(Some(byte));
            }
            match self
                .received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(bytes) => self.pending.extend(bytes?),
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
    }

    fn discard(&mut self) -> io::Result<()> {
        self.pending.clear();
        loop {
            match self.received.try_recv() {
                Ok(bytes) => drop(bytes?),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
    }
}

impl Drop for TcpReader {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

struct TcpWriter(TcpStream);

impl PortWriter for TcpWriter {
    fn write_command(&mut self, command: &[u8]) -> io::Result<()> {
        self.0.write_all(command)
    }
}
