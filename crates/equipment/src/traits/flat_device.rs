// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A flat device with a cover, illuminator or both driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::state::{FlatDeviceCaps, FlatDeviceStatus};

/// Driver for a flat device with a cover, illuminator or both. Optional operations default to unsupported.
pub trait FlatDeviceDriver: Send + 'static {
    crate::traits::device_methods!(FlatDeviceCaps, FlatDeviceStatus);

    /// Start opening the cover.
    fn open_cover(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("cover open")) }
    }

    /// Start closing the cover.
    fn close_cover(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("cover close")) }
    }

    /// Halt cover motion.
    fn halt_cover(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("cover halt")) }
    }

    /// Set the illuminator power state.
    fn set_light(&mut self, _on: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("calibrator power")) }
    }

    /// Set the requested brightness in the driver's integer scale.
    fn set_brightness(
        &mut self,
        _brightness: u32,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("calibrator brightness")) }
    }
}

crate::traits::common_driver!(
    FlatDeviceDriver,
    FlatDeviceWrap,
    FlatDeviceCaps,
    FlatDeviceStatus
);
