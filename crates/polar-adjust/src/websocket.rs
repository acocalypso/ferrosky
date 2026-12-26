// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A WebSocket as a port of text lines: every message received is one line, everything written at
//! once is one message.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, HandshakeError, Message, WebSocket, client};

use crate::port::{Address, Port, PortReader, PortWriter};

const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// An ESP32 that has just started or lost a client refuses connections for a moment.
const CONNECT_WINDOW: Duration = Duration::from_secs(5);
const CONNECT_PAUSE: Duration = Duration::from_millis(700);
/// The configuration snapshot, the longest message, has a few KiB.
const MAX_MESSAGE: usize = 256 * 1024;

/// Two handles to one connection. The reader answers pings while the writer sends commands, so
/// each write of a whole buffer of frames is made under one lock.
struct SharedStream {
    read: TcpStream,
    write: Arc<Mutex<TcpStream>>,
}

impl Read for SharedStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read.read(buffer)
    }
}

impl Write for SharedStream {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.write.lock().write_all(data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Open `ws://host:port/path`. Blocks.
pub(crate) fn open(host: &str, port: u16, path: &str, address: &Address) -> DeviceResult<Port> {
    let failed = |kind, error: &dyn std::fmt::Display| {
        DeviceError::new(
            kind,
            format!("cannot reach the controller at {address}: {error}"),
        )
    };
    let mut addresses: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|error| {
            let hint = format!("{error}; enter its IP address if the name is not found");
            failed(ErrorKind::NotFound, &hint)
        })?
        .collect();
    addresses.sort_by_key(SocketAddr::is_ipv6);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let url = format!("ws://{host}:{port}{path}");
    let deadline = Instant::now() + CONNECT_WINDOW;
    loop {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
        for candidate in &addresses {
            match connect(candidate, &url) {
                Ok(port) => return Ok(port),
                Err(error) => last = error,
            }
        }
        if Instant::now() + CONNECT_PAUSE >= deadline {
            return Err(failed(ErrorKind::Io, &last));
        }
        std::thread::sleep(CONNECT_PAUSE);
    }
}

fn connect(address: &SocketAddr, url: &str) -> io::Result<Port> {
    let stream = TcpStream::connect_timeout(address, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let write = Arc::new(Mutex::new(stream.try_clone()?));
    let shared = SharedStream {
        read: stream.try_clone()?,
        write: Arc::clone(&write),
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (reader, _) =
        client::client_with_config(url, shared, Some(config)).map_err(|error| match error {
            HandshakeError::Interrupted(_) => io::Error::new(
                io::ErrorKind::TimedOut,
                "no answer to the WebSocket handshake",
            ),
            HandshakeError::Failure(error) => broken(error),
        })?;
    let shared = SharedStream {
        read: stream,
        write,
    };
    Ok(Port {
        reader: Box::new(MessageReader(reader)),
        writer: Box::new(MessageWriter(WebSocket::from_raw_socket(
            shared,
            Role::Client,
            None,
        ))),
    })
}

fn broken(error: tungstenite::Error) -> io::Error {
    match error {
        tungstenite::Error::Io(error) => error,
        error => io::Error::new(io::ErrorKind::ConnectionAborted, error),
    }
}

struct MessageReader(WebSocket<SharedStream>);

impl PortReader for MessageReader {
    fn read(&mut self, into: &mut Vec<u8>, timeout: Duration) -> io::Result<()> {
        // Zero would mean no timeout at all.
        let timeout = timeout.max(Duration::from_millis(1));
        self.0.get_ref().read.set_read_timeout(Some(timeout))?;
        match self.0.read() {
            Ok(Message::Text(text)) => {
                let line = text.bytes().map(|byte| match byte {
                    b'\n' | b'\r' => b' ',
                    byte => byte,
                });
                into.extend(line);
                into.push(b'\n');
                Ok(())
            }
            Ok(Message::Close(_)) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => Ok(()),
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(broken(error)),
        }
    }
}

impl Drop for MessageReader {
    fn drop(&mut self) {
        // The writer is a second handle to the same connection.
        let _ = self.0.get_ref().read.shutdown(Shutdown::Both);
    }
}

struct MessageWriter(WebSocket<SharedStream>);

impl PortWriter for MessageWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.0.send(Message::text(text.trim_end())).map_err(broken)
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn messages_are_lines_and_a_closed_peer_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let controller = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let command = socket.read().unwrap();
            socket.send(Message::Ping(vec![1].into())).unwrap();
            socket.send(Message::text("{\"a\":\n1}")).unwrap();
            // The answer to the ping comes from the reading side.
            let pong = socket.read().unwrap();
            (command, pong)
        });
        let address = Address::WebSocket {
            host: "127.0.0.1".into(),
            port,
            path: "/ws".into(),
        };
        let mut port = open("127.0.0.1", port, "/ws", &address).unwrap();
        let mut received = Vec::new();
        port.reader
            .read(&mut received, Duration::from_millis(20))
            .unwrap();
        assert_eq!(received, [0; 0]);
        port.writer.write(b"{\"cmd\":\"stop\"}\n").unwrap();
        let closed = loop {
            if let Err(error) = port.reader.read(&mut received, Duration::from_secs(5)) {
                break error;
            }
        };
        assert_ne!(closed.kind(), io::ErrorKind::TimedOut);
        assert_eq!(received, b"{\"a\": 1}\n");
        let (command, pong) = controller.join().unwrap();
        assert_eq!(command, Message::text("{\"cmd\":\"stop\"}"));
        assert!(pong.is_pong());
    }
}
