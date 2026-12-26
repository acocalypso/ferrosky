// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A multi-channel switch driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::state::{SwitchCaps, SwitchStatus};

/// Driver for a multi-channel switch. Optional operations default to unsupported.
pub trait SwitchDriver: Send + 'static {
    crate::traits::device_methods!(SwitchCaps, SwitchStatus);

    /// Write the value of a channel by stable ID.
    fn set_channel(
        &mut self,
        _id: &str,
        _value: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("switch channel writes")) }
    }
}

crate::traits::common_driver!(SwitchDriver, SwitchWrap, SwitchCaps, SwitchStatus);
