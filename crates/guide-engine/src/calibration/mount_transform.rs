// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/MountTransform.cs (PHD2 src/mount.cpp, src/image_math.h a6c02722)

//! Port of `Calibration/MountTransform.cs`: camera and mount coordinate transforms (PHD2
//! `TransformCameraCoordinatesToMountCoordinates`, `TransformMountCoordinatesToCameraCoordinates`)
//! plus rate-based pulse helpers.
//!
//! Mount X is along the RA axis (positive = star displaced in the East-pulse direction, corrected
//! by a West pulse), mount Y along the Dec axis (positive = displaced in the North-pulse
//! direction, corrected by South).

use std::f64::consts::PI;

use super::calibration_data::CalibrationData;
use crate::core::directions::GuideDirection;
use crate::core::guide_point::GuidePoint;
use crate::core::pulse_command::PulseCommand;

/// Camera to mount coordinate transform of one calibration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MountTransform {
    /// Camera angle of the RA axis, radians.
    pub x_angle: f64,
    /// Camera angle of the Dec axis, radians.
    pub y_angle: f64,
    /// RA rate px/ms used for pulse lengths.
    pub x_rate: f64,
    /// Dec rate px/ms used for pulse lengths.
    pub y_rate: f64,
    /// PHD2 `m_yAngleError` = `norm(xAngle - yAngle + π/2)`, the orthogonality error (≈ π when
    /// Dec is mirrored).
    pub y_angle_error: f64,
}

impl MountTransform {
    /// Creates a transform from a calibration (PHD2 `Mount::SetCalibration`). `effective_x_rate`
    /// is the RA rate to use for pulse lengths (dec-compensated, PHD2 `m_xRate`); it defaults to
    /// the calibration's.
    #[must_use]
    pub fn from_calibration(calibration: &CalibrationData, effective_x_rate: Option<f64>) -> Self {
        Self::new(
            calibration.x_angle,
            calibration.y_angle,
            effective_x_rate.unwrap_or(calibration.x_rate),
            calibration.y_rate,
        )
    }

    /// Creates a transform from angles (radians) and rates (px/ms).
    #[must_use]
    pub fn new(x_angle: f64, y_angle: f64, x_rate: f64, y_rate: f64) -> Self {
        Self {
            x_angle,
            y_angle,
            x_rate,
            y_rate,
            y_angle_error: norm_angle(x_angle - y_angle + PI / 2.0),
        }
    }

    /// Port of `TransformCameraCoordinatesToMountCoordinates`. Returns invalid for an invalid
    /// input.
    #[must_use]
    pub fn camera_to_mount(&self, camera_vector: GuidePoint) -> GuidePoint {
        if !camera_vector.is_valid {
            return GuidePoint::INVALID;
        }

        let hyp = camera_vector.distance();
        let camera_theta = phd_angle(camera_vector.x, camera_vector.y);

        let x_angle = camera_theta - self.x_angle; // RA axis rotation vs camera X axis
        let y_angle = camera_theta - (self.x_angle + self.y_angle_error); // y_angle_error is the orthogonality error

        GuidePoint::new(x_angle.cos() * hyp, y_angle.sin() * hyp)
    }

    /// Port of `TransformMountCoordinatesToCameraCoordinates`. Returns invalid for an invalid
    /// input.
    #[must_use]
    pub fn mount_to_camera(&self, mount_vector: GuidePoint) -> GuidePoint {
        if !mount_vector.is_valid {
            return GuidePoint::INVALID;
        }

        let hyp = mount_vector.distance();
        let mut mount_theta = phd_angle(mount_vector.x, mount_vector.y);

        if self.y_angle_error.abs() > PI / 2.0 {
            mount_theta = -mount_theta;
        }

        let x_angle = mount_theta + self.x_angle;
        GuidePoint::new(x_angle.cos() * hyp, x_angle.sin() * hyp)
    }

    /// RA pulse for a mount-X distance in px: PHD2 `MoveOffset` (dir = dist > 0 ? West : East,
    /// ms = `ROUND(|dist / xRate|)`).
    #[must_use]
    pub fn ra_pulse(&self, mount_x_px: f64) -> PulseCommand {
        PulseCommand::new(
            if mount_x_px > 0.0 {
                GuideDirection::West
            } else {
                GuideDirection::East
            },
            pulse_ms(mount_x_px, self.x_rate),
        )
    }

    /// Dec pulse for a mount-Y distance in px: PHD2 `MoveOffset` (dir = dist > 0 ? South : North).
    #[must_use]
    pub fn dec_pulse(&self, mount_y_px: f64) -> PulseCommand {
        PulseCommand::new(
            if mount_y_px > 0.0 {
                GuideDirection::South
            } else {
                GuideDirection::North
            },
            pulse_ms(mount_y_px, self.y_rate),
        )
    }

    /// Pulse length for a distance at a rate: PHD2 `ROUND(fabs(dist / rate))`; 0 for an unusable
    /// rate. See [`pulse_ms`].
    #[must_use]
    pub fn pulse_ms(distance_px: f64, rate_px_per_ms: f64) -> i32 {
        pulse_ms(distance_px, rate_px_per_ms)
    }

    /// Expected star movement in px for a pulse (inverse of [`MountTransform::pulse_ms`]).
    #[must_use]
    pub fn pulse_distance_px(duration_ms: i32, rate_px_per_ms: f64) -> f64 {
        f64::from(duration_ms) * rate_px_per_ms
    }

    /// PHD2 `norm_angle`: value in `[-π, π)`.
    #[must_use]
    pub fn norm_angle(val: f64) -> f64 {
        norm_angle(val)
    }

    /// PHD2 `norm(val, start, end)`.
    #[must_use]
    pub fn norm(val: f64, start: f64, end: f64) -> f64 {
        norm(val, start, end)
    }

    /// Delta from the nearest multiple of 90°, degrees (PHD2 `orthoError`).
    #[must_use]
    pub fn orthogonality_error_degrees(x_angle: f64, y_angle: f64) -> f64 {
        degrees((norm_angle(x_angle - y_angle).abs() - PI / 2.0).abs())
    }

    /// Radians to degrees (`radians * 180.0 / π`).
    #[must_use]
    pub fn degrees(radians: f64) -> f64 {
        degrees(radians)
    }

    /// Degrees to radians (`degrees * π / 180.0`).
    #[must_use]
    pub fn radians(degrees: f64) -> f64 {
        radians(degrees)
    }
}

/// Pulse length for a distance at a rate: PHD2 `ROUND(fabs(dist / rate))` = `floor(x + 0.5)`; 0
/// for an unusable rate, saturating at `i32::MAX`.
#[must_use]
pub fn pulse_ms(distance_px: f64, rate_px_per_ms: f64) -> i32 {
    // C# `!(rate > 0) || IsInfinity(rate)`; the NaN case is covered by `is_nan`.
    if rate_px_per_ms.is_nan() || rate_px_per_ms <= 0.0 || rate_px_per_ms.is_infinite() {
        return 0;
    }

    let ms = ((distance_px / rate_px_per_ms).abs() + 0.5).floor();
    if ms >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        // an in-range integral double (NaN saturates to 0 as in .NET)
        #[allow(
            clippy::cast_possible_truncation,
            reason = "C# `(int)ms`, range checked above"
        )]
        let v = ms as i32;
        v
    }
}

/// PHD2 `norm_angle`: value in `[-π, π)`.
#[must_use]
pub fn norm_angle(val: f64) -> f64 {
    norm(val, -PI, PI)
}

/// PHD2 `norm(val, start, end)`.
#[must_use]
pub fn norm(val: f64, start: f64, end: f64) -> f64 {
    let range = end - start;
    let ofs = val - start;
    val - (ofs / range).floor() * range
}

/// Radians to degrees.
#[must_use]
pub fn degrees(radians: f64) -> f64 {
    radians * 180.0 / PI
}

/// Degrees to radians.
#[must_use]
pub fn radians(degrees: f64) -> f64 {
    degrees * PI / 180.0
}

/// `PHD_Point::Angle` semantics: 0 for the zero vector, else `atan2(y, x)`.
#[must_use]
pub fn phd_angle(dx: f64, dy: f64) -> f64 {
    if dx != 0.0 || dy != 0.0 {
        dy.atan2(dx)
    } else {
        0.0
    }
}

/// `PHD_Point a.Angle(b)`: angle of the vector from `b` to `a`.
#[must_use]
pub fn phd_angle_between(a: GuidePoint, b: GuidePoint) -> f64 {
    phd_angle(a.x - b.x, a.y - b.y)
}

impl CalibrationData {
    /// Deviation of the RA/Dec axes from perpendicular, degrees (PHD2 `orthoError`).
    #[must_use]
    pub fn orthogonality_error_deg(&self) -> f64 {
        MountTransform::orthogonality_error_degrees(self.x_angle, self.y_angle)
    }
}
