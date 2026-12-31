// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXSerialPort.cs

//! Discovery and opening of `OnStep` mounts.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_mount};
use futures::future::BoxFuture;

use crate::mount::OnStepMount;
use crate::port::{Address, DEFAULT_TCP_PORT};

/// Backend key and ID prefix.
pub const BACKEND: &str = "onstep";

/// USB serial chips on the boards `OnStep` runs on: vendor, product.
const USB_IDS: [(u16, u16); 12] = [
    // CH340 and CH9102 (ESP32 boards)
    (0x1a86, 0x7523),
    (0x1a86, 0x55d4),
    // CP210x (ESP32 development boards)
    (0x10c4, 0xea60),
    // FTDI
    (0x0403, 0x6001),
    (0x0403, 0x6010),
    (0x0403, 0x6015),
    // Teensy
    (0x16c0, 0x0483),
    (0x16c0, 0x048b),
    (0x16c0, 0x048c),
    // STM32 virtual COM port (BluePill, BlackPill)
    (0x0483, 0x5740),
    // Native USB of the ESP32-S3
    (0x303a, 0x1001),
    // Raspberry Pi Pico
    (0x2e8a, 0x000a),
];

/// A USB serial port seen during discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbPort {
    /// OS port name (`COM5`, `/dev/ttyUSB0`).
    pub port: String,
    /// USB vendor ID.
    pub vid: u16,
    /// USB product ID.
    pub pid: u16,
    /// Product name from the USB descriptor or the driver of the system.
    pub product: Option<String>,
}

/// What the name of a USB product says about the device behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Behind {
    /// The product calls itself `OnStep`.
    OnStep,
    /// A cable or device made for something else.
    Other,
    /// Only the name of a chip, or nothing.
    Unknown,
}

fn behind(product: Option<&str>) -> Behind {
    let name = product.unwrap_or_default().to_lowercase();
    // EQDIR cables and Sky-Watcher's own USB ports speak the protocol of their motor controllers.
    let others = ["eqdir", "eqmod", "sky-watcher", "skywatcher", "synscan"];
    if name.contains("onstep") {
        Behind::OnStep
    } else if others.iter().any(|other| name.contains(other)) {
        Behind::Other
    } else {
        Behind::Unknown
    }
}

/// Whether an `OnStep` board may sit behind this USB ID. The chips are generic, so many other
/// devices have the same ones.
#[must_use]
pub fn is_candidate(vid: u16, pid: u16) -> bool {
    USB_IDS.contains(&(vid, pid))
}

type Scanner = dyn Fn() -> Vec<UsbPort> + Send + Sync;

/// `OnStep` mounts on USB serial ports and in the network.
///
/// Discovery lists the USB serial ports whose chip `OnStep` boards use, without opening them:
/// the same chips sit in focusers, flat panels and weather stations, and opening a port or
/// sending bytes could reset or move those. Such a port carries the name of its USB product and is
/// marked as unverified; what answers is checked when the user connects. Any other mount is opened by ID, `onstep:serial:<port>` or `onstep:tcp:<host>:<port>`.
pub struct OnStepProvider {
    scan: Arc<Scanner>,
}

impl Default for OnStepProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl OnStepProvider {
    /// Provider that scans the system's serial ports.
    #[must_use]
    pub fn new() -> Self {
        Self::with_scanner(system_ports)
    }

    /// Provider with a custom port scanner (tests).
    #[must_use]
    pub fn with_scanner(scan: impl Fn() -> Vec<UsbPort> + Send + Sync + 'static) -> Self {
        Self {
            scan: Arc::new(scan),
        }
    }
}

fn system_ports() -> Vec<UsbPort> {
    // The no-libudev Linux scanner expects this directory to be readable.
    if cfg!(target_os = "linux") && std::fs::read_dir("/sys/class/tty").is_err() {
        return Vec::new();
    }
    let ports = serialport::available_ports().unwrap_or_default();
    ports
        .into_iter()
        // macOS lists every port twice; the `tty` one waits for a carrier signal.
        .filter(|port| !(cfg!(target_os = "macos") && port.port_name.starts_with("/dev/tty.")))
        .filter_map(|port| match port.port_type {
            serialport::SerialPortType::UsbPort(usb) => Some(UsbPort {
                port: port.port_name,
                vid: usb.vid,
                pid: usb.pid,
                product: usb.product,
            }),
            _ => None,
        })
        .collect()
}

fn device_id(address: &Address) -> String {
    match address {
        Address::Serial(port) => format!("{BACKEND}:serial:{port}"),
        Address::Tcp { .. } => format!("{BACKEND}:tcp:{address}"),
    }
}

fn parse_id(id: &str) -> Option<Address> {
    let (kind, address) = id
        .strip_prefix(BACKEND)?
        .strip_prefix(':')?
        .split_once(':')?;
    match kind {
        "serial" => (!address.trim().is_empty()).then(|| Address::Serial(address.to_owned())),
        "tcp" => parse_tcp(address),
        _ => None,
    }
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`.
fn parse_tcp(address: &str) -> Option<Address> {
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        let port = if port.is_empty() {
            None
        } else {
            Some(port.strip_prefix(':')?)
        };
        (host, port)
    } else {
        match address.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok().filter(|port| *port != 0)?,
        None => DEFAULT_TCP_PORT,
    };
    let valid = !host.is_empty() && !host.contains(|c: char| c.is_whitespace() || c == '/');
    valid.then(|| Address::Tcp {
        host: host.to_owned(),
        port,
    })
}

fn descriptor(address: &Address, kind: DeviceKind) -> DeviceDescriptor {
    let mut descriptor = DeviceDescriptor::new(
        device_id(address),
        format!("OnStep ({address})"),
        BACKEND,
        kind,
    );
    descriptor.description = match address {
        Address::Serial(port) => format!("OnStepX mount on serial port {port}"),
        Address::Tcp { .. } => format!("OnStepX mount in the network at {address}"),
    };
    descriptor.driver_info = "Ferrosky native OnStep driver".into();
    descriptor.driver_version = env!("CARGO_PKG_VERSION").into();
    descriptor
}

/// A port that discovery found: its name says what is known, not what is hoped for.
fn found(port: UsbPort, kind: DeviceKind) -> Option<DeviceDescriptor> {
    let behind = behind(port.product.as_deref());
    if behind == Behind::Other || !is_candidate(port.vid, port.pid) {
        return None;
    }
    let name = port.port.clone();
    let mut descriptor = descriptor(&Address::Serial(port.port), kind);
    if behind == Behind::Unknown {
        let product = port.product.filter(|product| !product.trim().is_empty());
        let product = product.as_deref().map_or("USB serial port", str::trim);
        // Windows puts the port into the name of the product.
        descriptor.name = if product.contains(&name) {
            product.to_owned()
        } else {
            format!("{product} ({name})")
        };
        descriptor.display_name.clone_from(&descriptor.name);
        descriptor.description =
            format!("An OnStep mount may be connected to {name}. Connecting checks it.");
        descriptor.unverified = true;
    }
    Some(descriptor)
}

/// One key per physical port, the same as the other native serial drivers use.
fn claim(address: &Address) -> String {
    match address {
        // Windows port names are case-insensitive.
        Address::Serial(port) if cfg!(windows) => format!("serial:{}", port.to_ascii_uppercase()),
        // `/dev/serial/by-id/...` and `/dev/ttyUSB0` name the same device.
        Address::Serial(port) => {
            let path = std::fs::canonicalize(port).unwrap_or_else(|_| port.into());
            format!("serial:{}", path.display())
        }
        Address::Tcp { .. } => format!("{BACKEND}:tcp:{}", address.to_string().to_lowercase()),
    }
}

impl DeviceProvider for OnStepProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if kind != DeviceKind::Mount {
                return Ok(Vec::new());
            }
            let scan = self.scan.clone();
            let ports = tokio::task::spawn_blocking(move || scan())
                .await
                .map_err(|error| {
                    DeviceError::new(ErrorKind::Internal, "serial port scan failed")
                        .with_source(error)
                })?;
            Ok(ports
                .into_iter()
                .filter_map(|port| found(port, kind))
                .collect())
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        parse_id(&descriptor.id).map(|address| claim(&address))
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        if kind != DeviceKind::Mount {
            return None;
        }
        parse_id(id).map(|address| descriptor(&address, kind))
    }

    fn open(&self, mut ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if ctx.kind != DeviceKind::Mount {
                return Err(DeviceError::not_supported("this device kind over OnStep"));
            }
            let address = parse_id(&ctx.descriptor.id).ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    format!("unknown OnStep device {}", ctx.descriptor.id),
                )
            })?;
            if ctx.descriptor.unverified {
                // Only a controller that answers like OnStep gets connected.
                let verified = descriptor(&address, ctx.kind);
                ctx.descriptor.name = verified.name;
                ctx.descriptor.display_name = verified.display_name;
                ctx.descriptor.description = verified.description;
                ctx.descriptor.unverified = false;
            }
            let driver = OnStepMount::new(address, ctx.clock.clone());
            Ok(spawn_mount(driver, ctx).into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(port: &str, vid: u16, pid: u16) -> UsbPort {
        UsbPort {
            port: port.into(),
            vid,
            pid,
            product: None,
        }
    }

    #[tokio::test]
    async fn an_unknown_port_is_not_called_onstep() {
        let provider = OnStepProvider::with_scanner(|| {
            let named = |name: &str, product: &str| UsbPort {
                product: Some(product.into()),
                ..port(name, 0x0403, 0x6001)
            };
            vec![
                named("/dev/ttyUSB0", "FT232R USB UART"),
                named("/dev/ttyUSB1", "EQDIR Stick"),
                named("/dev/ttyUSB2", "OnStepX"),
                named("COM7", "USB-SERIAL CH340 (COM7)"),
                port("/dev/ttyUSB3", 0x0403, 0x6001),
            ]
        });
        let found = provider.discover(DeviceKind::Mount).await.unwrap();
        let names: Vec<_> = found
            .iter()
            .map(|d| (d.name.as_str(), d.unverified))
            .collect();
        assert_eq!(
            names,
            [
                ("FT232R USB UART (/dev/ttyUSB0)", true),
                ("OnStep (/dev/ttyUSB2)", false),
                ("USB-SERIAL CH340 (COM7)", true),
                ("USB serial port (/dev/ttyUSB3)", true),
            ]
        );
        // A profile that names the cable's port still opens it.
        let id = "onstep:serial:/dev/ttyUSB1";
        assert!(provider.resolve(DeviceKind::Mount, id).is_some());
    }

    #[tokio::test]
    async fn lists_usb_ports_with_a_known_chip_only() {
        let provider = OnStepProvider::with_scanner(|| {
            vec![
                port("COM5", 0x1a86, 0x7523),
                port("COM6", 0x03c3, 0x1f01),
                port("COM7", 0x10c4, 0xea60),
            ]
        });
        let found = provider.discover(DeviceKind::Mount).await.unwrap();
        let ids: Vec<_> = found.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["onstep:serial:COM5", "onstep:serial:COM7"]);
        assert_eq!(found[0].backend, BACKEND);
        let domes = provider.discover(DeviceKind::Dome).await.unwrap();
        assert_eq!(domes.len(), 0);
    }

    #[test]
    fn resolves_manual_ids() {
        let provider = OnStepProvider::new();
        let id = |id: &str| provider.resolve(DeviceKind::Mount, id).map(|d| d.id);
        for (given, resolved) in [
            ("onstep:serial:/dev/ttyUSB0", "onstep:serial:/dev/ttyUSB0"),
            ("onstep:tcp:192.168.0.1:9998", "onstep:tcp:192.168.0.1:9998"),
            ("onstep:tcp:onstep.local", "onstep:tcp:onstep.local:9999"),
            ("onstep:tcp:[fe80::1]:9999", "onstep:tcp:[fe80::1]:9999"),
        ] {
            assert_eq!(id(given).as_deref(), Some(resolved));
        }
        for wrong in [
            "onstep:serial:",
            "onstep:tcp:",
            "onstep:tcp:host:port",
            "onstep:tcp:host:0",
            "onstep:tcp:fe80::1",
            "onstep:usb:COM1",
            "serial:onstep:COM1",
        ] {
            assert_eq!(id(wrong), None, "{wrong}");
        }
        assert!(
            provider
                .resolve(DeviceKind::Focuser, "onstep:serial:COM5")
                .is_none()
        );
    }

    #[test]
    fn claims_the_physical_port() {
        let provider = OnStepProvider::new();
        let key = |id: &str| provider.claim_key(&provider.resolve(DeviceKind::Mount, id).unwrap());
        assert_eq!(key("onstep:serial:COM5").as_deref(), Some("serial:COM5"));
        assert_eq!(
            key("onstep:tcp:OnStep.local").as_deref(),
            Some("onstep:tcp:onstep.local:9999")
        );
    }
}
