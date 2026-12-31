// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI property vectors exposed by the read API.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// An advertised INDI property and its latest cached members.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndiVectorDto {
    /// Driver-reported device identifier.
    pub device: String,
    /// Protocol vector name within the device.
    pub name: String,
    /// INDI display label.
    pub label: Option<String>,
    /// INDI control panel group.
    pub group: Option<String>,
    /// Member kind (number, switch, text, light or blob).
    pub kind: String,
    /// Vector state (Idle, Ok, Busy or Alert).
    pub state: String,
    /// Driver permissions (ro, wo or rw), when advertised.
    pub permission: Option<String>,
    /// Selection rule for switch vectors.
    pub rule: Option<String>,
    /// Driver-suggested timeout in seconds.
    pub timeout: Option<f64>,
    /// Driver timestamp as received on the INDI connection.
    pub timestamp: Option<String>,
    /// Members in advertised order.
    pub members: Vec<IndiMemberDto>,
}

/// One scalar member or BLOB metadata in an INDI vector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndiMemberDto {
    /// Protocol member name.
    pub name: String,
    /// INDI display label.
    pub label: Option<String>,
    /// Current scalar value. Write-only values and binary payloads are omitted.
    pub value: Option<IndiScalarDto>,
    /// Display or BLOB format, when advertised.
    pub format: Option<String>,
    /// Driver-reported number minimum.
    pub min: Option<f64>,
    /// Driver-reported number maximum.
    pub max: Option<f64>,
    /// Driver-reported number step.
    pub step: Option<f64>,
    /// Advertised binary payload size in bytes.
    pub bytes: Option<usize>,
}

/// A scalar INDI member value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum IndiScalarDto {
    /// Numeric value.
    Number(f64),
    /// Switch state.
    Switch(bool),
    /// Text or light state.
    Text(String),
}

/// An entry in the daemon host's INDI driver catalogue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndiDriverDto {
    /// Driver executable basename.
    pub id: String,
    /// Driver or device display name.
    pub name: String,
    /// Catalogue device family.
    pub family: String,
    /// Manufacturer if supplied by the catalogue.
    pub manufacturer: Option<String>,
    /// Installed catalogue entry's version.
    pub version: Option<String>,
    /// Whether the driver executable is installed.
    pub installed: bool,
    /// Every product the catalogue lists for this driver, for a search by model.
    #[serde(default)]
    pub models: Vec<String>,
    /// Attached USB devices that need this driver: no other driver for them is installed.
    #[serde(default)]
    pub suggested_for: Vec<String>,
    /// Attached USB serial adapters that this driver may belong to. The adapter does not say what
    /// it is connected to, so the user has to choose.
    #[serde(default)]
    pub possible_for: Vec<String>,
    /// Package of the distribution that installs the driver, where it is known and missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

/// Who owns the INDI server process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum IndiServerMode {
    /// Connect to an existing independent server.
    Remote,
    /// Run a private server on the daemon host.
    Managed,
}

/// An INDI endpoint and its optional managed driver set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndiServerConfigDto {
    /// Server lifecycle mode.
    pub mode: IndiServerMode,
    /// DNS host or IP address. Managed mode uses 127.0.0.1.
    pub host: String,
    /// INDI control port.
    pub port: u16,
    /// Installed catalogue driver IDs, empty for remote mode.
    #[serde(default)]
    pub drivers: Vec<String>,
    /// Serial port per driver ID. A driver without an entry searches the ports by itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<String, String>,
}

/// Saved INDI settings and the current connection state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndiServerDto {
    /// Server selected by the active profile or daemon configuration.
    pub configured: Option<IndiServerConfigDto>,
    /// Whether the daemon has started a control session.
    pub running: bool,
    /// Active endpoint and driver set. May differ from the saved settings.
    pub active: Option<IndiServerConfigDto>,
    /// Whether the daemon host supports starting a managed server.
    pub managed_supported: bool,
    /// What the daemon host has installed and what to do next.
    #[serde(default)]
    pub setup: IndiSetupDto,
}

/// The INDI installation of the daemon host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndiSetupDto {
    /// Whether the program `indiserver` is installed.
    pub server_installed: bool,
    /// Command that installs `indiserver` on this system. Absent when it is installed or the
    /// system is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    /// Port of another INDI server that already answers on the daemon host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_server_port: Option<u16>,
    /// Drivers of the running private server that found no device, usually because it is not
    /// attached or has no power.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub silent_drivers: Vec<String>,
    /// Settings that fit this host, while nothing is configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<IndiServerConfigDto>,
}
