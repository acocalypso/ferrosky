// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Interlocks between the dome or roof, the mount and the safety monitor.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Interlocks of a dome or a roll-off roof; all off by default.
///
/// They hold for the shutter commands of a person, of a sequence and of the observatory jobs.
/// Two rules need no setting: a connected safety monitor that does not report safe always
/// prevents opening, and a shutter that is already where it should be is left alone. A mount
/// that is not connected counts as not parked, because its position is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent interlocks, each its own switch.
pub struct DomeSafetySettings {
    /// Close the shutter when the safety monitor reports unsafe. A running job of the dome (and
    /// of the mount, when it has to be parked first) is cancelled for it.
    pub close_on_unsafe: bool,
    /// Park the mount before the shutter closes. Following stops.
    pub park_mount_before_closing: bool,
    /// Move the shutter only while the mount is parked. For roofs that would hit the telescope.
    pub require_parked_mount: bool,
    /// Open only with a connected safety monitor.
    pub require_safety_monitor: bool,
    /// Unpark the mount only while the shutter reports open.
    pub require_open_to_unpark: bool,
    /// Park the dome before the shutter moves, for domes that power the shutter only there.
    /// Following stops.
    pub park_dome_before_shutter: bool,
    /// Find the home position of the dome before parking it.
    pub home_before_parking: bool,
}
