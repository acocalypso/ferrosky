// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Astrophilos
// Copyright (c) 2026 Blayzer-Astro
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b Alignment/RatioCalibrationController.cs
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b Properties/Settings.Designer.cs (default travel)

//! Measures the gear ratio of an AAPA axis: move it by a known number of steps and see on solved
//! frames how far the field went.

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use super::MAX_STEP_MOVE;
use crate::adjuster::{Axis, MotionPermit, MoveOutcome, PolarAdjuster};
use crate::oapa::calibration::{CalibrationSampler, axis_displacement_arcmin};
use crate::run::StopOnDrop;
use crate::settings::AdjusterSettings;

/// Travel the plugin suggests.
pub const DEFAULT_CALIBRATION_STEPS: i32 = 10_000;
/// Less motion than this is no measurement: the solver's noise would decide the ratio.
pub const MINIMUM_DISPLACEMENT_ARCMIN: f64 = 1.0;

const ARCMIN_PER_TURN: f64 = 21_600.0;

/// A measured gear ratio. Nothing is stored before [`apply`](Self::apply) and
/// [`PolarAdjuster::apply_settings`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RatioCalibration {
    /// The axis that moved.
    pub axis: Axis,
    /// Steps it was moved by.
    pub steps: i32,
    /// Signed motion of the axis in arcminutes. A sign other than that of `steps` means that the
    /// motor turns the axis the other way round.
    pub displacement_arcmin: f64,
    /// Motor turns per axis turn.
    pub ratio: f64,
}

impl RatioCalibration {
    /// `settings` with the measured ratio. The direction is left as it is.
    #[must_use]
    pub fn apply(&self, mut settings: AdjusterSettings) -> AdjusterSettings {
        let axis = settings.aapa.axis_mut(self.axis);
        axis.gear.ratio = self.ratio;
        let steps_per_unit = axis.steps_per_arcmin();
        match self.axis {
            Axis::Azimuth => settings.azimuth.steps_per_unit = steps_per_unit,
            Axis::Altitude => settings.altitude.steps_per_unit = steps_per_unit,
        }
        settings
    }
}

/// Move `axis` by `steps` and compute its gear ratio from the solved fields before and after.
///
/// The axis stays where it went. With play in the axis, move it a little in the same direction
/// first. A cancelled, failed or dropped calibration stops both axes.
pub async fn calibrate_ratio(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    axis: Axis,
    steps: i32,
    sampler: &mut dyn CalibrationSampler,
    cancel: &CancellationToken,
) -> DeviceResult<RatioCalibration> {
    if steps == 0 || steps.unsigned_abs() > MAX_STEP_MOVE.unsigned_abs() {
        return Err(DeviceError::invalid(format!(
            "the calibration needs 1 to {MAX_STEP_MOVE} steps"
        )));
    }
    let guard = StopOnDrop::new(adjuster);
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DeviceError::cancelled()),
        result = measure(adjuster, permit, axis, steps, sampler) => result,
    };
    guard.disarm();
    match result {
        Ok(result) => Ok(result),
        Err(error) => match adjuster.stop().await {
            Err(stop) if error.kind == ErrorKind::Cancelled => Err(stop),
            _ => Err(error),
        },
    }
}

async fn measure(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    axis: Axis,
    steps: i32,
    sampler: &mut dyn CalibrationSampler,
) -> DeviceResult<RatioCalibration> {
    let mover = adjuster
        .step_moves()
        .ok_or_else(|| DeviceError::not_supported("a gear ratio calibration"))?;
    let before = sampler.sample().await?;
    if !before.is_usable() {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            "the axes cannot be measured on this field: point away from the zenith and from due \
             east and west",
        ));
    }
    if mover.move_steps(permit, axis, steps).await? != MoveOutcome::Reached {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "the axis did not make the whole calibration move",
        ));
    }
    let settings = adjuster.settings();
    tokio::time::sleep(settings.settle).await;
    let after = sampler.sample().await?;
    let displacement_arcmin = axis_displacement_arcmin(axis, before, after);
    if displacement_arcmin.abs() < MINIMUM_DISPLACEMENT_ARCMIN {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            format!(
                "the field moved by only {displacement_arcmin:.2}'; use more steps and check that \
                 the motor turns the axis"
            ),
        )
        .with_reason("polar-adjuster-calibration"));
    }
    let own = settings.aapa.axis(axis);
    let steps_per_turn = f64::from(own.gear.motor_steps) * f64::from(own.microsteps);
    let ratio =
        f64::from(steps).abs() * ARCMIN_PER_TURN / (displacement_arcmin.abs() * steps_per_turn);
    tracing::info!(?axis, steps, displacement_arcmin, ratio, "AAPA gear ratio");
    Ok(RatioCalibration {
        axis,
        steps,
        displacement_arcmin,
        ratio,
    })
}
