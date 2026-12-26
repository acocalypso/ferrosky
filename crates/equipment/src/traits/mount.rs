// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mount driver trait.

use ferrosky_core::coords::{Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

use crate::properties::DeviceProperty;
use crate::state::{MountCaps, MountStatus, TrackingMode};

/// Direction of a guide pulse.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuideDirection {
    /// Towards +Dec.
    North,
    /// Towards -Dec.
    South,
    /// Towards +RA.
    East,
    /// Towards -RA.
    West,
}

/// Mount axis for rate moves.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MountAxis {
    /// RA / azimuth.
    Primary,
    /// Dec / altitude.
    Secondary,
}

/// Stops all motion while another call of the driver may still wait for its answer.
pub type MountStopper = Arc<dyn Fn() -> BoxFuture<'static, DeviceResult<()>> + Send + Sync>;

/// Driver of a mount. Required: connect/disconnect, capabilities, status, `slew_to`,
/// `abort_slew`. Everything else defaults to `NotSupported`.
///
/// Slews are asynchronous: `slew_to*` returns once the slew has started and the actor polls
/// `status().slewing`. Equatorial coordinates carry their epoch; the driver converts to what
/// the mount needs.
pub trait MountDriver: Send + 'static {
    /// Open the device.
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Close the device.
    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Static capabilities.
    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<MountCaps>> + Send;
    /// Current status (`coordinates_j2000` is computed by the actor).
    fn status(&mut self) -> impl Future<Output = DeviceResult<MountStatus>> + Send;

    /// Start a slew to equatorial coordinates.
    fn slew_to(&mut self, target: Equatorial) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Start a slew to horizontal coordinates.
    fn slew_to_alt_az(
        &mut self,
        _target: Horizontal,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("alt-az slew")) }
    }
    /// A stop that overtakes a running call, for drivers that can send one. It must work at any
    /// time. `abort_slew` still follows once the running call is over.
    fn stopper(&self) -> Option<MountStopper> {
        None
    }
    /// Stop any slew.
    fn abort_slew(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Sync the mount model to these coordinates.
    fn sync(&mut self, _target: Equatorial) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("sync")) }
    }
    /// Set the mount's clock. A mount with a time source of its own refuses with
    /// `NotSupported`.
    fn set_utc(&mut self, _utc: jiff::Timestamp) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("setting the mount clock")) }
    }
    /// Tell the mount where it stands. A mount with GPS refuses with `NotSupported`.
    fn set_site(&mut self, _site: Site) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("setting the mount site")) }
    }
    /// Start parking.
    fn park(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("park")) }
    }
    /// Unpark.
    fn unpark(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("unpark")) }
    }
    /// Store the current position as park position.
    fn set_park_position(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("set park position")) }
    }
    /// Start finding home.
    fn find_home(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("find home")) }
    }
    /// Select the tracking mode (`Stopped` stops tracking).
    fn set_tracking(
        &mut self,
        _mode: TrackingMode,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("tracking")) }
    }
    /// Track at these rates on top of sidereal (see [`crate::state::TrackingOffset`]); zeros
    /// stop the offset. The actor calls it while the mount tracks at the sidereal rate.
    fn set_tracking_offset(
        &mut self,
        _ra_arcsec_per_s: f64,
        _dec_arcsec_per_s: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("a tracking rate offset")) }
    }
    /// Command a pier side (starts a flip slew).
    fn set_pier_side(&mut self, _side: PierSide) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("pier side")) }
    }
    /// Pulse guide; returns when the pulse is finished.
    fn pulse_guide(
        &mut self,
        _direction: GuideDirection,
        _duration: Duration,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("pulse guiding")) }
    }
    /// Move an axis at a signed rate in degrees per second; 0 stops the axis.
    fn move_axis(
        &mut self,
        _axis: MountAxis,
        _rate_deg_s: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("axis move")) }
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

crate::traits::common_driver!(MountDriver, MountWrap, MountCaps, MountStatus);
