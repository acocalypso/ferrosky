// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ferrosky equipment provider for a remote INDI server.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_camera, spawn_dome,
    spawn_filter_wheel, spawn_flat_device, spawn_focuser, spawn_mount, spawn_rotator,
    spawn_safety_monitor, spawn_switch, spawn_weather,
};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::camera::IndiCamera;
use crate::capture::CameraChannel;
use crate::client::ControlClient;
use crate::connection::TransportSettings;
use crate::discovery::{DeviceInfo, device_for_driver, devices};
use crate::mount::IndiMount;
use crate::observatory::{FlatDevice, SafetyMonitor, SwitchHub, Weather};
use crate::optics::{FilterWheel, Focuser};
use crate::positioning::{Dome, Rotator};
use crate::property::PropertyStore;
use crate::recovery::RemoteSession;

const CONTROL_FRAME_LIMIT: usize = 1024 * 1024;

/// Longest wait for a slow server to announce its devices.
const DISCOVERY_LIMIT: Duration = Duration::from_secs(3);

/// Configuration for a remote INDI server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IndiConfig {
    /// IP address and TCP port of the INDI server.
    pub server: SocketAddr,
    /// Deadline for opening the control connection.
    pub timeout_ms: u64,
    /// Quiet time after the last new property before listing devices.
    pub discovery_ms: u64,
    /// Start a private Linux INDI server with these drivers.
    pub managed: Option<IndiManagedConfig>,
    /// Serial port per driver executable, instead of the port the driver finds by itself.
    pub ports: BTreeMap<String, String>,
}

/// Configuration for an instance-managed Linux INDI server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IndiManagedConfig {
    /// The `indiserver` executable.
    pub executable: PathBuf,
    /// Driver executables to load and restore after server loss.
    pub drivers: Vec<String>,
}

impl Default for IndiManagedConfig {
    fn default() -> Self {
        Self {
            executable: "indiserver".into(),
            drivers: Vec::new(),
        }
    }
}

impl Default for IndiConfig {
    fn default() -> Self {
        Self {
            server: SocketAddr::from((Ipv4Addr::LOCALHOST, 7624)),
            timeout_ms: 5000,
            discovery_ms: 350,
            managed: None,
            ports: BTreeMap::new(),
        }
    }
}

/// Serves the supported INDI equipment classes through one shared control connection.
pub struct IndiProvider {
    config: IndiConfig,
    #[cfg(target_os = "linux")]
    runtime: Option<PathBuf>,
    session: Mutex<Option<ControlClient>>,
}

impl IndiProvider {
    /// Validates configuration. The control connection opens on the first discovery or open.
    pub fn new(config: &IndiConfig) -> DeviceResult<Self> {
        Self::build(config, None)
    }

    /// Supplies the daemon-owned runtime directory for managed server mode.
    pub fn new_in(config: &IndiConfig, runtime: &Path) -> DeviceResult<Self> {
        Self::build(config, Some(runtime))
    }

    fn build(config: &IndiConfig, runtime: Option<&Path>) -> DeviceResult<Self> {
        if config.server.port() == 0 || config.server.ip().is_unspecified() {
            return Err(DeviceError::invalid(
                "INDI server requires a concrete address and nonzero port",
            ));
        }
        if config.timeout_ms == 0 || config.discovery_ms == 0 {
            return Err(DeviceError::invalid("INDI timeouts must be positive"));
        }
        if let Some(managed) = &config.managed {
            if !cfg!(target_os = "linux") {
                return Err(DeviceError::not_supported(
                    "managed INDI server on this platform",
                ));
            }
            if runtime.is_none()
                || config.server.ip() != Ipv4Addr::LOCALHOST
                || managed.executable.as_os_str().is_empty()
            {
                return Err(DeviceError::invalid(
                    "managed INDI requires an instance directory, executable and IPv4 loopback address",
                ));
            }
        }
        Ok(Self {
            config: config.clone(),
            #[cfg(target_os = "linux")]
            runtime: runtime.map(Path::to_path_buf),
            session: Mutex::new(None),
        })
    }

    /// Closes the control connection and stops an owned local server.
    pub async fn stop(&self) {
        let _ = self.stop_checked().await;
    }

    /// Open the control session now instead of waiting for the first discovery.
    pub async fn start(&self) -> DeviceResult<()> {
        self.control().await.map(|_| ())
    }

    /// Whether the server has a live control worker.
    pub async fn is_running(&self) -> bool {
        self.session
            .lock()
            .await
            .as_ref()
            .is_some_and(|control| !control.is_stopped())
    }

    /// Close the worker and report errors while waiting for an owned server to stop.
    pub async fn stop_checked(&self) -> DeviceResult<()> {
        let mut session = self.session.lock().await;
        if let Some(control) = session.take().filter(|control| !control.is_stopped()) {
            control.stop().await.map_err(control_error)?;
        }
        Ok(())
    }

    /// Reads properties already received from the server without opening a connection.
    pub async fn cached_properties(&self, device: Option<&str>) -> DeviceResult<PropertyStore> {
        let control = self.session.lock().await.clone();
        let Some(control) = control.filter(|client| !client.is_stopped()) else {
            return Ok(PropertyStore::new());
        };
        let snapshot = control.snapshot(device).await.map_err(control_error)?;
        Ok(snapshot.map_or_else(PropertyStore::new, |snapshot| snapshot.properties))
    }

    /// Drivers of a running private server that have not announced a device, for example because
    /// it is not attached.
    pub async fn silent_drivers(&self) -> DeviceResult<Vec<String>> {
        let Some(managed) = &self.config.managed else {
            return Ok(Vec::new());
        };
        if !self.is_running().await {
            return Ok(Vec::new());
        }
        let properties = self.cached_properties(None).await?;
        Ok(managed
            .drivers
            .iter()
            .filter(|driver| device_for_driver(&properties, driver).is_none())
            .cloned()
            .collect())
    }

    async fn control(&self) -> DeviceResult<ControlClient> {
        let mut session = self.session.lock().await;
        if let Some(control) = session.as_ref().filter(|control| !control.is_stopped()) {
            return Ok(control.clone());
        }
        if session.is_some() && self.config.managed.is_some() {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "managed INDI recovery exhausted; restart the INDI server to open a new session",
            ));
        }
        let control = self.connect().await?;
        *session = Some(control.clone());
        Ok(control)
    }

    async fn connect(&self) -> DeviceResult<ControlClient> {
        let timeout = Duration::from_millis(self.config.timeout_ms);
        #[cfg(target_os = "linux")]
        if let Some(settings) = &self.config.managed {
            use crate::managed::ServerConfig;
            use crate::managed_session::ManagedSession;
            let runtime = self
                .runtime
                .as_ref()
                .ok_or_else(|| DeviceError::invalid("managed INDI runtime directory missing"))?;
            let port = std::num::NonZeroU16::new(self.config.server.port())
                .ok_or_else(|| DeviceError::invalid("managed INDI requires a nonzero port"))?;
            let mut config = ServerConfig::new(runtime.clone(), port);
            config.program.clone_from(&settings.executable);
            let managed = ManagedSession::start(
                config,
                settings.drivers.clone(),
                CONTROL_FRAME_LIMIT,
                timeout,
            )
            .await
            .map_err(|error| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!("could not start the managed INDI server: {error}"),
                )
                .with_source(error)
            })?;
            return Ok(ControlClient::start_managed(managed));
        }
        let connection = RemoteSession::connect(self.config.server, CONTROL_FRAME_LIMIT, timeout)
            .await
            .map_err(|error| {
                DeviceError::new(ErrorKind::Disconnected, "could not reach the INDI server")
                    .with_source(error)
            })?;
        Ok(ControlClient::start(connection))
    }

    /// Waits until devices are listed and no more properties arrive, within a limit.
    async fn announced(&self, control: &ControlClient) -> DeviceResult<PropertyStore> {
        let quiet = Duration::from_millis(self.config.discovery_ms);
        let deadline = Instant::now() + DISCOVERY_LIMIT.max(quiet);
        let mut known = 0;
        loop {
            let snapshot = control.snapshot(None).await.map_err(control_error)?;
            let count = snapshot
                .as_ref()
                .map_or(0, |snapshot| snapshot.properties.iter().count());
            if (count > 0 && count == known) || Instant::now() >= deadline {
                return snapshot.map(|snapshot| snapshot.properties).ok_or_else(|| {
                    DeviceError::new(ErrorKind::Disconnected, "the INDI server is recovering")
                });
            }
            known = count;
            tokio::time::sleep(quiet).await;
        }
    }

    fn prefix(&self) -> String {
        format!("indi:{}/", self.config.server)
    }

    /// The serial port the user chose for the driver of `device`, if any.
    async fn transport(
        &self,
        control: &ControlClient,
        device: &str,
    ) -> DeviceResult<TransportSettings> {
        if self.config.ports.is_empty() {
            return Ok(TransportSettings::Current);
        }
        let snapshot = control
            .snapshot(Some(device))
            .await
            .map_err(control_error)?;
        Ok(snapshot
            .and_then(|snapshot| {
                self.config
                    .ports
                    .iter()
                    .find(|(driver, _)| {
                        crate::discovery::device_for_driver(&snapshot.properties, driver).is_some()
                    })
                    .map(|(_, port)| TransportSettings::Serial {
                        port: Some(port.clone()),
                        baud: None,
                        auto_search: false,
                    })
            })
            .unwrap_or_default())
    }

    async fn open_actor(&self, ctx: ActorCtx) -> DeviceResult<AnyHandle> {
        let prefix = self.prefix();
        let device = ctx
            .descriptor
            .id
            .strip_prefix(&prefix)
            .filter(|device| !device.is_empty())
            .ok_or_else(|| DeviceError::invalid("INDI descriptor belongs to another server"))?
            .to_owned();
        let control = self.control().await?;
        let settings = self.transport(&control, &device).await?;
        Ok(match ctx.kind {
            DeviceKind::Mount => AnyHandle::Mount(spawn_mount(
                IndiMount::new(control, device, ctx.clock.clone(), settings),
                ctx,
            )),
            DeviceKind::Focuser => {
                AnyHandle::Focuser(spawn_focuser(Focuser::new(control, device, settings), ctx))
            }
            DeviceKind::FilterWheel => AnyHandle::FilterWheel(spawn_filter_wheel(
                FilterWheel::new(control, device, settings),
                ctx,
            )),
            DeviceKind::Rotator => {
                AnyHandle::Rotator(spawn_rotator(Rotator::new(control, device, settings), ctx))
            }
            DeviceKind::Dome => {
                AnyHandle::Dome(spawn_dome(Dome::new(control, device, settings), ctx))
            }
            DeviceKind::FlatDevice => AnyHandle::FlatDevice(spawn_flat_device(
                FlatDevice::new(control, device, settings),
                ctx,
            )),
            DeviceKind::SafetyMonitor => AnyHandle::SafetyMonitor(spawn_safety_monitor(
                SafetyMonitor::new(control, device, settings),
                ctx,
            )),
            DeviceKind::Switch => {
                AnyHandle::Switch(spawn_switch(SwitchHub::new(control, device, settings), ctx))
            }
            DeviceKind::Weather => {
                AnyHandle::Weather(spawn_weather(Weather::new(control, device, settings), ctx))
            }
            DeviceKind::Camera | DeviceKind::GuideCamera => {
                let snapshot = control
                    .snapshot(Some(&device))
                    .await
                    .map_err(control_error)?;
                let channel = if ctx.kind == DeviceKind::GuideCamera
                    && snapshot.as_ref().is_some_and(|snapshot| {
                        ["CCD2", "GUIDER_EXPOSURE"]
                            .iter()
                            .any(|name| snapshot.properties.get(&device, name).is_some())
                    }) {
                    CameraChannel::Guide
                } else {
                    CameraChannel::Primary
                };
                let camera = IndiCamera::new(
                    control,
                    self.config.server,
                    device,
                    channel,
                    ctx.frame_pool.clone(),
                );
                AnyHandle::Camera(spawn_camera(camera, ctx))
            }
            DeviceKind::Guider => return Err(DeviceError::not_supported("INDI equipment slot")),
        })
    }
}

impl DeviceProvider for IndiProvider {
    fn backend(&self) -> &'static str {
        "indi"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if interface(kind).is_none() {
                return Ok(Vec::new());
            }
            let control = self.control().await?;
            let properties = self.announced(&control).await?;
            Ok(describe(&properties, &self.prefix(), kind))
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        descriptor
            .id
            .starts_with(&self.prefix())
            .then(|| claim_key(descriptor))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(self.open_actor(ctx))
    }
}

/// Claim key of one function of an INDI device.
///
/// A driver can serve several slots at once, such as a mount with a focuser or a weather
/// station that is also the safety monitor. Both camera slots share a key, because they can
/// expose the same sensor.
#[must_use]
pub fn claim_key(descriptor: &DeviceDescriptor) -> String {
    match descriptor.kind {
        DeviceKind::Camera | DeviceKind::GuideCamera => descriptor.id.clone(),
        kind => format!("{}#{}", descriptor.id, kind.api_path()),
    }
}

fn interface(kind: DeviceKind) -> Option<u32> {
    match kind {
        DeviceKind::Mount => Some(1 << 0),
        DeviceKind::Camera | DeviceKind::GuideCamera => Some(1 << 1),
        DeviceKind::Focuser => Some(1 << 3),
        DeviceKind::FilterWheel => Some(1 << 4),
        DeviceKind::Dome => Some(1 << 5),
        DeviceKind::Weather | DeviceKind::SafetyMonitor => Some(1 << 7),
        DeviceKind::FlatDevice => Some((1 << 9) | (1 << 10)),
        DeviceKind::Rotator => Some(1 << 12),
        // Auxiliary, digital output, input and power devices.
        DeviceKind::Switch => Some((1 << 15) | (1 << 16) | (1 << 17) | (1 << 18)),
        DeviceKind::Guider => None,
    }
}

fn describe(properties: &PropertyStore, prefix: &str, kind: DeviceKind) -> Vec<DeviceDescriptor> {
    let Some(mask) = interface(kind) else {
        return Vec::new();
    };
    devices(properties)
        .filter(|device| device.interfaces.is_some_and(|flags| flags & mask != 0))
        .map(|device| describe_device(device, prefix, kind))
        .collect()
}

fn describe_device(device: DeviceInfo<'_>, prefix: &str, kind: DeviceKind) -> DeviceDescriptor {
    let mut result = DeviceDescriptor::new(
        format!("{prefix}{}", device.device),
        device.device,
        "indi",
        kind,
    );
    device
        .executable
        .or(device.name)
        .unwrap_or_default()
        .clone_into(&mut result.driver_info);
    device
        .version
        .unwrap_or_default()
        .clone_into(&mut result.driver_version);
    result
}

fn control_error(error: crate::client::ClientError) -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        "the INDI control connection stopped",
    )
    .with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};

    #[test]
    fn describes_the_advertised_mount_with_a_stable_identity() {
        let mut store = PropertyStore::new();
        let wire = br#"<defTextVector device="Combined Rig" name="DRIVER_INFO"><defText name="DRIVER_EXEC">indi_rig</defText><defText name="DRIVER_INTERFACE">11</defText></defTextVector>"#;
        let ServerMessage::Define(definition) = decode(wire, 0).unwrap() else {
            panic!("expected definition")
        };
        store.define(definition);
        let prefix = "indi:127.0.0.1:7624/";
        let mount = describe(&store, prefix, DeviceKind::Mount);
        assert_eq!(mount[0].id, "indi:127.0.0.1:7624/Combined Rig");
        assert_eq!(mount[0].driver_info, "indi_rig");
        assert_eq!(describe(&store, prefix, DeviceKind::Weather), []);
    }

    #[test]
    fn relay_input_and_power_devices_are_switches() {
        for (bit, found) in [(14, 0), (15, 1), (16, 1), (17, 1), (18, 1)] {
            let mut store = PropertyStore::new();
            let wire = format!(
                r#"<defTextVector device="Box" name="DRIVER_INFO"><defText name="DRIVER_INTERFACE">{}</defText></defTextVector>"#,
                1 << bit
            );
            let ServerMessage::Define(definition) = decode(wire.as_bytes(), 0).unwrap() else {
                panic!("expected definition")
            };
            store.define(definition);
            assert_eq!(describe(&store, "indi:h/", DeviceKind::Switch).len(), found);
        }
    }

    #[tokio::test]
    async fn discovery_waits_for_a_server_that_announces_slowly() {
        use tokio::io::AsyncWriteExt;
        const MOUNT: &[u8] = br#"<defTextVector device="Mount" name="DRIVER_INFO" state="Ok" perm="ro"><defText name="DRIVER_INTERFACE">1</defText></defTextVector>"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = IndiProvider::new(&IndiConfig {
            server: listener.local_addr().unwrap(),
            discovery_ms: 50,
            ..IndiConfig::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
            socket.write_all(MOUNT).await.unwrap();
            socket
        });
        let found = provider.discover(DeviceKind::Mount).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Mount");
        drop(server);
        provider.stop().await;
    }

    #[test]
    fn functions_of_one_device_are_claimed_separately() {
        let key = |kind| {
            claim_key(&DeviceDescriptor::new(
                "indi:h/OnStep",
                "OnStep",
                "indi",
                kind,
            ))
        };
        assert_ne!(key(DeviceKind::Mount), key(DeviceKind::Focuser));
        assert_ne!(key(DeviceKind::Weather), key(DeviceKind::SafetyMonitor));
        assert_eq!(key(DeviceKind::Camera), key(DeviceKind::GuideCamera));
    }

    #[tokio::test]
    async fn only_the_last_slot_disconnects_a_shared_device() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const STATION: &[u8] = br#"<defTextVector device="Sky" name="DRIVER_INFO" state="Ok" perm="ro"><defText name="DRIVER_INTERFACE">128</defText></defTextVector><defSwitchVector device="Sky" name="CONNECTION" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="CONNECT">On</defSwitch><defSwitch name="DISCONNECT">Off</defSwitch></defSwitchVector>"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = IndiProvider::new(&IndiConfig {
            server: listener.local_addr().unwrap(),
            discovery_ms: 50,
            ..IndiConfig::default()
        })
        .unwrap();
        let control = {
            let connecting = provider.control();
            let (control, accepted) = tokio::join!(connecting, listener.accept());
            let (mut socket, _) = accepted.unwrap();
            socket.write_all(STATION).await.unwrap();
            tokio::spawn(async move {
                let mut sink = Vec::new();
                let _ = socket.read_to_end(&mut sink).await;
            });
            control.unwrap()
        };
        let weather = control.use_device("Sky");
        let safety = control.use_device("Sky");
        let other = control.use_device("Mount");
        assert!(!weather.release());
        assert!(safety.release());
        assert!(other.release());
        // Released uses do not count for a later connection.
        assert!(control.use_device("Sky").release());
        provider.stop().await;
    }
}
