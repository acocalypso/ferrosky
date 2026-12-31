// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Which serial ports the drivers of this process use, and how ports are opened.
//!
//! Discovery writes to ports to identify a device. A port that a connected driver holds must
//! not be probed: it is listed from what the registry knows instead.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use parking_lot::Mutex;

use crate::link::{PortSettings, SerialLink, SerialPortLink};
use crate::nitecrawler::Bus;

/// Opens a port at a baud rate with a read and write timeout.
pub(crate) type Opener =
    Arc<dyn Fn(&str, u32, Duration) -> DeviceResult<Box<dyn SerialLink>> + Send + Sync>;

/// Opens real serial ports.
pub(crate) fn system_opener() -> Opener {
    Arc::new(|path, baud, timeout| {
        let settings = PortSettings {
            timeout,
            rts_delay: None,
        };
        SerialPortLink::open_with_baud(path, baud, settings)
            .map(|link| Box::new(link) as Box<dyn SerialLink>)
    })
}

/// A probed device family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resident {
    WandererCover,
    WandererRotator,
    Nitecrawler,
}

/// Who holds one port. The lock is held while the port is probed, opened and identified.
#[derive(Default)]
pub(crate) struct PortState {
    /// Alive while a single-device driver is connected.
    pub(crate) user: Weak<Resident>,
    /// The shared Nitecrawler connection, alive while one of its two devices is connected.
    pub(crate) nitecrawler: Weak<Mutex<Bus>>,
}

impl PortState {
    /// The device a driver of this process is connected to on this port.
    pub(crate) fn resident(&self) -> Option<Resident> {
        if let Some(user) = self.user.upgrade() {
            return Some(*user);
        }
        let bus = self.nitecrawler.upgrade()?;
        // A bus in the middle of an exchange is alive.
        let alive = bus.try_lock().is_none_or(|bus| bus.is_open());
        alive.then_some(Resident::Nitecrawler)
    }

    /// Fail when a connected driver of another family holds the port.
    pub(crate) fn require_free(&self, port: &str) -> DeviceResult<()> {
        match self.resident() {
            None => Ok(()),
            Some(_) => Err(DeviceError::new(
                ErrorKind::Busy,
                format!("serial port {port} is in use by another device"),
            )
            .with_reason("device-port-busy")
            .with_arg("port", port)
            .with_arg(
                "detail",
                format!("serial port {port} is in use by another device"),
            )),
        }
    }
}

/// The ports the drivers of one provider use.
#[derive(Clone, Default)]
pub(crate) struct Registry(Arc<Mutex<HashMap<String, Arc<Mutex<PortState>>>>>);

impl Registry {
    pub(crate) fn port(&self, name: &str) -> Arc<Mutex<PortState>> {
        Arc::clone(self.0.lock().entry(canonical(name)).or_default())
    }
}

/// The name under which a port is known: Windows port names are case-insensitive.
pub(crate) fn canonical(port: &str) -> String {
    if cfg!(windows) {
        port.to_ascii_uppercase()
    } else {
        port.to_owned()
    }
}

/// Error for a port that stopped working while `device` was connected.
pub(crate) fn unplugged(device: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        format!("lost the connection to the {device}"),
    )
    .with_reason("device-connection-lost")
    .with_arg("detail", format!("lost the connection to the {device}"))
}

#[cfg(test)]
pub(crate) mod mock {
    //! A serial port answered by a closure that plays the device.

    use std::io;
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::Opener;
    use crate::link::SerialLink;

    type Responder = Box<dyn FnMut(&str) -> Option<String> + Send>;

    #[derive(Default)]
    struct State {
        responder: Option<Responder>,
        inbox: Vec<u8>,
        writes: Vec<String>,
        gone: bool,
        opened: usize,
        closed: usize,
        bauds: Vec<u32>,
    }

    /// The device side of the port; clones share it.
    #[derive(Clone, Default)]
    pub(crate) struct Mock(Arc<Mutex<State>>);

    struct Link(Mock);

    impl Drop for Link {
        fn drop(&mut self) {
            self.0.0.lock().closed += 1;
        }
    }

    fn gone() -> io::Error {
        io::Error::new(io::ErrorKind::BrokenPipe, "unplugged")
    }

    impl Mock {
        pub(crate) fn new(responder: impl FnMut(&str) -> Option<String> + Send + 'static) -> Self {
            let mock = Self::default();
            mock.0.lock().responder = Some(Box::new(responder));
            mock
        }

        /// Data the device sends on its own.
        pub(crate) fn feed(&self, data: &str) {
            self.0.lock().inbox.extend_from_slice(data.as_bytes());
        }

        pub(crate) fn unplug(&self) {
            self.0.lock().gone = true;
        }

        pub(crate) fn writes(&self) -> Vec<String> {
            self.0.lock().writes.clone()
        }

        pub(crate) fn clear_writes(&self) {
            self.0.lock().writes.clear();
        }

        pub(crate) fn opened(&self) -> usize {
            self.0.lock().opened
        }

        pub(crate) fn closed(&self) -> usize {
            self.0.lock().closed
        }

        pub(crate) fn bauds(&self) -> Vec<u32> {
            self.0.lock().bauds.clone()
        }

        pub(crate) fn opener(&self) -> Opener {
            let mock = self.clone();
            Arc::new(move |_, baud, _| {
                let mut state = mock.0.lock();
                state.opened += 1;
                state.bauds.push(baud);
                state.inbox.clear();
                Ok(Box::new(Link(mock.clone())) as Box<dyn SerialLink>)
            })
        }
    }

    impl SerialLink for Link {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            let mut state = self.0.0.lock();
            if state.gone {
                return Err(gone());
            }
            let text = String::from_utf8_lossy(data).into_owned();
            state.writes.push(text.clone());
            if let Some(reply) = state.responder.as_mut().and_then(|device| device(&text)) {
                state.inbox.extend_from_slice(reply.as_bytes());
            }
            Ok(())
        }

        fn read_until(&mut self, delimiter: u8) -> io::Result<String> {
            let mut state = self.0.0.lock();
            if state.gone {
                return Err(gone());
            }
            let Some(end) = state.inbox.iter().position(|&b| b == delimiter) else {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
            };
            let token: Vec<u8> = state.inbox.drain(..=end).collect();
            Ok(String::from_utf8_lossy(&token[..end]).into_owned())
        }

        fn read_available(&mut self) -> io::Result<Vec<u8>> {
            let mut state = self.0.0.lock();
            if state.gone {
                return Err(gone());
            }
            Ok(std::mem::take(&mut state.inbox))
        }

        fn discard_input(&mut self) -> io::Result<()> {
            let mut state = self.0.0.lock();
            if state.gone {
                return Err(gone());
            }
            state.inbox.clear();
            Ok(())
        }
    }
}
