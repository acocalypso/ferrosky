// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device identity and summaries.

use ferrosky_core::kind::DeviceKind;
use serde::{Deserialize, Serialize};

use crate::claims::ClaimOwner;

/// Identity of a discoverable device. `id` has the form `<backend>:<backend-specific>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescriptor {
    /// Stable ID, e.g. `sim:camera` or `alpaca:192.168.1.5:11111:camera:0`.
    pub id: String,
    /// Driver-reported name.
    pub name: String,
    /// Name shown to the user.
    pub display_name: String,
    /// Longer description.
    pub description: String,
    /// Driver identification.
    pub driver_info: String,
    /// Driver version string.
    pub driver_version: String,
    /// Backend key (`sim`, `ascom`, `alpaca`, `indi`, ...), the prefix of `id`.
    pub backend: String,
    /// Slot kind this descriptor is offered for.
    pub kind: DeviceKind,
    /// Whether the driver has a native setup dialog.
    pub has_setup_dialog: bool,
    /// Names of driver-specific actions.
    pub supported_actions: Vec<String>,
    /// Current owner of a claimed physical device, when reported in discovery.
    #[serde(default)]
    pub claimed_by: Option<ClaimOwner>,
    /// The device is opened read-only: reads and polling work, every write is refused with
    /// `PeerReadOnly`. Set by the manager for read-only opens and by mirroring backends
    /// (`peer:mount`); `serde` default `false` keeps older documents loadable.
    #[serde(default)]
    pub read_only: bool,
    /// The backend offers this connection because one of its devices may sit behind it, but
    /// nothing says so. It is checked when the user connects.
    #[serde(default)]
    pub unverified: bool,
}

impl DeviceDescriptor {
    /// Descriptor with `display_name = name` and empty optional fields.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        backend: impl Into<String>,
        kind: DeviceKind,
    ) -> Self {
        let name = name.into();
        Self {
            id: id.into(),
            display_name: name.clone(),
            name,
            description: String::new(),
            driver_info: String::new(),
            driver_version: String::new(),
            backend: backend.into(),
            kind,
            has_setup_dialog: false,
            supported_actions: Vec::new(),
            claimed_by: None,
            read_only: false,
            unverified: false,
        }
    }
}

/// Why a device was disconnected.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DisconnectReason {
    /// Requested by a client.
    User,
    /// The device or connection was lost.
    Lost,
    /// The daemon is shutting down.
    Shutdown,
}

/// One-line summary of a slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    /// Slot kind.
    pub kind: DeviceKind,
    /// Whether a device is connected.
    pub connected: bool,
    /// Connected (or selected) device ID.
    pub device_id: Option<String>,
    /// Connected device name.
    pub name: Option<String>,
    /// Whether the actor faulted (panicked).
    pub faulted: bool,
}
