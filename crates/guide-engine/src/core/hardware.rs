// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/Hardware.cs

//! Hardware abstractions: guide camera, pulse output and mount state.
//!
//! The C# interfaces return tasks and throw `GuideCameraException`/`PulseRejectedException`;
//! here they return boxed futures with typed errors. `IGainRange` (an optional interface of the
//! camera) becomes [`CameraSource::gain_range`].

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::directions::{GuideDirection, PierSide};
use super::guide_frame::GuideFrame;
use super::int_rect::IntRect;

/// Capture request for a guide frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CaptureRequest {
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Hardware binning (C# default 1).
    pub binning: i32,
    /// Subframe; empty for the full frame.
    pub subframe: IntRect,
    /// Gain, `None` for the camera's current gain.
    pub gain: Option<i32>,
    /// Offset, `None` for the camera's current offset.
    pub offset: Option<i32>,
}

impl CaptureRequest {
    /// A full-frame request at binning 1 without gain or offset.
    #[must_use]
    pub const fn new(exposure_ms: f64) -> Self {
        Self {
            exposure_ms,
            binning: 1,
            subframe: IntRect::EMPTY,
            gain: None,
            offset: None,
        }
    }
}

/// The camera's gain range and current gain (C# `IGainRange`), for gain selection in UIs and the
/// settings sweep. Values are in the camera's native gain units; `None` when unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GainRange {
    /// Lowest gain.
    pub gain_min: Option<i32>,
    /// Highest gain.
    pub gain_max: Option<i32>,
    /// Gain the camera currently uses (e.g. the driver value or the last requested gain).
    pub current_gain: Option<i32>,
}

/// A guide camera failure (C# `GuideCameraException`), or cancellation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GuideCameraError {
    /// The capture failed or timed out.
    #[error("{0}")]
    Failed(String),
    /// The capture was cancelled.
    #[error("guide camera operation cancelled")]
    Cancelled,
}

/// A guide pulse failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PulseError {
    /// The output sent the pulse, but the mount reported that it did not carry it out (e.g. an
    /// INDI driver's Alert). Unlike a failed output it says nothing about the connection: the
    /// guider treats the pulse as not sent and keeps guiding (C# `PulseRejectedException`).
    #[error("pulse rejected: {0}")]
    Rejected(String),
    /// The pulse could not be sent.
    #[error("{0}")]
    Failed(String),
    /// The pulse was cancelled.
    #[error("pulse cancelled")]
    Cancelled,
}

/// Guide camera abstraction (C# `ICameraSource`). Implementations must be safe to call from the
/// guider loop task.
pub trait CameraSource: Send + Sync {
    /// Display name.
    fn name(&self) -> String;
    /// True while connected.
    fn is_connected(&self) -> bool;
    /// Sensor width, unbinned pixels.
    fn sensor_width(&self) -> i32;
    /// Sensor height, unbinned pixels.
    fn sensor_height(&self) -> i32;
    /// Unbinned pixel size in micrometres.
    fn pixel_size_um(&self) -> f64;
    /// Largest hardware binning.
    fn max_binning(&self) -> i32;
    /// Known saturation ADU (0 = unknown).
    fn max_adu(&self) -> u16;
    /// Bits per pixel.
    fn bits_per_pixel(&self) -> i32;
    /// The gain range, when the camera knows it (C# optional `IGainRange`).
    fn gain_range(&self) -> Option<GainRange> {
        None
    }
    /// Exposes and returns the frame.
    fn capture<'a>(
        &'a self,
        req: CaptureRequest,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<GuideFrame, GuideCameraError>>;
    /// Aborts a running exposure.
    fn abort(&self) -> BoxFuture<'_, ()>;
    /// Attempts to reconnect after a failure.
    fn reconnect<'a>(
        &'a self,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuideCameraError>>;
}

/// Where guide corrections are sent: mount pulse guide, camera ST4, guide port (C# `IPulseOutput`).
pub trait PulseOutput: Send + Sync {
    /// Display name.
    fn name(&self) -> String;
    /// True while connected.
    fn is_connected(&self) -> bool;
    /// True when RA and Dec pulses may run concurrently.
    fn supports_simultaneous_pulses(&self) -> bool;
    /// Issues a pulse and completes when the pulse has finished. Returns
    /// [`PulseError::Rejected`] when the mount reports that it did not carry the pulse out.
    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>>;
}

/// Snapshot of mount state relevant to guiding.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct MountSnapshot {
    /// True while connected.
    pub is_connected: bool,
    /// Declination in degrees, `None` when unknown.
    pub declination_deg: Option<f64>,
    /// Right ascension in hours, `None` when unknown.
    pub right_ascension_hours: Option<f64>,
    /// Local sidereal time in hours as the mount reports it (its own clock and location, so that
    /// it matches its right ascension), `None` when unknown.
    pub sidereal_time_hours: Option<f64>,
    /// Pier side.
    pub pier_side: PierSide,
    /// True while slewing.
    pub is_slewing: bool,
    /// True while parked.
    pub is_parked: bool,
    /// True while homing.
    pub is_homing: bool,
    /// True while tracking (C# default true).
    pub is_tracking: bool,
    /// RA guide rate as a multiple of sidereal (e.g. 0.5), `None` when unknown.
    pub guide_rate_ra: Option<f64>,
    /// Dec guide rate as a multiple of sidereal, `None` when unknown.
    pub guide_rate_dec: Option<f64>,
    /// Mechanical rotator angle in degrees if a rotator is connected and its angle could be read.
    /// The sky angle is not used: a plate-solve sync changes it without turning the rotator.
    /// Whether the guide camera turns with the rotator is `GuiderSettings::rotator_turns_guide_camera`.
    pub rotator_angle_deg: Option<f64>,
    /// The rotator's driver reports it moving.
    pub rotator_moving: bool,
    /// The rotator's angle changed so recently that it may still be turning. This covers drivers
    /// that report the end of a move late or not at all, since the host sees the rotator only every
    /// device poll.
    pub rotator_turning: bool,
}

impl Default for MountSnapshot {
    fn default() -> Self {
        Self {
            is_connected: false,
            declination_deg: None,
            right_ascension_hours: None,
            sidereal_time_hours: None,
            pier_side: PierSide::Unknown,
            is_slewing: false,
            is_parked: false,
            is_homing: false,
            is_tracking: true,
            guide_rate_ra: None,
            guide_rate_dec: None,
            rotator_angle_deg: None,
            rotator_moving: false,
            rotator_turning: false,
        }
    }
}

impl MountSnapshot {
    /// Slewing or homing.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        self.is_slewing || self.is_homing
    }
}

/// Source of mount snapshots (C# `IMountState`).
pub trait MountState: Send + Sync {
    /// The current mount state.
    fn snapshot(&self) -> MountSnapshot;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_defaults() {
        let s = MountSnapshot::default();
        assert!(s.is_tracking);
        assert!(!s.is_moving());
        assert_eq!(s.pier_side, PierSide::Unknown);
        let r = CaptureRequest::new(1500.0);
        assert_eq!(r.binning, 1);
        assert!(r.subframe.is_empty());
    }
}
