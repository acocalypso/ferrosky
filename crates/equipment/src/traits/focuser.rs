// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Focuser driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::properties::DeviceProperty;
use crate::state::{FocuserCaps, FocuserStatus};

/// Driver of a focuser. Required: connect/disconnect, capabilities, status, `move_to`, `halt`.
pub trait FocuserDriver: Send + 'static {
    /// Open the device.
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Close the device.
    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Static capabilities.
    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FocuserCaps>> + Send;
    /// Current status.
    fn status(&mut self) -> impl Future<Output = DeviceResult<FocuserStatus>> + Send;
    /// Start moving to an absolute position (returns once the move has started).
    fn move_to(&mut self, position: i32) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Stop moving.
    fn halt(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Enable or disable temperature compensation.
    fn set_temperature_compensation(
        &mut self,
        _enabled: bool,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("temperature compensation")) }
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

crate::traits::common_driver!(FocuserDriver, FocuserWrap, FocuserCaps, FocuserStatus);
