// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discovery and opening of native serial devices.

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_flat_device, spawn_focuser,
    spawn_rotator,
};
use futures::future::BoxFuture;

use crate::flat::{self, FlatModel, SerialFlatDevice, WandererCover};
use crate::focuser::NitecrawlerFocuser;
use crate::nitecrawler;
use crate::port::{Opener, Registry, Resident, canonical, system_opener};
use crate::rotator::{self, NitecrawlerRotator, WandererRotator};

/// Backend key and ID prefix.
pub const BACKEND: &str = "serial";

/// A USB serial port seen during discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbSerialPort {
    /// OS port name (`COM5`, `/dev/ttyUSB0`).
    pub port: String,
    /// USB vendor ID.
    pub vid: u16,
    /// USB product ID.
    pub pid: u16,
    /// USB serial number, if reported.
    pub serial_number: Option<String>,
}

type Scanner = Box<dyn Fn() -> Vec<UsbSerialPort> + Send + Sync>;

/// Native serial devices: Alnitak/Geoptik, Artesky, Pegasus `FlatMaster` and Wanderer flat
/// panels, Wanderer and Nitecrawler rotators, and the Nitecrawler focuser.
///
/// Discovery lists USB serial ports whose IDs match a panel family. The Wanderer and
/// Nitecrawler devices sit behind common USB serial chips, so a port with such a chip is
/// listed only when the device answers on it. Any port can be opened by ID,
/// `serial:<model>:<port>` with `model` one of `alnitak`, `artesky`, `flatmaster`,
/// `wanderercover`, `wandererrotator` and `nitecrawler` (for example `serial:alnitak:COM5`
/// for a Geoptik panel behind a generic USB adapter).
pub struct SerialProvider {
    scan: std::sync::Arc<Scanner>,
    open: Opener,
    registry: Registry,
}

impl Default for SerialProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialProvider {
    /// Provider that scans the system's serial ports.
    #[must_use]
    pub fn new() -> Self {
        Self::with_scanner(system_ports)
    }

    /// Provider with a custom port scanner (tests).
    #[must_use]
    pub fn with_scanner(scan: impl Fn() -> Vec<UsbSerialPort> + Send + Sync + 'static) -> Self {
        Self {
            scan: std::sync::Arc::new(Box::new(scan)),
            open: system_opener(),
            registry: Registry::default(),
        }
    }
}

fn system_ports() -> Vec<UsbSerialPort> {
    // The no-libudev Linux scanner expects this directory to be readable.
    if cfg!(target_os = "linux") && std::fs::read_dir("/sys/class/tty").is_err() {
        return Vec::new();
    }
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    ports
        .into_iter()
        .filter_map(|port| match port.port_type {
            serialport::SerialPortType::UsbPort(usb) => Some(UsbSerialPort {
                port: port.port_name,
                vid: usb.vid,
                pid: usb.pid,
                serial_number: usb.serial_number,
            }),
            _ => None,
        })
        .collect()
}

/// The device families of this backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Model {
    Flat(FlatModel),
    Probed(Resident),
}

impl Model {
    fn key(self) -> &'static str {
        match self {
            Self::Flat(model) => model.key(),
            Self::Probed(Resident::WandererCover) => "wanderercover",
            Self::Probed(Resident::WandererRotator) => "wandererrotator",
            Self::Probed(Resident::Nitecrawler) => "nitecrawler",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        FlatModel::from_key(key).map(Self::Flat).or_else(|| {
            [
                Resident::WandererCover,
                Resident::WandererRotator,
                Resident::Nitecrawler,
            ]
            .into_iter()
            .map(Self::Probed)
            .find(|model| model.key() == key)
        })
    }

    fn serves(self, kind: DeviceKind) -> bool {
        match self {
            Self::Flat(_) | Self::Probed(Resident::WandererCover) => kind == DeviceKind::FlatDevice,
            Self::Probed(Resident::WandererRotator) => kind == DeviceKind::Rotator,
            Self::Probed(Resident::Nitecrawler) => {
                matches!(kind, DeviceKind::Rotator | DeviceKind::Focuser)
            }
        }
    }

    fn name(self, kind: DeviceKind) -> &'static str {
        match self {
            Self::Flat(model) => model.name(),
            Self::Probed(Resident::WandererCover) => "Wanderer Cover",
            Self::Probed(Resident::WandererRotator) => "Wanderer Rotator",
            Self::Probed(Resident::Nitecrawler) if kind == DeviceKind::Focuser => {
                "Nitecrawler Focuser"
            }
            Self::Probed(Resident::Nitecrawler) => "Nitecrawler Rotator",
        }
    }
}

/// Whether a port with these USB identifiers may hold `model`: CH340 for the Wanderer
/// devices, FTDI FT230X (also used by the Pegasus `FlatMaster`) for the Nitecrawler.
fn candidate(model: Resident, port: &UsbSerialPort) -> bool {
    match model {
        Resident::WandererCover | Resident::WandererRotator => {
            port.vid == 0x1a86 && port.pid == 0x7523
        }
        Resident::Nitecrawler => {
            port.vid == 0x0403
                && port.pid == 0x6015
                && !FlatModel::FlatMaster.matches_usb(
                    port.vid,
                    port.pid,
                    port.serial_number.as_deref(),
                )
        }
    }
}

/// Ask the device on `port` who it is, unless a connected driver already holds the port.
fn identify(model: Resident, port: &str, open: &Opener, registry: &Registry) -> bool {
    let slot = registry.port(port);
    let slot = slot.lock();
    if let Some(resident) = slot.resident() {
        return resident == model;
    }
    match model {
        Resident::WandererCover => flat::probe_wanderer(open, port),
        Resident::WandererRotator => rotator::probe_wanderer(open, port),
        Resident::Nitecrawler => nitecrawler::probe(open, port),
    }
}

/// The devices of `kind` on `ports`. Blocks while ports are probed, each on its own thread.
fn find(
    kind: DeviceKind,
    ports: &[UsbSerialPort],
    open: &Opener,
    registry: &Registry,
) -> Vec<DeviceDescriptor> {
    let probed: &[Resident] = match kind {
        DeviceKind::FlatDevice => &[Resident::WandererCover],
        DeviceKind::Rotator => &[Resident::WandererRotator, Resident::Nitecrawler],
        DeviceKind::Focuser => &[Resident::Nitecrawler],
        _ => &[],
    };
    std::thread::scope(|scope| {
        let searches: Vec<_> = ports
            .iter()
            .map(|port| {
                scope.spawn(move || {
                    let mut out = Vec::new();
                    if kind == DeviceKind::FlatDevice {
                        for model in FlatModel::ALL {
                            if model.matches_usb(port.vid, port.pid, port.serial_number.as_deref())
                            {
                                out.push(descriptor(Model::Flat(model), &port.port, kind));
                            }
                        }
                    }
                    for &model in probed {
                        if candidate(model, port) && identify(model, &port.port, open, registry) {
                            out.push(descriptor(Model::Probed(model), &port.port, kind));
                        }
                    }
                    out
                })
            })
            .collect();
        searches
            .into_iter()
            .filter_map(|search| search.join().ok())
            .flatten()
            .collect()
    })
}

/// Device ID of `model` on `port`.
#[must_use]
pub fn flat_id(model: FlatModel, port: &str) -> String {
    format!("{BACKEND}:{}:{port}", model.key())
}

fn parse_id(id: &str) -> Option<(Model, &str)> {
    let rest = id.strip_prefix(BACKEND)?.strip_prefix(':')?;
    let (model, port) = rest.split_once(':')?;
    let model = Model::from_key(model)?;
    (!port.is_empty()).then_some((model, port))
}

fn descriptor(model: Model, port: &str, kind: DeviceKind) -> DeviceDescriptor {
    let name = model.name(kind);
    let mut d = DeviceDescriptor::new(
        format!("{BACKEND}:{}:{port}", model.key()),
        format!("{name} ({port})"),
        BACKEND,
        kind,
    );
    d.description = format!("{name} on serial port {port}");
    d.driver_info = "Ferrosky native serial driver".into();
    d.driver_version = env!("CARGO_PKG_VERSION").into();
    d
}

impl DeviceProvider for SerialProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !matches!(
                kind,
                DeviceKind::FlatDevice | DeviceKind::Rotator | DeviceKind::Focuser
            ) {
                return Ok(Vec::new());
            }
            let scan = self.scan.clone();
            let open = self.open.clone();
            let registry = self.registry.clone();
            tokio::task::spawn_blocking(move || find(kind, &scan(), &open, &registry))
                .await
                .map_err(|error| {
                    DeviceError::new(ErrorKind::Internal, "serial port scan failed")
                        .with_source(error)
                })
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        let (model, port) = parse_id(&descriptor.id)?;
        let port = canonical(port);
        Some(match model {
            // One Nitecrawler serves the rotator and the focuser slot, so each function is
            // claimed on its own, as for INDI devices.
            Model::Probed(Resident::Nitecrawler) => {
                format!("{BACKEND}:{port}#{}", descriptor.kind.api_path())
            }
            _ => format!("{BACKEND}:{port}"),
        })
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        let (model, port) = parse_id(id)?;
        model.serves(kind).then(|| descriptor(model, port, kind))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let (model, port) = parse_id(&ctx.descriptor.id).ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    format!("unknown serial device {}", ctx.descriptor.id),
                )
                .with_reason("device-not-found")
                .with_arg("id", &ctx.descriptor.id)
            })?;
            if !model.serves(ctx.kind) {
                return Err(DeviceError::not_supported("this device kind over serial"));
            }
            let port = port.to_owned();
            let (open, registry) = (self.open.clone(), self.registry.clone());
            Ok(match (model, ctx.kind) {
                (Model::Flat(model), _) => {
                    spawn_flat_device(SerialFlatDevice::new(model, &port)?, ctx).into()
                }
                (Model::Probed(Resident::WandererCover), _) => {
                    spawn_flat_device(WandererCover::new(&port, open, registry)?, ctx).into()
                }
                (Model::Probed(Resident::WandererRotator), _) => {
                    spawn_rotator(WandererRotator::new(&port, open, registry)?, ctx).into()
                }
                (Model::Probed(Resident::Nitecrawler), DeviceKind::Focuser) => {
                    spawn_focuser(NitecrawlerFocuser::new(&port, open, registry)?, ctx).into()
                }
                (Model::Probed(Resident::Nitecrawler), _) => {
                    spawn_rotator(NitecrawlerRotator::new(&port, open, registry)?, ctx).into()
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nitecrawler::fake;
    use crate::port::mock::Mock;

    fn usb(port: &str, vid: u16, pid: u16, serial: Option<&str>) -> UsbSerialPort {
        UsbSerialPort {
            port: port.into(),
            vid,
            pid,
            serial_number: serial.map(str::to_owned),
        }
    }

    /// A provider whose probed ports are all answered by `mock`.
    fn provider(mock: &Mock, ports: Vec<UsbSerialPort>) -> SerialProvider {
        let mut provider = SerialProvider::with_scanner(move || ports.clone());
        provider.open = mock.opener();
        provider
    }

    fn ids(found: &[DeviceDescriptor]) -> Vec<&str> {
        found.iter().map(|d| d.id.as_str()).collect()
    }

    #[tokio::test]
    async fn panels_are_listed_by_usb_id_without_opening() {
        let mock = Mock::new(|_| None);
        let p = provider(
            &mock,
            vec![
                usb("COM5", 0x0403, 0x6001, Some("A800XYZ")),
                usb("COM6", 0x0403, 0x6015, Some("PPBFM123")),
            ],
        );
        let found = p.discover(DeviceKind::FlatDevice).await.unwrap();
        assert_eq!(
            ids(&found),
            ["serial:alnitak:COM5", "serial:flatmaster:COM6"]
        );
        assert_eq!(p.discover(DeviceKind::Rotator).await.unwrap().len(), 0);
        assert_eq!(p.discover(DeviceKind::Camera).await.unwrap().len(), 0);
        assert_eq!(mock.opened(), 0);
        assert_eq!(found[0].backend, BACKEND);
    }

    #[tokio::test]
    async fn generic_chips_are_listed_only_when_the_device_answers() {
        let ch340 = vec![usb("COM7", 0x1a86, 0x7523, None)];
        let silent = Mock::new(|_| None);
        let p = provider(&silent, ch340.clone());
        assert_eq!(p.discover(DeviceKind::Rotator).await.unwrap().len(), 0);
        assert_eq!(silent.closed(), silent.opened());
        let cover = Mock::new(|command| {
            (command
                == "
")
            .then(|| {
                "WandererCoverV4A1A0A270A0A12A0A0A
"
                .to_owned()
            })
        });
        let found = provider(&cover, ch340.clone())
            .discover(DeviceKind::FlatDevice)
            .await
            .unwrap();
        assert_eq!(ids(&found), ["serial:wanderercover:COM7"]);
        let turner = Mock::new(|command| {
            (command
                == "1500001
")
            .then(|| "WandererRotatorMiniA1A0A0A0A".to_owned())
        });
        let found = provider(&turner, ch340)
            .discover(DeviceKind::Rotator)
            .await
            .unwrap();
        assert_eq!(ids(&found), ["serial:wandererrotator:COM7"]);
    }

    #[tokio::test]
    async fn a_connected_nitecrawler_serves_both_slots_without_probing() {
        let (mock, _) = fake::device();
        let p = provider(&mock, vec![usb("COM8", 0x0403, 0x6015, Some("DO01"))]);
        for kind in [DeviceKind::Focuser, DeviceKind::Rotator] {
            let found = p.discover(kind).await.unwrap();
            assert_eq!(ids(&found), ["serial:nitecrawler:COM8"]);
        }
        let held = nitecrawler::connect("COM8", &p.open, &p.registry).unwrap();
        let opened = mock.opened();
        let found = p.discover(DeviceKind::Rotator).await.unwrap();
        assert_eq!(ids(&found), ["serial:nitecrawler:COM8"]);
        assert_eq!(mock.opened(), opened);
        drop(held);
    }

    #[tokio::test]
    async fn both_halves_connect_and_share_the_port() {
        let (mock, _) = fake::device();
        let p = provider(&mock, Vec::new());
        let ct = ferrosky_core::CancellationToken::new();
        let actor = |kind| {
            let d = p.resolve(kind, "serial:nitecrawler:COM8").unwrap();
            let mut ctx = ActorCtx::new(kind, d);
            ctx.poll_interval = std::time::Duration::from_secs(3600);
            ctx
        };
        let AnyHandle::Focuser(focuser) = p.open(actor(DeviceKind::Focuser)).await.unwrap() else {
            panic!("not a focuser");
        };
        let AnyHandle::Rotator(turner) = p.open(actor(DeviceKind::Rotator)).await.unwrap() else {
            panic!("not a rotator");
        };
        focuser.connect(&ct).await.unwrap();
        turner.connect(&ct).await.unwrap();
        assert_eq!(mock.opened(), 1);
        focuser
            .disconnect(ferrosky_equipment::DisconnectReason::User)
            .await
            .unwrap();
        assert_eq!(mock.closed(), 0);
        turner
            .disconnect(ferrosky_equipment::DisconnectReason::User)
            .await
            .unwrap();
        assert_eq!(mock.closed(), 1);
    }

    #[test]
    fn resolves_manual_ports_and_claims_the_port() {
        let p = SerialProvider::with_scanner(Vec::new);
        let d = p
            .resolve(DeviceKind::FlatDevice, "serial:artesky:/dev/ttyACM0")
            .unwrap();
        assert_eq!(d.name, "Artesky Flat Box (/dev/ttyACM0)");
        let com = p
            .resolve(DeviceKind::FlatDevice, "serial:artesky:COM8")
            .unwrap();
        assert_eq!(p.claim_key(&com).as_deref(), Some("serial:COM8"));
        let claim = |kind| {
            let d = p.resolve(kind, "serial:nitecrawler:COM9").unwrap();
            p.claim_key(&d).unwrap()
        };
        assert_eq!(claim(DeviceKind::Focuser), "serial:COM9#focuser");
        assert_eq!(claim(DeviceKind::Rotator), "serial:COM9#rotator");
        for (kind, id) in [
            (DeviceKind::FlatDevice, "serial:unknown:COM1"),
            (DeviceKind::FlatDevice, "serial:alnitak:"),
            (DeviceKind::Switch, "serial:alnitak:COM1"),
            (DeviceKind::Focuser, "serial:wandererrotator:COM1"),
            (DeviceKind::FlatDevice, "serial:nitecrawler:COM1"),
        ] {
            assert!(p.resolve(kind, id).is_none(), "{id}");
        }
    }
}
