// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/MGEN2.cs

//! The byte link to an MGEN-2 and the list of ports it may be on.
//!
//! The source talks to the FTDI chip through the D2XX driver. This port uses the virtual
//! serial port of the same chip, which cannot drive the CBUS pins that press ESC remotely.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

/// USB vendor id of FTDI.
const FTDI_VID: u16 = 0x0403;

/// A blocking byte link to an MGEN-2.
pub(crate) trait MgenLink: Send {
    /// Baud rate and timeout of the following reads and writes.
    fn set_line(&mut self, baud: u32, timeout: Duration) -> io::Result<()>;
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Fill `buffer`; returns how many bytes arrived before the timeout.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
    fn discard_input(&mut self) -> io::Result<()>;
    /// Write the FTDI CBUS bit mode (direction in the high nibble, levels in the low one).
    /// `false` when the link cannot.
    fn set_cbus(&mut self, _mask: u8) -> io::Result<bool> {
        Ok(false)
    }
}

/// The virtual serial port of the MGEN's FTDI chip.
struct SerialMgenLink {
    port: Box<dyn serialport::SerialPort>,
    baud: u32,
}

/// Open `path`: 8N1 without flow control, 9600 baud until a command asks for more.
pub(crate) fn open_serial(path: &str) -> DeviceResult<Box<dyn MgenLink>> {
    let port = serialport::new(path, 9600)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_secs(1))
        .open()
        .map_err(|error| {
            let kind = match error.kind() {
                serialport::ErrorKind::NoDevice => ErrorKind::NotFound,
                _ => ErrorKind::Io,
            };
            DeviceError::new(
                kind,
                format!(
                    "cannot open serial port {path} for the MGEN (unplugged, or used by another \
                     program?): {error}"
                ),
            )
        })?;
    Ok(Box::new(SerialMgenLink { port, baud: 9600 }))
}

impl MgenLink for SerialMgenLink {
    fn set_line(&mut self, baud: u32, timeout: Duration) -> io::Result<()> {
        if baud != self.baud {
            self.port.set_baud_rate(baud)?;
            self.baud = baud;
        }
        self.port.set_timeout(timeout)?;
        Ok(())
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.port.write_all(data)?;
        self.port.flush()
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + self.port.timeout();
        let mut filled = 0;
        while filled < buffer.len() {
            match self.port.read(&mut buffer[filled..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(filled)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.port
            .clear(serialport::ClearBuffer::Input)
            .map_err(io::Error::from)
    }
}

/// A serial port an MGEN-2 may be connected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mgen2Port {
    /// Port name (`COM5`, `/dev/ttyUSB0`).
    pub port: String,
    /// USB serial number of the FTDI chip.
    pub serial_number: Option<String>,
    /// USB product string.
    pub description: Option<String>,
    /// The product string names an M-GEN. Windows replaces the string with a generic one, so
    /// `false` does not rule the port out there.
    pub identified: bool,
}

/// The serial ports with an FTDI chip, identified MGENs first. Nothing is opened or written.
/// Blocks: call from a blocking context.
pub fn mgen2_ports() -> DeviceResult<Vec<Mgen2Port>> {
    let ports = serialport::available_ports().map_err(|error| {
        DeviceError::new(ErrorKind::Io, format!("cannot list serial ports: {error}"))
    })?;
    Ok(candidates(ports))
}

pub(crate) fn candidates(ports: Vec<serialport::SerialPortInfo>) -> Vec<Mgen2Port> {
    let mut found: Vec<Mgen2Port> = ports
        .into_iter()
        .filter_map(|info| {
            let serialport::SerialPortType::UsbPort(usb) = info.port_type else {
                return None;
            };
            if usb.vid != FTDI_VID {
                return None;
            }
            let identified = usb
                .product
                .as_deref()
                .is_some_and(|p| p.to_lowercase().contains("m-gen"));
            Some(Mgen2Port {
                port: info.port_name,
                serial_number: usb.serial_number,
                description: usb.product,
                identified,
            })
        })
        .collect();
    found.sort_by(|a, b| b.identified.cmp(&a.identified).then(a.port.cmp(&b.port)));
    found
}
