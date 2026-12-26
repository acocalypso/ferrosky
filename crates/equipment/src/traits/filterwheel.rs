// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filter wheel driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::properties::DeviceProperty;
use crate::state::{FilterWheelCaps, FilterWheelStatus};

/// Driver of a filter wheel. Required: connect/disconnect, capabilities, status, `set_slot`.
///
/// `set_slot` returns once the move has started; the actor polls `status()` until
/// `moving == false` and `slot` is `Some`.
pub trait FilterWheelDriver: Send + 'static {
    /// Open the device.
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Close the device.
    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Static capabilities (slot names).
    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FilterWheelCaps>> + Send;
    /// Current status.
    fn status(&mut self) -> impl Future<Output = DeviceResult<FilterWheelStatus>> + Send;
    /// Start moving to a slot.
    fn set_slot(&mut self, slot: u16) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Give up a move that nobody waits for any more. Wheels finish their move, so the default
    /// does nothing.
    fn cancel_move(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Ok(()) }
    }
    /// Driver-specific properties.
    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Write driver-specific properties.
    fn set_properties(
        &mut self,
        _values: serde_json::Map<String, serde_json::Value>,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("properties")) }
    }
}

crate::traits::common_driver!(
    FilterWheelDriver,
    FilterWheelWrap,
    FilterWheelCaps,
    FilterWheelStatus
);
