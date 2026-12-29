// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Attached USB hardware and matching driver suggestions.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Driver family used to reach attached hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum UsbDriverBackend {
    /// Vendor SDK or an operating-system serial interface.
    Native,
    /// An INDI executable.
    Indi,
    /// A registered Windows ASCOM driver.
    Ascom,
}

/// One driver candidate for a detected USB device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsbDriverCandidateDto {
    /// Driver name.
    pub name: String,
    /// Driver family.
    pub backend: UsbDriverBackend,
    /// Whether the corresponding library, executable or registry entry is present.
    pub installed: bool,
    /// How to install or configure the driver.
    pub install: String,
    /// Stable id of the same advice, for a text in the reader's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_reason: Option<String>,
    /// Values for that text.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub install_args: BTreeMap<String, String>,
    /// ID of an INDI driver, as in `GET /indi/drivers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

/// Attached USB hardware seen by the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsbDeviceDto {
    /// Stable identifier for the attachment.
    pub id: String,
    /// USB vendor ID.
    pub vendor_id: u16,
    /// USB product ID.
    pub product_id: u16,
    /// Manufacturer reported by the operating system, when available.
    pub manufacturer: Option<String>,
    /// Product reported by the operating system, when available.
    pub product: Option<String>,
    /// Reported USB serial number, when available.
    pub serial_number: Option<String>,
    /// Driver candidates. An empty list means no catalog match.
    pub candidates: Vec<UsbDriverCandidateDto>,
}
