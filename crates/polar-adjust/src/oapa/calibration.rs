// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaCalibrationGeometry.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaCalibrationFeed.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/IOapaCalibrationSolver.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaPlateSolveSampler.cs (reference epoch)

//! Calibration without a polar alignment: solved frames tell the controller how far each axis
//! moved the field, the controller makes the moves and computes the factors.

use ferrosky_astrometry::to_horizontal;
use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Equatorial, Site};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use futures::future::BoxFuture;
use jiff::Timestamp;

use super::{CalibrationReport, CalibrationRequest, SelfAligning};
use crate::adjuster::{Axis, MotionPermit, PolarAdjuster};
use crate::run::StopOnDrop;

/// Below this cosine of the field altitude the solver's noise dominates an azimuth measurement.
pub const MINIMUM_AZIMUTH_COS_ALTITUDE: f64 = 0.25;
/// The altitude axis tilts about the east-west line, so a field near due east or west hardly
/// shows it. Below this cosine of the field azimuth an altitude measurement is not usable.
pub const MINIMUM_ALTITUDE_COS_AZIMUTH: f64 = 0.35;
/// Frames after which a calibration that does not end is given up.
pub const MAX_FRAMES: usize = 400;

/// The controller starts with the reading after the request and says so by the second one; the
/// third is margin.
const FRAMES_TO_START: usize = 3;

/// Where a solved field stands in the sky, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalibrationSample {
    /// Altitude of the field centre.
    pub altitude: f64,
    /// Azimuth of the field centre.
    pub azimuth: f64,
}

impl CalibrationSample {
    /// The field `centre` as seen from `site` at `epoch`.
    ///
    /// Use one epoch for all samples of a calibration. A tracked field keeps its coordinates
    /// while its altitude and azimuth drift; with the time of each solve that drift would be
    /// taken for motion of the adjuster.
    #[must_use]
    pub fn at_epoch(centre: Equatorial, site: &Site, epoch: Timestamp) -> Self {
        let horizontal = to_horizontal(centre, site, epoch);
        Self {
            altitude: horizontal.alt.deg(),
            azimuth: horizontal.az.deg(),
        }
    }

    /// The field stands where both axes can be measured.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        self.altitude.to_radians().cos() >= MINIMUM_AZIMUTH_COS_ALTITUDE
            && self.azimuth.to_radians().cos().abs() >= MINIMUM_ALTITUDE_COS_AZIMUTH
    }
}

/// Signed motion of `axis` between two samples in arcminutes, which is also the change of the
/// polar error.
///
/// Azimuth: turning the base shifts the azimuth of every field by the rotation, at any altitude.
/// Altitude: a field at azimuth `A` shows `cos(A)` of the tilt, reversed towards the south.
#[must_use]
pub fn axis_displacement_arcmin(axis: Axis, from: CalibrationSample, to: CalibrationSample) -> f64 {
    let azimuth_change = wrapped(to.azimuth - from.azimuth);
    match axis {
        Axis::Azimuth => azimuth_change * 60.0,
        Axis::Altitude => {
            let mean_azimuth = from.azimuth + azimuth_change / 2.0;
            let projection = mean_azimuth.to_radians().cos();
            let floored = if projection >= 0.0 {
                projection.max(MINIMUM_ALTITUDE_COS_AZIMUTH)
            } else {
                projection.min(-MINIMUM_ALTITUDE_COS_AZIMUTH)
            };
            (to.altitude - from.altitude) * 60.0 / floored
        }
    }
}

/// The field moved the way the command asked for. A reversed axis fails this.
#[must_use]
pub fn displacement_matches_command(
    axis: Axis,
    from: CalibrationSample,
    to: CalibrationSample,
    command: f64,
) -> bool {
    let sign = |value: f64| {
        if value > 0.0 {
            1
        } else if value < 0.0 {
            -1
        } else {
            0
        }
    };
    sign(axis_displacement_arcmin(axis, from, to)) == sign(command)
}

/// Into (-180, 180].
fn wrapped(degrees: f64) -> f64 {
    let wrapped = degrees - 360.0 * (degrees / 360.0).round();
    if wrapped <= -180.0 { 180.0 } else { wrapped }
}

/// Takes and solves the frames of a calibration.
pub trait CalibrationSampler: Send {
    /// Capture and solve one frame. All samples must be expressed at the same epoch, see
    /// [`CalibrationSample::at_epoch`].
    fn sample(&mut self) -> BoxFuture<'_, DeviceResult<CalibrationSample>>;
}

/// Progress of [`calibrate`].
#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationProgress {
    /// Frames used so far.
    pub frame: usize,
    /// Motion of the field since the first frame in arcminutes: azimuth, altitude.
    pub displacement_arcmin: [f64; 2],
    /// State of the calibration.
    pub report: CalibrationReport,
    /// What the controller logged meanwhile.
    pub events: Vec<String>,
}

/// Run one calibration and return the controller's final report.
///
/// Take over a result with [`SelfAligning::take_calibration`]. The controller moves both axes
/// meanwhile: a cancelled, failed or dropped calibration stops them.
pub async fn calibrate(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    sampler: &mut dyn CalibrationSampler,
    cancel: &CancellationToken,
    mut progress: impl FnMut(CalibrationProgress) + Send,
) -> DeviceResult<CalibrationReport> {
    let controller = adjuster
        .self_aligning()
        .filter(|controller| controller.runs_alignment())
        .ok_or_else(|| DeviceError::not_supported("calibration by the adjuster"))?;
    let guard = StopOnDrop::new(adjuster);
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DeviceError::cancelled()),
        result = feed(controller, permit, sampler, &mut progress) => result,
    };
    guard.disarm();
    // Also after a normal end: the controller must not keep waiting for readings.
    let stopped = adjuster.stop().await;
    match (result, stopped) {
        (Err(error), Err(stop)) if error.kind == ErrorKind::Cancelled => Err(stop),
        (Ok(_), Err(stop)) => Err(stop),
        (result, _) => result,
    }
}

async fn feed(
    controller: &dyn SelfAligning,
    permit: MotionPermit,
    sampler: &mut dyn CalibrationSampler,
    progress: &mut (impl FnMut(CalibrationProgress) + Send),
) -> DeviceResult<CalibrationReport> {
    controller
        .request_calibration(permit, CalibrationRequest::Only)
        .await?;
    let mut reference = None;
    let mut started = false;
    for frame in 1..=MAX_FRAMES {
        let sample = sampler.sample().await?;
        let first = *reference.get_or_insert(sample);
        let azimuth = axis_displacement_arcmin(Axis::Azimuth, first, sample);
        let altitude = axis_displacement_arcmin(Axis::Altitude, first, sample);
        controller.forward_error(permit, azimuth, altitude).await?;
        let report = controller.calibration_report().await?;
        tracing::info!(
            frame,
            azimuth,
            altitude,
            state = report.state,
            "OAPA calibration"
        );
        progress(CalibrationProgress {
            frame,
            displacement_arcmin: [azimuth, altitude],
            report: report.clone(),
            events: controller.drain_events().await?,
        });
        if report.is_running() {
            started = true;
        } else if started {
            return Ok(report);
        } else if frame >= FRAMES_TO_START {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!(
                    "the controller did not start the calibration ({})",
                    report.state
                ),
            ));
        }
    }
    Err(DeviceError::new(
        ErrorKind::Timeout,
        format!("the calibration did not finish within {MAX_FRAMES} frames"),
    ))
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "an unmoved field gives exact zeros")]
mod tests {
    //! Ports of `OapaCalibrationGeometryTest` and `OapaSamplerEpochTest`; [`calibrate`] is
    //! tested in `run_tests`.

    use ferrosky_core::coords::Epoch;
    use ferrosky_core::units::Angle;
    use jiff::ToSpan;

    use super::*;

    fn at(altitude: f64, azimuth: f64) -> CalibrationSample {
        CalibrationSample { altitude, azimuth }
    }

    fn moved(axis: Axis, from: (f64, f64), to: (f64, f64)) -> f64 {
        axis_displacement_arcmin(axis, at(from.0, from.1), at(to.0, to.1))
    }

    #[test]
    fn altitude_divides_by_the_projection_and_keeps_the_sign_of_the_axis() {
        let north = moved(Axis::Altitude, (46.0, 0.0), (46.5, 0.0));
        let south = moved(Axis::Altitude, (46.0, 180.0), (45.5, 180.0));
        assert!((north - 30.0).abs() < 0.01 && (south - 30.0).abs() < 0.01);
        // A field session whose altitude factor came out 202.7 instead of 85.
        let south_east = moved(Axis::Altitude, (58.0, 137.2), (57.5, 137.2));
        assert!((south_east + 30.0 / 137.2_f64.to_radians().cos()).abs() < 0.1);
    }

    #[test]
    fn altitude_near_east_west_stays_bounded() {
        let east = moved(Axis::Altitude, (45.0, 90.0), (45.5, 90.0));
        assert!(east.abs() <= 30.0 / MINIMUM_ALTITUDE_COS_AZIMUTH + 0.1);
        assert!(!at(45.0, 90.0).is_usable());
        assert!(!at(85.0, 0.0).is_usable());
        assert!(at(58.0, 137.2).is_usable());
    }

    #[test]
    fn azimuth_is_the_coordinate_change_at_any_altitude() {
        for altitude in [10.0, 60.0] {
            let change = moved(Axis::Azimuth, (altitude, 100.0), (altitude, 100.5));
            assert!((change - 30.0).abs() < 0.05);
        }
        assert!((moved(Axis::Azimuth, (30.0, 359.9), (30.0, 0.65)) - 45.0).abs() < 1e-6);
        assert!((moved(Axis::Azimuth, (30.0, 0.65), (30.0, 359.9)) + 45.0).abs() < 1e-6);
    }

    #[test]
    fn the_direction_check_recognises_a_reversed_axis() {
        let check = |axis, from: (f64, f64), to: (f64, f64)| {
            let (from, to) = (at(from.0, from.1), at(to.0, to.1));
            let forward = displacement_matches_command(axis, from, to, 45.0);
            assert_ne!(forward, displacement_matches_command(axis, from, to, -45.0));
            forward
        };
        assert!(check(Axis::Altitude, (30.0, 0.0), (30.75, 0.0)));
        assert!(!check(Axis::Altitude, (30.0, 0.0), (29.25, 0.0)));
        // Healthy, pointed south of east: the field drops.
        assert!(check(Axis::Altitude, (58.0, 137.2), (57.75, 137.2)));
        assert!(check(Axis::Azimuth, (30.0, 100.0), (30.0, 100.75)));
        assert!(check(Axis::Azimuth, (30.0, 359.9), (30.0, 0.65)));
        assert!(!check(Axis::Azimuth, (30.0, 0.65), (30.0, 359.9)));
    }

    #[test]
    fn one_epoch_keeps_the_rotation_of_the_sky_out_of_the_measurement() {
        let site = Site {
            latitude: Angle::from_deg(45.5),
            longitude: Angle::from_deg(11.0),
            elevation_m: 0.0,
        };
        let field = Equatorial {
            ra: Angle::from_hours(23.5),
            dec: Angle::from_deg(83.0),
            epoch: Epoch::J2000,
        };
        let epoch: Timestamp = "2026-08-11T22:00:00Z".parse().unwrap();
        let first = CalibrationSample::at_epoch(field, &site, epoch);
        let later = CalibrationSample::at_epoch(field, &site, epoch);
        let drifted = CalibrationSample::at_epoch(field, &site, epoch + 10.minutes());
        let motion = |to| {
            [Axis::Azimuth, Axis::Altitude]
                .map(|axis| axis_displacement_arcmin(axis, first, to).abs())
        };
        assert_eq!(motion(later), [0.0, 0.0]);
        assert!(motion(drifted).iter().sum::<f64>() > 1.0);
    }
}
