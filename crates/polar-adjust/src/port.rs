// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/SerialLink.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaTcpLink.cs

//! The byte stream to a controller, split so that a stop can be written while a reply is awaited.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use serialport::SerialPort;

use crate::adjuster::AdjusterKind;
use crate::oapa::DEFAULT_TCP_PORT;
use crate::{aapa, mlastro, websocket};

const BAUD_RATE: u32 = 115_200;
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Pause between two looks at the serial input buffer.
const SERIAL_POLL: Duration = Duration::from_millis(2);

/// The receiving half of a connection.
pub(crate) trait PortReader: Send {
    /// Append what arrives within `timeout` to `into`; nothing on a timeout.
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()>;
}

/// The sending half of a connection.
pub(crate) trait PortWriter: Send {
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
}

/// An open connection.
pub(crate) struct Port {
    pub(crate) reader: Box<dyn PortReader>,
    pub(crate) writer: Box<dyn PortWriter>,
}

/// Opens the connection, again after a dropout. Blocks.
pub(crate) type Opener = Arc<dyn Fn() -> DeviceResult<Port> + Send + Sync>;

/// What the DTR and RTS lines of a serial port do while it is open.
///
/// The reset circuit of an ESP32 board holds the controller in reset while RTS is on and DTR is
/// off. [`Raised`](Self::Raised) and [`Lowered`](Self::Lowered) never pass through that state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlLines {
    /// DTR off, RTS as the system leaves it.
    Untouched,
    /// Both on.
    Raised,
    /// Both off, so that opening the port does not restart the board.
    Lowered,
}

/// A control line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Dtr,
    Rts,
}

impl ControlLines {
    /// The value DTR gets while the port opens, and what is set after that, in this order.
    /// `opens_raised`: the system turns both lines on when it opens a port, as Unix does.
    fn sequence(self, opens_raised: bool) -> (bool, &'static [(Line, bool)]) {
        match self {
            Self::Untouched => (false, &[]),
            Self::Raised => (true, &[(Line::Rts, true)]),
            // DTR first would reset the board.
            Self::Lowered if opens_raised => (true, &[(Line::Rts, false), (Line::Dtr, false)]),
            Self::Lowered => (false, &[(Line::Rts, false)]),
        }
    }
}

/// Where a controller is connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// A serial port (`COM5`, `/dev/ttyUSB0`), 115200 baud 8N1.
    Serial(String),
    /// The command channel over Wi-Fi (OAPA, AAPA).
    Tcp {
        /// Host name or IP address, IPv6 without brackets.
        host: String,
        /// TCP port.
        port: u16,
    },
    /// The WebSocket of an `MLAstro` RPA.
    WebSocket {
        /// Host name or IP address, IPv6 without brackets.
        host: String,
        /// TCP port.
        port: u16,
        /// Path with its leading slash.
        path: String,
    },
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Serial(path) => f.write_str(path),
            Self::Tcp { host, port } if host.contains(':') => write!(f, "[{host}]:{port}"),
            Self::Tcp { host, port } => write!(f, "{host}:{port}"),
            Self::WebSocket { host, port, path } if host.contains(':') => {
                write!(f, "ws://[{host}]:{port}{path}")
            }
            Self::WebSocket { host, port, path } => write!(f, "ws://{host}:{port}{path}"),
        }
    }
}

impl Address {
    /// `host`, `host:port`, `[v6]` or `[v6]:port`; the default port is that of OAPA, 2323.
    pub fn parse_tcp(text: &str) -> DeviceResult<Self> {
        let (host, port) = split_host(text)?;
        Ok(Self::Tcp {
            host,
            port: port.unwrap_or(DEFAULT_TCP_PORT),
        })
    }

    /// The network address of a controller of `kind`, written as for
    /// [`parse_tcp`](Self::parse_tcp), with the default port of that controller. An empty text
    /// means the name an `MLAstro` RPA announces in the network, `MLAstroRPA.local`.
    pub fn parse_network(kind: AdjusterKind, text: &str) -> DeviceResult<Self> {
        match kind {
            AdjusterKind::AvalonUpa => Err(DeviceError::not_supported(
                "a network connection to the UPA",
            )),
            AdjusterKind::Oapa => Self::parse_tcp(text),
            AdjusterKind::Aapa => {
                let (host, port) = split_host(text)?;
                Ok(Self::Tcp {
                    host,
                    port: port.unwrap_or(aapa::DEFAULT_TCP_PORT),
                })
            }
            AdjusterKind::MlastroRpa => {
                let (host, port) = if text.trim().is_empty() {
                    (mlastro::DEFAULT_HOST.to_owned(), None)
                } else {
                    split_host(text)?
                };
                Ok(Self::WebSocket {
                    host,
                    port: port.unwrap_or(mlastro::DEFAULT_WS_PORT),
                    path: mlastro::DEFAULT_WS_PATH.to_owned(),
                })
            }
        }
    }

    pub(crate) fn opener(&self, lines: ControlLines) -> Opener {
        let address = self.clone();
        Arc::new(move || match &address {
            Self::Serial(path) => open_serial(path, lines),
            Self::Tcp { host, port } => open_tcp(host, *port, &address),
            Self::WebSocket { host, port, path } => websocket::open(host, *port, path, &address),
        })
    }
}

/// Host and port of `host`, `host:port`, `[v6]` or `[v6]:port`.
fn split_host(text: &str) -> DeviceResult<(String, Option<u16>)> {
    let text = text.trim();
    let invalid = || {
        DeviceError::invalid(format!(
            "'{text}' is not a valid address; expected host or host:port"
        ))
    };
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, port) = rest.split_once(']').ok_or_else(invalid)?;
        let port = match port {
            "" => None,
            port => Some(port.strip_prefix(':').ok_or_else(invalid)?),
        };
        (host, port)
    } else {
        text.split_once(':')
            .map_or((text, None), |(host, port)| (host, Some(port)))
    };
    let port = port
        .map(|port| {
            u16::from_str(port)
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(invalid)
        })
        .transpose()?;
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/') {
        return Err(invalid());
    }
    Ok((host.to_owned(), port))
}

fn open_serial(path: &str, lines: ControlLines) -> DeviceResult<Port> {
    let failed = |error: serialport::Error| {
        let kind = match error.kind() {
            serialport::ErrorKind::NoDevice => ErrorKind::NotFound,
            _ => ErrorKind::Io,
        };
        DeviceError::new(kind, format!("cannot open serial port {path}: {error}"))
    };
    let (dtr, then) = lines.sequence(cfg!(unix));
    let mut writer = serialport::new(path, BAUD_RATE)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .dtr_on_open(dtr)
        .timeout(WRITE_TIMEOUT)
        .open()
        .map_err(failed)?;
    for (line, on) in then {
        let set = match line {
            Line::Dtr => writer.write_data_terminal_ready(*on),
            Line::Rts => writer.write_request_to_send(*on),
        };
        if let Err(error) = set {
            tracing::debug!(port = path, ?line, on, %error, "cannot set a control line");
        }
    }
    let reader = writer.try_clone().map_err(failed)?;
    Ok(Port {
        reader: Box::new(SerialReader(reader)),
        writer: Box::new(StreamWriter(writer)),
    })
}

struct SerialReader(Box<dyn SerialPort>);

impl PortReader for SerialReader {
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            // Never wait inside the read: Windows runs one operation at a time on a port, so a
            // waiting read would hold up a stop written meanwhile.
            let waiting = self.0.bytes_to_read().map_err(io::Error::from)?;
            if waiting > 0 {
                let mut buffer = [0_u8; 256];
                let wanted = usize::try_from(waiting).map_or(buffer.len(), |n| n.min(buffer.len()));
                let read = self.0.read(&mut buffer[..wanted])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                into.extend_from_slice(&buffer[..read]);
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(SERIAL_POLL);
        }
    }
}

struct StreamWriter<W>(W);

impl<W: Write + Send> PortWriter for StreamWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.write_all(data)
    }
}

fn open_tcp(host: &str, port: u16, address: &Address) -> DeviceResult<Port> {
    let failed = |kind, error: &io::Error| {
        DeviceError::new(
            kind,
            format!("cannot reach the controller at {address}: {error}"),
        )
    };
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| failed(ErrorKind::NotFound, &error))?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    for candidate in addresses {
        match TcpStream::connect_timeout(&candidate, TCP_CONNECT_TIMEOUT).and_then(tcp_port) {
            Ok(port) => return Ok(port),
            Err(error) => last = error,
        }
    }
    Err(failed(ErrorKind::Io, &last))
}

fn tcp_port(stream: TcpStream) -> io::Result<Port> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let writer = stream.try_clone()?;
    Ok(Port {
        reader: Box::new(TcpReader(stream)),
        writer: Box::new(StreamWriter(writer)),
    })
}

struct TcpReader(TcpStream);

impl PortReader for TcpReader {
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()> {
        // Zero would mean no timeout at all.
        self.0
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        let mut buffer = [0_u8; 512];
        match self.0.read(&mut buffer) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                into.extend_from_slice(&buffer[..read]);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

impl Drop for TcpReader {
    fn drop(&mut self) {
        // The writer is a second handle to the same connection.
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    //! Ports of `OapaTcpLinkTest`.

    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn a_network_address_has_a_default_port() {
        let tcp = |host: &str, port| Address::Tcp {
            host: host.into(),
            port,
        };
        for (text, expected) in [
            ("192.168.1.50", tcp("192.168.1.50", 2323)),
            (" oapa.local:4000 ", tcp("oapa.local", 4000)),
            ("[fe80::1]:99", tcp("fe80::1", 99)),
        ] {
            assert_eq!(Address::parse_tcp(text).unwrap(), expected);
        }
    }

    #[test]
    fn each_controller_has_its_own_default_address() {
        let shown = |kind, text| Address::parse_network(kind, text).map(|to| to.to_string());
        assert_eq!(
            shown(AdjusterKind::Oapa, "10.0.0.7").unwrap(),
            "10.0.0.7:2323"
        );
        assert_eq!(
            shown(AdjusterKind::Aapa, "10.0.0.7").unwrap(),
            "10.0.0.7:23"
        );
        assert_eq!(
            shown(AdjusterKind::Aapa, "10.0.0.7:24").unwrap(),
            "10.0.0.7:24"
        );
        let rpa = AdjusterKind::MlastroRpa;
        assert_eq!(shown(rpa, " ").unwrap(), "ws://MLAstroRPA.local:80/ws");
        assert_eq!(shown(rpa, "10.0.0.7:81").unwrap(), "ws://10.0.0.7:81/ws");
        assert!(shown(AdjusterKind::Aapa, "").is_err());
        assert!(shown(AdjusterKind::AvalonUpa, "10.0.0.7").is_err());
    }

    /// The board is in reset while RTS is on and DTR is off.
    #[test]
    fn opening_a_port_never_resets_the_board() {
        for (lines, level) in [(ControlLines::Raised, true), (ControlLines::Lowered, false)] {
            for opens_raised in [true, false] {
                let (dtr_on_open, then) = lines.sequence(opens_raised);
                let (mut dtr, mut rts) = (dtr_on_open, opens_raised);
                assert!(dtr || !rts, "{lines:?}");
                for (line, on) in then {
                    match line {
                        Line::Dtr => dtr = *on,
                        Line::Rts => rts = *on,
                    }
                    assert!(dtr || !rts, "{lines:?}");
                }
                assert_eq!((dtr, rts), (level, level), "{lines:?}");
            }
        }
        assert_eq!(aapa::FAMILY.control_lines, ControlLines::Lowered);
        assert_eq!(crate::oapa::FAMILY.control_lines, ControlLines::Raised);
    }

    #[test]
    fn a_malformed_network_address_is_refused() {
        for text in [
            "",
            "   ",
            "192.168.1.50:",
            "192.168.1.50:abc",
            "192.168.1.50:70000",
            "192.168.1.50:0",
            ":2323",
        ] {
            let error = Address::parse_tcp(text).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidArgument, "{text}");
        }
    }

    #[test]
    fn the_network_link_carries_lines_and_reports_a_closed_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::Tcp {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        };
        let controller = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            stream.write_all(b"<Idle|MPos:0,0,0|>\nok\n").unwrap();
            line
        });
        let mut port = address.opener(ControlLines::Raised)().unwrap();
        let mut received = Vec::new();
        // Nothing arrives before a question, and a timeout is no error.
        port.reader
            .read(&mut received, Duration::from_millis(20))
            .unwrap();
        assert_eq!(received, [0; 0]);
        port.writer.write(b"?\n").unwrap();
        assert_eq!(controller.join().unwrap(), "?\n");
        let closed = loop {
            if let Err(error) = port.reader.read(&mut received, Duration::from_secs(5)) {
                break error;
            }
        };
        assert_eq!(received, b"<Idle|MPos:0,0,0|>\nok\n");
        assert_ne!(closed.kind(), io::ErrorKind::TimedOut);
    }
}
