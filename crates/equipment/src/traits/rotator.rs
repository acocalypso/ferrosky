// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A field rotator driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::state::{RotatorCaps, RotatorStatus};

/// Driver for a field rotator. Optional operations default to unsupported.
pub trait RotatorDriver: Send + 'static {
    crate::traits::device_methods!(RotatorCaps, RotatorStatus);

    /// Start moving to a logical angle in degrees.
    fn move_to(&mut self, _angle_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("logical rotation")) }
    }

    /// Start moving to a mechanical angle in degrees.
    fn move_mechanical(
        &mut self,
        _angle_deg: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("mechanical rotation")) }
    }

    /// Sync the logical angle to the given value in degrees.
    fn sync(&mut self, _angle_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("rotator sync")) }
    }

    /// Halt motion.
    fn halt(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("rotator halt")) }
    }

    /// Set whether the direction of rotation is reversed.
    fn set_reverse(&mut self, _reversed: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("rotator reverse")) }
    }
}

crate::traits::common_driver!(RotatorDriver, RotatorWrap, RotatorCaps, RotatorStatus);
