// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! System metrics, platform capabilities and serial interface DTOs.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Latest system metrics. Unavailable readings are omitted.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemMetricsDto {
    /// UTC time of the CPU and memory sample, when those readings are available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampled_at: Option<Timestamp>,
    /// Daemon process CPU usage. One fully occupied logical CPU is 100%.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_cpu_percent: Option<f32>,
    /// Resident memory of the daemon process, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_resident_memory_bytes: Option<u64>,
    /// Total physical host memory, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_total_memory_bytes: Option<u64>,
    /// Physical host memory that programs can still use, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_available_memory_bytes: Option<u64>,
    /// CPU usage of the whole host. All logical CPUs fully occupied are 100%.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_cpu_percent: Option<f32>,
    /// Where saved images go and how much room is left there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<ImageStorageDto>,
    /// Latest measurements from the slower disk and temperature probes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<HardwareMetricsDto>,
}

/// Latest disk and temperature readings provided by the host.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HardwareMetricsDto {
    /// UTC time of the disk and temperature sample.
    pub sampled_at: Timestamp,
    /// Mounted volumes for which storage readings are available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<DiskMetricsDto>>,
    /// Temperature sensors with valid readings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperatures: Option<Vec<TemperatureMetricsDto>>,
}

/// The folder of saved images and the volume it lies on.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImageStorageDto {
    /// The folder new images go to now.
    pub directory: String,
    /// Why they go there.
    #[serde(default)]
    pub source: ImageFolderSource,
    /// The folder of the active profile while it cannot be used, for example because its drive is
    /// not attached. Images go to `directory` until it is back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    /// Total capacity of the volume.
    pub total_bytes: u64,
    /// Capacity available to the daemon.
    pub available_bytes: u64,
}

/// Why images go to a folder.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ImageFolderSource {
    /// The active profile names the folder.
    Profile,
    /// A USB drive is attached.
    Drive,
    /// The default folder of this computer.
    Default,
    /// A reason this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Capacity of a mounted volume, in bytes.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiskMetricsDto {
    /// Where the volume is mounted.
    pub mount_point: String,
    /// Total capacity of the volume.
    pub total_bytes: u64,
    /// Capacity available to the daemon.
    pub available_bytes: u64,
}

/// One component temperature measurement.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TemperatureMetricsDto {
    /// Component or sensor label supplied by the operating system.
    pub label: String,
    /// Temperature in degrees Celsius.
    pub temperature_c: f32,
}

/// Practise with simulated devices.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PracticeRequest {
    /// `true` fills the empty equipment slots with simulated devices, `false` removes them.
    pub enabled: bool,
}

/// Platform capabilities and deployment settings for the current instance.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Each flag independently describes a capability.
pub struct SystemCapabilitiesDto {
    /// Whether simulator devices were enabled at startup.
    pub simulator_enabled: bool,
    /// Whether a client switched the simulated devices on with `PUT /system/practice`. `false`
    /// with an enabled simulator means the command line or the configuration file did.
    #[serde(default)]
    pub practice: bool,
    /// Whether the daemon registered its network Alpaca backend.
    pub alpaca_enabled: bool,
    /// Whether the daemon registered the local Windows ASCOM backend.
    pub ascom_enabled: bool,
    /// Whether the API listener is configured for TLS.
    pub tls_enabled: bool,
    /// Whether this instance is configured to advertise itself via mDNS.
    pub mdns_enabled: bool,
    /// Whether the current platform supports system metrics.
    pub system_metrics_supported: bool,
    /// Whether the current platform supports serial enumeration.
    pub serial_ports_supported: bool,
    /// Notification channel kinds this build can send to (`ntfy`, `pushover`, `discord`,
    /// `webhook`; `email` when built with that feature). Empty on a daemon that predates M14.
    #[serde(default)]
    pub notification_channels: Vec<String>,
    /// GNSS source kinds this build can read (`nmeaSerial`, `gpsd`). Empty on a daemon that
    /// predates M14.
    #[serde(default)]
    pub gnss_sources: Vec<String>,
    /// Planetarium programs this build can read (`stellarium`, `cartesDuCiel`, `theSkyX`,
    /// `hnsky`, `c2a`). Empty on a daemon that predates M14 wave 3.
    #[serde(default)]
    pub planetarium_sources: Vec<String>,
    /// Whether the daemon serves MCP at `/mcp` (built with the `mcp` feature and `[mcp] enabled`).
    /// False on a daemon that predates M14 wave 4.
    #[serde(default)]
    pub mcp_enabled: bool,
    /// Whether the daemon serves live stacking (`/livestack/*`). Always true on a daemon that
    /// has it; false (the default) on a daemon that predates M14 wave 6.
    #[serde(default)]
    pub livestack_available: bool,
    /// Whether the daemon hosts plugins (`/plugins/*`, P1). Always true on a daemon that has the
    /// plugin host; false (the default) on an older daemon.
    #[serde(default)]
    pub plugins_available: bool,
    /// Version of the plugin channel protocol the daemon speaks (starts at 1); 0 on a daemon
    /// without plugins.
    #[serde(default)]
    pub plugin_protocol: u32,
    /// Whether an admin client may ask this computer to shut down or restart
    /// (`POST /system/host/shutdown` and `/system/host/reboot`). The operating system can still
    /// refuse. False on a daemon that predates this field.
    #[serde(default)]
    pub host_power: bool,
}

/// How the daemon came to know the caller of a request.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PrincipalKindDto {
    /// A valid bearer token.
    Token,
    /// A local request without a token, trusted because of `[security] trustLoopback`.
    Loopback,
    /// An MCP caller without a token, capped to `[mcp] tokenlessScope`.
    Tokenless,
}

/// The identity the daemon applies to the caller of `GET /system/principal`. Never holds a secret.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PrincipalDto {
    /// Token name, or `loopback`.
    pub name: String,
    /// Granted scope.
    pub scope: crate::Scope,
    /// How the caller authenticated.
    pub kind: PrincipalKindDto,
}

/// Serial interface connection type.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SerialPortKind {
    /// USB-to-serial or native USB serial interface.
    Usb,
    /// Bluetooth serial interface.
    Bluetooth,
    /// PCI serial interface.
    Pci,
    /// The operating system did not report a connection type.
    Unknown,
}

/// One interface found by the operating system.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortDto {
    /// Platform path or port name, such as `/dev/ttyUSB0` or `COM3`.
    pub name: String,
    /// Type of interface.
    pub kind: SerialPortKind,
    /// USB vendor identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<u16>,
    /// USB product identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_id: Option<u16>,
    /// Manufacturer name reported by the operating system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Product name reported by the operating system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    /// Serial number reported by the operating system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

/// Latest serial interface scan. An empty list means the scan found no interfaces.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortsDto {
    /// UTC time of the latest scan, when it succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampled_at: Option<Timestamp>,
    /// Interfaces from that scan, omitted when a scan is unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<SerialPortDto>>,
}
