// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! An observatory dome driver trait.

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::state::{DomeCaps, DomeStatus};

/// Driver for an observatory dome. Optional operations default to unsupported.
pub trait DomeDriver: Send + 'static {
    crate::traits::device_methods!(DomeCaps, DomeStatus);

    /// Start opening the shutter.
    fn open_shutter(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("shutter open")) }
    }

    /// Start closing the shutter.
    fn close_shutter(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("shutter close")) }
    }

    /// Start slewing to an azimuth in degrees.
    fn slew_to(&mut self, _azimuth_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dome slew")) }
    }

    /// Sync the azimuth to the given value in degrees.
    fn sync(&mut self, _azimuth_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dome sync")) }
    }

    /// Start parking the dome.
    fn park(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dome park")) }
    }

    /// Start finding the home position.
    fn find_home(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dome home")) }
    }

    /// Halt dome motion.
    fn halt(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dome halt")) }
    }
}

crate::traits::common_driver!(DomeDriver, DomeWrap, DomeCaps, DomeStatus);
