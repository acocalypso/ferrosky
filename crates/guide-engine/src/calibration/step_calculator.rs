// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2013 Bruce Waddington
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationStepCalculator.cs (PHD2 src/calstep_dialog.cpp, src/scope.cpp a6c02722)

//! Port of `Calibration/CalibrationStepCalculator.cs` (PHD2 `calstep_dialog.cpp`,
//! `CheckCalibrationDuration`): the recommended calibration step and distance.

use super::calibration_data::CalibrationData;
use super::mount_transform::radians;
use crate::core::hardware::MountSnapshot;
use crate::core::optics::GuideOptics;

/// Default number of calibration steps.
pub const DEFAULT_STEPS: i32 = 12;

/// PHD2 default calibration distance, px.
pub const DEFAULT_DISTANCE_PX: i32 = 25;

/// PHD2 default calibration pulse duration, ms.
pub const DEFAULT_CALIBRATION_DURATION_MS: i32 = 750;

/// Guide speed assumed when the mount reports none (multiple of sidereal).
pub const DEFAULT_MOUNT_GUIDE_SPEED: f64 = 0.5;

/// Fewest steps the step size allows (PHD2 `MIN_STEPS`).
pub const MIN_STEPS: f64 = 6.0;

/// Most steps the step size allows (PHD2 `MAX_STEPS`).
pub const MAX_STEPS: f64 = 60.0;

/// Slowest guide speed the dialog uses (multiple of sidereal).
pub const MIN_GUIDE_SPEED: f64 = 0.10;

/// Fastest guide speed the dialog accepts (multiple of sidereal).
pub const MAX_GUIDE_SPEED: f64 = 2.0;

/// Lowest declination the dialog accepts, degrees.
pub const MIN_DECLINATION_DEG: f64 = -60.0;

/// Highest declination the dialog accepts, degrees.
pub const MAX_DECLINATION_DEG: f64 = 60.0;

/// Smallest calibration distance the dialog accepts, px.
pub const MIN_DISTANCE_PX: i32 = 10;

/// Largest calibration distance the dialog accepts, px.
pub const MAX_DISTANCE_PX: i32 = 200;

/// Recommended calibration step and distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationStepRecommendation {
    /// Calibration pulse duration, ms.
    pub step_ms: i32,
    /// Calibration distance, px.
    pub distance_px: i32,
    /// Image scale used, ″/px.
    pub image_scale: f64,
    /// Guide speed used, multiple of sidereal.
    pub guide_speed: f64,
    /// False when the mount did not report a guide rate.
    pub guide_speed_known: bool,
}

/// Result of [`check_calibration_duration`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationStepCheck {
    /// Step to use (unchanged when no refinement was needed).
    pub step_ms: i32,
    /// Distance to use.
    pub distance_px: i32,
    /// True when the step was recomputed; the host should persist it.
    pub step_changed: bool,
    /// True when the distance was recomputed because of a binning change.
    pub distance_changed: bool,
    /// "binning" or "mount guide speed" when the step changed.
    pub reason: Option<&'static str>,
}

/// PHD2 `MyFrame::GetPixelScale`.
#[must_use]
pub fn pixel_scale(pixel_size_um: f64, focal_length_mm: f64, binning: i32) -> f64 {
    206.265 * pixel_size_um * f64::from(binning) / focal_length_mm
}

/// `CalstepDialog::GetCalibrationDistance`: `ceil(max(25 px, 20″ / scale))`.
#[must_use]
pub fn get_calibration_distance(focal_length_mm: f64, pixel_size_um: f64, binning: i32) -> i32 {
    const NOMINAL_DISTANCE_ARCSECS: f64 = 20.0;
    const MIN_DISTANCE: f64 = DEFAULT_DISTANCE_PX as f64;
    let pixel_scale = pixel_scale(pixel_size_um, focal_length_mm, binning);
    to_int(f64::max(MIN_DISTANCE, NOMINAL_DISTANCE_ARCSECS / pixel_scale).ceil())
}

/// [`get_calibration_distance`] for a [`GuideOptics`].
#[must_use]
pub fn get_calibration_distance_for(optics: &GuideOptics) -> i32 {
    get_calibration_distance(optics.focal_length_mm, optics.pixel_size_um, optics.binning)
}

/// `CalstepDialog::GetCalibrationStepSize`. Returns the pulse size in ms rounded up to the next
/// multiple of 50 ms and the image scale used (″/px).
#[must_use]
pub fn get_calibration_step_size(
    focal_length_mm: f64,
    pixel_size_um: f64,
    binning: i32,
    guide_speed: f64,
    desired_steps: i32,
    declination_deg: f64,
    distance_px: i32,
) -> (i32, f64) {
    let image_scale = pixel_scale(pixel_size_um, focal_length_mm, binning); // arc-sec per pixel
    let total_duration = f64::from(distance_px) * image_scale / (15.0 * guide_speed); // 15 arc-sec/sec is sidereal rate
    let mut pulse = total_duration / f64::from(desired_steps) * 1000.0; // milliseconds at DEC=0
    let max_pulse = total_duration / MIN_STEPS * 1000.0; // max pulse size to still get MIN steps
    pulse = f64::min(max_pulse, pulse / radians(declination_deg).cos()); // UI forces abs(Dec) <= 60 degrees
    // C# `(int)Math.Ceiling(pulse / 50.0) * 50` (the cast binds before the multiplication)
    let steps = to_int((pulse / 50.0).ceil());
    (steps.wrapping_mul(50), image_scale) // round up to nearest 50 ms
}

/// Guide speed as the `CalstepDialog` derives it from the mount: the larger of the RA/Dec rates,
/// at least [`MIN_GUIDE_SPEED`]; `None` when the mount reports none.
#[must_use]
pub fn guide_speed_from_mount(mount: Option<&MountSnapshot>) -> Option<f64> {
    let ra = mount.and_then(|m| m.guide_rate_ra).filter(|v| *v > 0.0);
    let dec = mount.and_then(|m| m.guide_rate_dec).filter(|v| *v > 0.0);
    if ra.is_none() && dec.is_none() {
        return None;
    }

    let speed = if ra.unwrap_or(0.0) >= dec.unwrap_or(0.0) {
        ra.unwrap_or(0.0)
    } else {
        dec.unwrap_or(0.0)
    };
    Some(f64::max(speed, MIN_GUIDE_SPEED))
}

/// Recommended step and distance for the optics (`CalstepDialog` defaults / `OnReset`). When the
/// guide rate is unknown the PHD2 default step of 750 ms is returned. Declination is clamped to
/// the dialog's ±60° range and its absolute value is used, as in `CalstepDialog::DoRecalc`.
/// `desired_steps` defaults to [`DEFAULT_STEPS`] in the C# signature.
#[must_use]
pub fn recommend(
    optics: &GuideOptics,
    mount: Option<&MountSnapshot>,
    desired_steps: i32,
    declination_deg: Option<f64>,
) -> CalibrationStepRecommendation {
    let distance = if optics.focal_length_mm > 0.0 && optics.pixel_size_um > 0.0 {
        get_calibration_distance_for(optics)
    } else {
        DEFAULT_DISTANCE_PX
    };
    let speed = guide_speed_from_mount(mount);
    let Some(speed) = speed.filter(|_| optics.focal_length_mm > 0.0 && optics.pixel_size_um > 0.0)
    else {
        return CalibrationStepRecommendation {
            step_ms: DEFAULT_CALIBRATION_DURATION_MS,
            distance_px: distance,
            image_scale: optics.pixel_scale(),
            guide_speed: speed.unwrap_or(DEFAULT_MOUNT_GUIDE_SPEED),
            guide_speed_known: speed.is_some(),
        };
    };

    let dec = declination_deg
        .or_else(|| mount.and_then(|m| m.declination_deg))
        .unwrap_or(0.0)
        .clamp(MIN_DECLINATION_DEG, MAX_DECLINATION_DEG)
        .abs();
    let (step, scale) = get_calibration_step_size(
        optics.focal_length_mm,
        optics.pixel_size_um,
        optics.binning,
        speed,
        desired_steps,
        dec,
        distance,
    );
    CalibrationStepRecommendation {
        step_ms: step,
        distance_px: distance,
        image_scale: scale,
        guide_speed: speed,
        guide_speed_known: true,
    }
}

/// Port of `Scope::CheckCalibrationDuration`: at the start of a calibration, recompute the
/// distance when the binning changed, and the step when binning changed or the mount RA guide
/// rate differs by more than 5 % from the one recorded with the previous calibration. Nothing is
/// refined on the very first calibration or when the mount does not report guide rates.
///
/// `current_ra_guide_rate` is the mount-reported RA guide rate (× sidereal), `last_calibration`
/// the previous calibration (PHD2 `CalibrationDetails`).
#[must_use]
pub fn check_calibration_duration(
    current_duration_ms: i32,
    current_distance_px: i32,
    optics: &GuideOptics,
    current_ra_guide_rate: Option<f64>,
    last_calibration: Option<&CalibrationData>,
) -> CalibrationStepCheck {
    let orig_binning = last_calibration.map_or(1, |c| c.binning); // PHD2 default for orig_binning
    let binning_change = optics.binning != orig_binning;
    let mut distance = current_distance_px;
    let mut distance_changed = false;

    if binning_change && optics.focal_length_mm > 0.0 && optics.pixel_size_um > 0.0 {
        let new_distance = get_calibration_distance_for(optics);
        if new_distance != current_distance_px {
            distance = new_distance;
            distance_changed = true;
        }
    }

    let last_ra_speed = last_calibration
        .and_then(|c| c.guide_rate_ra)
        .unwrap_or(-1.0);
    // Don't check the step size on very first calibration and don't adjust if the reported mount
    // guide speeds are bogus
    let unchanged = CalibrationStepCheck {
        step_ms: current_duration_ms,
        distance_px: distance,
        step_changed: false,
        distance_changed,
        reason: None,
    };
    let Some(ra_speed) = current_ra_guide_rate else {
        return unchanged;
    };
    if ra_speed <= 0.0 || last_ra_speed <= 0.0 {
        return unchanged;
    }

    let refine_step_size = binning_change || (1.0 - ra_speed / last_ra_speed).abs() > 0.05;
    if !refine_step_size || optics.focal_length_mm <= 0.0 || optics.pixel_size_um <= 0.0 {
        return unchanged;
    }

    let (step, _) = get_calibration_step_size(
        optics.focal_length_mm,
        optics.pixel_size_um,
        optics.binning,
        ra_speed,
        DEFAULT_STEPS,
        0.0,
        distance,
    );
    CalibrationStepCheck {
        step_ms: step,
        distance_px: distance,
        step_changed: step != current_duration_ms,
        distance_changed,
        reason: Some(if binning_change {
            "binning"
        } else {
            "mount guide speed"
        }),
    }
}

/// C# `(int)d` for a double: truncates, saturates at the `i32` range, NaN is 0.
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# `(int)` conversion, saturating in Rust"
)]
fn to_int(d: f64) -> i32 {
    d as i32
}
