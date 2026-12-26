// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Events emitted by actors and the manager.

use ferrosky_core::coords::{Equatorial, Horizontal};
use ferrosky_core::kind::DeviceKind;

use crate::descriptor::{DeviceDescriptor, DisconnectReason};
use crate::state::TrackingMode;

/// Target of a slew.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum SlewTarget {
    /// Equatorial coordinates.
    Equatorial(Equatorial),
    /// Horizontal coordinates.
    AltAz(Horizontal),
}

/// Filter wheel slot and name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterSlot {
    /// Slot index.
    pub slot: u16,
    /// Filter name.
    pub name: String,
}

/// Domain event of `ferrosky-equipment`; `ferrosky-app` aggregates it into its own `Event`.
#[derive(Clone, Debug, PartialEq)]
pub enum EquipmentEvent {
    /// A device connected.
    Connected {
        /// Slot.
        kind: DeviceKind,
        /// Device ID.
        device_id: String,
        /// Device name.
        name: String,
    },
    /// A device disconnected.
    Disconnected {
        /// Slot.
        kind: DeviceKind,
        /// Device ID.
        device_id: String,
        /// Why.
        reason: DisconnectReason,
    },
    /// An actor panicked.
    Faulted {
        /// Slot.
        kind: DeviceKind,
        /// Device ID.
        device_id: String,
        /// Description.
        problem: String,
    },
    /// The snapshot of a slot changed (a state event: coalesce per kind). Read the handle.
    StateChanged {
        /// Slot.
        kind: DeviceKind,
    },
    /// An auxiliary device's published state changed.
    AuxiliaryStateChanged {
        /// Slot.
        kind: DeviceKind,
    },
    /// The cached list of discoverable devices changed.
    AvailableChanged {
        /// Slot.
        kind: DeviceKind,
        /// New list.
        items: Vec<DeviceDescriptor>,
    },
    /// A slew started.
    SlewStarted {
        /// Target.
        target: SlewTarget,
    },
    /// A slew finished.
    SlewFinished {
        /// Position before.
        from: Equatorial,
        /// Position after.
        to: Equatorial,
    },
    /// Mount parked.
    Parked,
    /// Mount unparked.
    Unparked,
    /// Mount reached home.
    Homed,
    /// Tracking changed.
    TrackingChanged {
        /// Tracking on.
        tracking: bool,
        /// Mode.
        mode: TrackingMode,
    },
    /// Meridian flip started.
    FlipStarted,
    /// Meridian flip finished.
    FlipFinished,
    /// Filter wheel finished moving.
    FilterWheelChanged {
        /// Previous filter, if known.
        from: Option<FilterSlot>,
        /// New filter.
        to: FilterSlot,
    },
    /// Focuser finished a move.
    FocuserMoved {
        /// Position before.
        from: i32,
        /// Position after.
        to: i32,
    },
}
