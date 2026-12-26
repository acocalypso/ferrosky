// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI property vectors exposed by the read API.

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
}
