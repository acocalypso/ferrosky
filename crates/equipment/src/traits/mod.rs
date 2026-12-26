// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver traits implemented by backends.
//!
//! All methods take `&mut self` and return `impl Future + Send` (RPITIT), so implementors
//! write plain `async fn`. A driver is owned by exactly one actor, which calls it
//! sequentially; long operations are split into short steps. Drivers that need a dedicated
//! thread (COM STA, blocking SDKs) wrap a [`crate::DeviceThread`] and stay `Send`.
//!
//! Errors use `ferrosky_core::error::DeviceError`. A driver that detects that the device is
//! gone returns `ErrorKind::Disconnected`; the actor then reports the device as lost.

pub mod camera;
pub mod dome;
pub mod filterwheel;
pub mod flat_device;
pub mod focuser;
pub mod mount;
pub mod rotator;
pub mod safety_monitor;
pub mod switch;
pub mod weather;

macro_rules! device_methods {
    ($caps:ty, $status:ty) => {
        /// Open the device.
        fn connect(
            &mut self,
        ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send;
        /// Close the device.
        fn disconnect(
            &mut self,
        ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send;
        /// Static capabilities.
        fn capabilities(
            &mut self,
        ) -> impl Future<Output = ferrosky_core::error::DeviceResult<$caps>> + Send;
        /// Current status.
        fn status(
            &mut self,
        ) -> impl Future<Output = ferrosky_core::error::DeviceResult<$status>> + Send;
        /// Driver-specific properties.
        fn properties(
            &mut self,
        ) -> impl Future<
            Output = ferrosky_core::error::DeviceResult<Vec<crate::properties::DeviceProperty>>,
        > + Send {
            async { Ok(Vec::new()) }
        }
        /// Write driver-specific properties.
        fn set_properties(
            &mut self,
            _values: serde_json::Map<String, serde_json::Value>,
        ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send {
            async {
                Err(ferrosky_core::error::DeviceError::not_supported(
                    "properties",
                ))
            }
        }
    };
}
pub(crate) use device_methods;

/// Generates the shared actor-facing adapter for a driver trait.
macro_rules! common_driver {
    ($tr:ident, $w:ident, $caps:ty, $status:ty $(, $invalidate:expr)? $(,)?) => {
        /// Adapter carrying the actor-facing common driver surface.
        pub struct $w<D>(pub D);

        impl<D: $tr> crate::actor::core::CommonDriver for $w<D> {
            type Caps = $caps;
            type Status = $status;
            $(const INVALIDATE_STATUS_ON_ERROR: bool = $invalidate;)?
            fn c_connect(
                &mut self,
            ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send {
                self.0.connect()
            }
            fn c_disconnect(
                &mut self,
            ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send {
                self.0.disconnect()
            }
            fn c_capabilities(
                &mut self,
            ) -> impl Future<Output = ferrosky_core::error::DeviceResult<$caps>> + Send {
                self.0.capabilities()
            }
            fn c_status(
                &mut self,
            ) -> impl Future<Output = ferrosky_core::error::DeviceResult<$status>> + Send {
                self.0.status()
            }
            fn c_properties(
                &mut self,
            ) -> impl Future<
                Output = ferrosky_core::error::DeviceResult<Vec<crate::properties::DeviceProperty>>,
            > + Send {
                self.0.properties()
            }
            fn c_set_properties(
                &mut self,
                values: serde_json::Map<String, serde_json::Value>,
            ) -> impl Future<Output = ferrosky_core::error::DeviceResult<()>> + Send {
                self.0.set_properties(values)
            }
        }
    };
}
pub(crate) use common_driver;
