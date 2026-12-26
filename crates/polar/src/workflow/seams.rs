// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device-facing contracts for an alignment session.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::{
    CancellationToken,
    coords::{Equatorial, Horizontal},
    error::{DeviceError, DeviceResult, ErrorReason},
    units::Angle,
};
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Solution, SolveError, SolveHint};
use futures::future::BoxFuture;

use crate::math::refraction::RefractionParameters;

/// Acquisition parameters for an unsaved alignment frame from the imaging camera.
#[derive(Clone, Debug)]
pub struct PaCaptureParams {
    /// Exposure duration.
    pub exposure: Duration,
    /// Symmetric binning. Absent leaves the camera setting in effect.
    pub binning: Option<u8>,
    /// Camera gain override.
    pub gain: Option<i32>,
    /// Camera offset override.
    pub offset: Option<i32>,
}

/// Mount information sampled without commanding a driver read.
#[derive(Clone, Copy, Debug, Default)]
pub struct PaMountSnapshot {
    /// Whether the mount is connected.
    pub connected: bool,
    /// Whether the mount reports that the axes are moving.
    pub slewing: bool,
    /// Last available equatorial coordinates in J2000.
    pub pointing: Option<Equatorial>,
}

/// Failure from a polar alignment session or one of its adapters.
#[derive(Debug, thiserror::Error)]
pub enum PaError {
    /// The caller stopped a session or cancelled an operation.
    #[error("polar alignment cancelled")]
    Cancelled,
    /// An automatic run needs a connected mount.
    #[error("automatic polar alignment requires a connected mount")]
    MountUnavailable,
    /// Invalid session options or observations.
    #[error("invalid polar alignment: {0}")]
    Invalid(&'static str),
    /// Error returned by an equipment adapter.
    #[error(transparent)]
    Device(#[from] DeviceError),
    /// Failure to capture a frame.
    #[error(transparent)]
    Capture(#[from] ferrosky_imaging::ImagingError),
    /// Failure to solve a captured frame.
    #[error(transparent)]
    Solve(#[from] SolveError),
}

impl PaError {
    /// Whether this error represents cancellation, including cancellation from an adapter.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        use ferrosky_core::error::{ErrorKind, HasErrorKind as _};

        match self {
            Self::Cancelled => true,
            Self::Device(error) => error.kind() == ErrorKind::Cancelled,
            Self::Capture(error) => error.kind() == ErrorKind::Cancelled,
            Self::Solve(error) => error.is_cancelled(),
            Self::MountUnavailable | Self::Invalid(_) => false,
        }
    }
}

/// Capture shared pixel buffers without saving an alignment exposure.
pub trait PaCamera: Send + Sync {
    /// Capture a frame and return its exposure timestamp and shared pixels.
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>>;
}

/// Automatic RA motion and mount state. Manual alignment can omit this adapter.
pub trait PaMount: Send + Sync {
    /// Return the latest mount snapshot.
    fn snapshot(&self) -> PaMountSnapshot;

    /// Rotate only the RA axis by a signed angle. Return after the axis has stopped.
    fn rotate_ra_axis<'a>(
        &'a self,
        delta: Angle,
        rate_deg_s: f64,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>>;

    /// Move the mount to the requested horizontal start position.
    fn slew_to_alt_az<'a>(
        &'a self,
        position: Horizontal,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>>;

    /// Stop any motion commanded by the session, including after cancellation.
    fn stop(&self) -> BoxFuture<'_, ()>;
}

/// Plate solving over frames supplied by the alignment camera.
pub trait PaSolver: Send + Sync {
    /// Solve a frame, optionally starting near an available pointing estimate.
    fn solve<'a>(
        &'a self,
        image: &'a CapturedImage,
        hint: Option<SolveHint>,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>>;
}

/// Optional guiding integration.
pub trait PaGuider: Send + Sync {
    /// Stop guiding or looping before alignment moves the mount.
    fn stop_guiding<'a>(
        &'a self,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>>;
}

/// Optional atmospheric conditions for refraction correction.
pub trait PaWeather: Send + Sync {
    /// Return valid conditions from the latest weather snapshot.
    fn refraction(&self) -> Option<RefractionParameters>;
}

/// A local reference-star search in image coordinates.
pub trait PaStars: Send + Sync {
    /// Find the closest suitable star near a prediction on an alignment frame.
    fn closest_star<'a>(
        &'a self,
        image: &'a CapturedImage,
        near: (f64, f64),
    ) -> BoxFuture<'a, Option<(f64, f64)>>;
}

/// One live measurement for the motorized adjuster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaAdjusterSample {
    /// Number of the measurement within the session.
    pub sample_index: u64,
    /// Signed azimuth error.
    pub azimuth: Angle,
    /// Signed altitude error.
    pub altitude: Angle,
    /// Total error at which the alignment is good enough.
    pub tolerance: Angle,
    /// The errors are usable. False after a failed capture, solve or estimate.
    pub stable: bool,
    /// The field is close to due east or west, where the estimate is weak.
    pub near_east_west: bool,
}

/// What became of the motors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaAdjusterOutcome {
    /// They take part in the adjustment from now on.
    Started,
    /// An axis moved.
    Moved,
    /// The measurement asks for no move.
    Held,
    /// The measurement could not be used.
    Skipped,
    /// A move or the adjuster failed. The axes are stopped unless the reason says otherwise.
    Failed,
    /// Somebody stopped the adjuster.
    Stopped,
    /// The alignment is confirmed and the axes rest.
    Finished,
}

/// What the motorized adjuster did with a measurement.
#[derive(Clone, Debug, PartialEq)]
pub struct PaAdjusterStep {
    /// What happened.
    pub outcome: PaAdjusterOutcome,
    /// Azimuth move in arcminutes, when known.
    pub azimuth: Option<f64>,
    /// Altitude move in arcminutes, when known.
    pub altitude: Option<f64>,
    /// The move only measured how the axes act on the error.
    pub probe: bool,
    /// Stable reason for everything but a move.
    pub reason: Option<ErrorReason>,
    /// English explanation.
    pub detail: Option<String>,
}

impl PaAdjusterStep {
    /// A step without further data.
    #[must_use]
    pub const fn new(outcome: PaAdjusterOutcome) -> Self {
        Self {
            outcome,
            azimuth: None,
            altitude: None,
            probe: false,
            reason: None,
            detail: None,
        }
    }

    /// A step that `error` explains.
    #[must_use]
    pub fn failure(outcome: PaAdjusterOutcome, error: &DeviceError) -> Self {
        Self {
            reason: error.reason.clone(),
            detail: Some(error.message.clone()),
            ..Self::new(outcome)
        }
    }
}

/// Motors on the azimuth and altitude axes of the mount base.
///
/// The session calls [`begin`](Self::begin), then [`correct`](Self::correct) with every live
/// measurement, then [`finish`](Self::finish) or [`cancel`](Self::cancel). A failed `correct` or
/// `finish` ends the run with the axes stopped; the session goes on without the motors.
pub trait PaAdjuster: Send + Sync {
    /// Start a run. Moves nothing. `Busy` means that the session should ask again with the next
    /// measurement.
    fn begin(&self) -> BoxFuture<'_, DeviceResult<()>>;

    /// Act on one measurement and return when the next one makes sense. `cancellation` stops the
    /// axes at once; the call returns when they rest.
    fn correct<'a>(
        &'a self,
        sample: PaAdjusterSample,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, DeviceResult<PaAdjusterStep>>;

    /// End the run after the alignment was confirmed and make sure that the axes rest.
    fn finish(&self) -> BoxFuture<'_, DeviceResult<()>>;

    /// Give up the run: stop the axes and wait until they rest.
    fn cancel(&self) -> BoxFuture<'_, DeviceResult<()>>;
}
