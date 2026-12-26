// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Instructions/PolarAlignment.cs (Execute, AutomatedNextPoint, ManualNextPoint)

//! Automatic and manual three-point acquisition followed by live correction.

mod adjust;
mod axis;
mod control;
mod motors;
mod pole;
mod sweep;

use std::{sync::Arc, time::Duration};

use ferrosky_core::{
    coords::{Horizontal, Site},
    units::Angle,
};
use ferrosky_imaging::CapturedImage;
use jiff::Timestamp;

use self::sweep::SessionContext;
use super::seams::{
    PaAdjuster, PaAdjusterStep, PaCamera, PaCaptureParams, PaError, PaGuider, PaMount, PaSolver,
    PaStars, PaWeather,
};
use crate::math::{determination::PolarError, error_detail::ErrorDetail, pole::MIN_TURN_DEG};

pub use control::PaControl;

/// How a session finds the axis of the mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaMethod {
    /// Three fields anywhere in the sky, two turns between them.
    #[default]
    ThreePoint,
    /// Two fields next to the celestial pole, one turn between them.
    Pole,
}

/// Options for one polar alignment session.
#[derive(Clone, Debug)]
pub struct PaOptions {
    /// How the axis is found.
    pub method: PaMethod,
    /// Observatory coordinates.
    pub site: Site,
    /// Acquisition settings for every solve.
    pub capture: PaCaptureParams,
    /// Optional start position, with altitude and azimuth.
    pub start: Option<Horizontal>,
    /// Wait for observed RA displacement instead of commanding automatic rotation.
    pub manual_mode: bool,
    /// Signed RA rotation from each measurement point to the next.
    pub rotation: Angle,
    /// Automatic rotation speed in degrees per second.
    pub rate_deg_s: f64,
    /// Compare against the geometric pole when true and the refracted pole when false.
    pub correct_for_refraction: bool,
    /// Settling time after an automatic or observed move.
    pub settle: Duration,
    /// Total polar error needed for acceptable alignment.
    pub tolerance: Angle,
    /// Finish after the required consecutive acceptable live samples.
    pub auto_finish: bool,
    /// Consecutive acceptable samples required to finish.
    pub required_consecutive: u32,
    /// Delay between live correction measurements.
    pub wait_between: Duration,
}

impl PaOptions {
    /// Validate angles, durations and automatic completion settings.
    pub fn validate(&self) -> Result<(), PaError> {
        let site = self.site;
        let rotation = self.rotation.deg().abs();
        if !(-90.0..=90.0).contains(&site.latitude.deg())
            || !(-180.0..=180.0).contains(&site.longitude.deg())
            || !site.elevation_m.is_finite()
        {
            return Err(PaError::Invalid("observing site"));
        }
        if self.start.is_some_and(|start| {
            !(0.0..=90.0).contains(&start.alt.deg()) || !(0.0..360.0).contains(&start.az.deg())
        }) {
            return Err(PaError::Invalid("starting altitude or azimuth"));
        }
        if !(0.0..=90.0).contains(&rotation)
            || rotation == 0.0
            || !(self.manual_mode || self.rate_deg_s.is_finite() && self.rate_deg_s > 0.0)
        {
            return Err(PaError::Invalid("rotation angle or rate"));
        }
        if self.method == PaMethod::Pole && rotation < MIN_TURN_DEG {
            return Err(PaError::Invalid(
                "the pole method needs a rotation of at least 20 degrees",
            ));
        }
        if self.capture.exposure.is_zero() || self.capture.binning == Some(0) {
            return Err(PaError::Invalid("exposure or binning"));
        }
        if !self.tolerance.rad().is_finite()
            || self.tolerance.rad() <= 0.0
            || (self.auto_finish && self.required_consecutive == 0)
        {
            return Err(PaError::Invalid("tolerance or confirmation count"));
        }
        Ok(())
    }
}

/// Device adapters and Earth orientation data for one session.
pub struct PaDevices<'a> {
    /// Imaging camera.
    pub camera: &'a dyn PaCamera,
    /// Local or simulator plate solver.
    pub solver: &'a dyn PaSolver,
    /// Motion and pointing, when a mount is available.
    pub mount: Option<&'a dyn PaMount>,
    /// Optional guide-loop cancellation.
    pub guider: Option<&'a dyn PaGuider>,
    /// Optional atmosphere inputs.
    pub weather: Option<&'a dyn PaWeather>,
    /// Optional point-source detection for reference-star tracking.
    pub stars: Option<&'a dyn PaStars>,
    /// Motors that correct the polar axis after each live measurement.
    pub adjuster: Option<&'a dyn PaAdjuster>,
    /// UT1 minus UTC in seconds at the observation timestamp.
    pub dut1: &'a (dyn Fn(Timestamp) -> f64 + Send + Sync),
}

/// Current step of the alignment procedure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaStep {
    /// Acquiring the first reference point.
    Measuring1,
    /// Waiting for or commanding the first RA move and acquiring the second point.
    Measuring2,
    /// Waiting for or commanding the second RA move and acquiring the third point.
    Measuring3,
    /// Acquiring live corrections.
    Adjusting,
    /// Waiting for confirmation of an acceptable alignment.
    Verifying,
    /// Alignment has converged.
    Finished,
}

/// Method used for a reported measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaEstimation {
    /// Estimate from the three initial pointings.
    ThreePoint,
    /// Estimate the residual error using the live reference field.
    Continuous,
    /// Position of the axis in the picture, of the pole method.
    Pole,
}

/// Validity of a reported measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaMeasurementStatus {
    /// A usable estimate was computed.
    Valid,
    /// Current geometry does not support a stable estimate.
    Unstable,
    /// The current frame could not be captured or plate-solved.
    CaptureFailed,
}

/// Alignment estimate and diagnostics for one sample.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "these independent warnings mirror the polar protocol"
)]
pub struct PaMeasurement {
    /// Sequence number of the sample within this session.
    pub sample_index: u64,
    /// Signed correction when the estimate is valid.
    pub error: Option<PolarError>,
    /// Signed error of the first solve of the axis, kept for comparison with `error`.
    pub initial: PolarError,
    /// Initial total error in the range above two through ten degrees.
    pub initial_error_large: bool,
    /// Initial total error above ten degrees.
    pub initial_error_huge: bool,
    /// Whether mount declination changed by more than two arcseconds during the sweep.
    pub declination_spread_large: bool,
    /// Mount declination range during the initial sweep.
    pub declination_spread_arcsec: f64,
    /// Difference between the turn seen in the pictures and the commanded one, when it is so
    /// large that the camera must have moved against the mount.
    pub turn_mismatch: Option<Angle>,
    /// Whether the current field lies near due east or west.
    pub near_east_west: bool,
    /// Azimuth separation from the closer of east and west, when a frame solved.
    pub distance_to_east_west_deg: Option<f64>,
    /// Configured alignment threshold.
    pub tolerance: Angle,
    /// Current number of consecutive acceptable live measurements.
    pub consecutive_below_tolerance: u32,
    /// Whether automatic completion criteria have been satisfied.
    pub auto_finish_met: bool,
    /// Whether the session uses the north celestial pole.
    pub northern: bool,
    /// Estimation method.
    pub estimation: PaEstimation,
    /// Measurement validity.
    pub status: PaMeasurementStatus,
}

/// Update from an active alignment session.
#[derive(Clone, Debug)]
pub enum PaEvent {
    /// A workflow step was activated.
    Step {
        /// Activated workflow step.
        step: PaStep,
        /// One-based step index.
        index: u32,
    },
    /// An operation changed or is waiting for action.
    Progress {
        /// Stable operation label.
        status: &'static str,
        /// Optional progress from zero to one.
        fraction: Option<f64>,
    },
    /// A new initial or live estimate.
    Measurement(PaMeasurement),
    /// What the motorized adjuster did.
    Adjuster {
        /// Measurement it acted on, 0 before the first live one.
        sample_index: u64,
        /// What it did.
        step: PaAdjusterStep,
        /// The motors go on with the next measurement. False when the operator has to adjust by
        /// hand from now on.
        automatic: bool,
    },
    /// Shared pixels and optional correction overlay.
    Frame {
        /// Unsaved image that produced this measurement.
        image: Arc<CapturedImage>,
        /// Tracked label location when a reference is available.
        reference_star: Option<[f64; 2]>,
        /// Pixel-space correction, when the geometry can be projected.
        correction: Option<ErrorDetail>,
        /// Mean image scale in arcseconds per pixel when a plate solution is known.
        scale_arcsec_per_px: Option<f64>,
    },
}

/// Result of a completed session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaOutcome {
    /// Whether the desired alignment was confirmed.
    pub achieved: bool,
    /// Last measurement.
    pub final_measurement: Option<PaMeasurement>,
}

/// Find the axis of the mount and keep measuring its error.
///
/// The host owns device resource leases. Ending an unsuccessful automatic session waits
/// for best-effort motion cleanup before returning the error.
pub async fn run(
    options: &PaOptions,
    devices: PaDevices<'_>,
    control: &PaControl,
    mut emit: impl FnMut(PaEvent) + Send,
) -> Result<PaOutcome, PaError> {
    options.validate()?;
    control.check()?;
    let mount = devices.mount;
    let automatic_motion = !options.manual_mode || options.start.is_some();
    if automatic_motion && !mount.is_some_and(|mount| mount.snapshot().connected) {
        return Err(PaError::MountUnavailable);
    }
    let mut context = SessionContext {
        options,
        devices,
        control,
        emit: &mut emit,
        motion_started: false,
        motors: motors::Motors::default(),
    };
    let result = context.find_axis().await;
    let result = match result {
        Ok(axis) => adjust::adjust(&mut context, axis).await,
        Err(error) => Err(error),
    };
    if result.is_err() {
        context.release_motors(0).await;
    }
    if result.is_err()
        && context.motion_started
        && let Some(mount) = mount
    {
        let _ = tokio::time::timeout(Duration::from_secs(10), mount.stop()).await;
    }
    control.check()?;
    result
}
