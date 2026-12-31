// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Interlocks between the dome or roof, the mount and the safety monitor.

use crate::validate::{Violation, push};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Longest time the sky must stay safe before the dome opens again (minutes).
pub const REOPEN_DELAY_MAX_MIN: u32 = 240;

/// Interlocks of a dome or a roll-off roof; all off by default.
///
/// They hold for the shutter commands of a person, of a sequence and of the observatory jobs.
/// Two rules need no setting: a connected safety monitor that does not report safe always
/// prevents opening, and a shutter that is already where it should be is left alone. A mount
/// that is not connected counts as not parked, because its position is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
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
    /// Let a sequence go on by itself after unsafe conditions: open the dome that `closeOnUnsafe`
    /// closed, unpark the mount, center the target and guide again. Without it the sequence ends
    /// before the next light frame.
    pub reopen_after_unsafe: bool,
    /// How long conditions must stay safe before the dome opens again (minutes).
    #[schema(minimum = 0, maximum = 240)]
    pub reopen_delay_min: u32,
    /// `observatory.secure` leaves the dome open when the mount is not parked and this instance may
    /// not move it. Without it the dome closes, as long as `requireParkedMount` allows it.
    pub stay_open_with_read_only_mount: bool,
}

impl DomeSafetySettings {
    pub(crate) fn validate(self, path: &str, out: &mut Vec<Violation>) {
        if self.reopen_delay_min > REOPEN_DELAY_MAX_MIN {
            push(
                out,
                &format!("{path}/reopenDelayMin"),
                format!("must be at most {REOPEN_DELAY_MAX_MIN}"),
            );
        }
    }
}

impl Default for DomeSafetySettings {
    fn default() -> Self {
        Self {
            close_on_unsafe: false,
            park_mount_before_closing: false,
            require_parked_mount: false,
            require_safety_monitor: false,
            require_open_to_unpark: false,
            park_dome_before_shutter: false,
            home_before_parking: false,
            reopen_after_unsafe: false,
            reopen_delay_min: 10,
            stay_open_with_read_only_mount: false,
        }
    }
}
