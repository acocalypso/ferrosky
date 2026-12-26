// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The switch of the optional web interface.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `GET /system/web`: state and addresses of the web interface.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four independent facts of the wire format"
)]
pub struct WebInterfaceDto {
    /// The browser client is installed with this daemon.
    pub available: bool,
    /// The daemon serves the web interface.
    pub enabled: bool,
    /// The choice to open the port to the network when the daemon listens on this computer only.
    pub network: bool,
    /// The daemon's own configuration already accepts connections from the network, whatever
    /// `network` says.
    pub network_always: bool,
    /// Address for a browser on the daemon's computer. Empty while the interface is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_url: Option<String>,
    /// Addresses for other devices, the most likely one first. Empty while none can connect.
    pub network_urls: Vec<String>,
    /// Why a network address could not be opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `PUT /system/web`: switch the web interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebInterfaceRequest {
    /// Serve the web interface.
    pub enabled: bool,
    /// Accept other devices on the network. Keeps the current choice when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<bool>,
}
