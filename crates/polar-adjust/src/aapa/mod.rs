// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Astrophilos
// Copyright (c) 2026 Blayzer-Astro
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b Alignment/AlignmentEngine.cs (steps, backlash, limit per correction)
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b Alignment/AutoPilotController.cs (ends of a run)
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b AAPA/AAPAControllerService.cs (link parameters)
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b Properties/Settings.Designer.cs (defaults)
// Ported-From: https://github.com/AstrophilosLab/AAPA@16e83a73cf3ef761d7f21f7f577ae4371adf6ad5 AAPA_for_softwareWIFI.ino (ranges, motion profile)

//! AAPA (Astrophilos Automated Polar Alignment): stepper axes that are told how many steps to go.
//!
//! The controller knows no angles. The steps per arcminute follow from the gear ratio, the motor
//! and the microsteps; [`calibration::calibrate_ratio`] measures the ratio on the sky.

pub mod calibration;
mod protocol;

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use futures::future::BoxFuture;

use crate::adjuster::{AdjusterKind, Axis, Direction, MotionPermit, MoveOutcome};
use crate::port::ControlLines;
use crate::session::Family;
use crate::settings::{AxisSettings, GearTrain, SUPPORTED_MICROSTEPS, limited};

pub(crate) use protocol::{
    Report, accepted, adopt_microsteps, configuration, movement_timeout, refused, steps_to_go,
    warning,
};

/// TCP port of the controller.
pub const DEFAULT_TCP_PORT: u16 = 23;
/// Largest move [`StepMoves::move_steps`] accepts, in steps.
pub const MAX_STEP_MOVE: i32 = 1_000_000;

/// Accelerations the firmware accepts, in steps per second squared.
const ACCELERATION: (u32, u32) = (10, 1500);
const GEAR_RATIO: (f64, f64) = (0.001, 1_000_000.0);
/// Largest correction that can be asked for, in arcminutes.
const MAX_CORRECTION: (f64, f64) = (0.1, 120.0);

pub(crate) const FAMILY: Family = Family {
    kind: AdjusterKind::Aapa,
    name: "AAPA",
    stop: b":STOP\n",
    end_run: b"",
    question: ":STATUS",
    parse: protocol::parse_status,
    acknowledges_frame: false,
    tolerance_arcmin: Some(0.01),
    idle_ends_move: true,
    // The motor runs on without the link, and the azimuth counter starts anew with the board.
    dropout_ends_move: true,
    keeps_engagement: true,
    control_lines: ControlLines::Lowered,
    reply_timeout: Duration::from_millis(1500),
    boot_delay: Duration::from_millis(1500),
    reopen_delays: &[
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(3),
    ],
    max_relative_move: 120.0,
};

/// Moves in motor steps, for a mechanism whose gear ratio is not known yet.
pub trait StepMoves: Send + Sync {
    /// Move one axis by motor steps as the controller counts them, without reversal and backlash,
    /// and wait until it is there. At most [`MAX_STEP_MOVE`].
    fn move_steps(
        &self,
        permit: MotionPermit,
        axis: Axis,
        steps: i32,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>>;
}

/// AAPA settings of one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AapaAxis {
    /// Motor turns per axis turn, and full steps per motor turn.
    pub gear: GearTrain,
    /// Microsteps per full step. The value a connected controller reports wins.
    pub microsteps: u16,
    /// Acceleration in steps per second squared, 10 to 1500.
    pub acceleration: u32,
}

impl AapaAxis {
    /// Steps per arcminute of the axis.
    #[must_use]
    pub fn steps_per_arcmin(&self) -> f64 {
        self.gear.steps_per_arcmin(self.microsteps)
    }

    fn normalized(mut self) -> DeviceResult<Self> {
        if !SUPPORTED_MICROSTEPS.contains(&self.microsteps) {
            return Err(DeviceError::invalid(format!(
                "{} microsteps are not supported by the stepper driver",
                self.microsteps
            )));
        }
        if !(self.gear.ratio.is_finite() && self.gear.ratio > 0.0) {
            return Err(DeviceError::invalid("the gear ratio must be above zero"));
        }
        self.gear.ratio = self.gear.ratio.clamp(GEAR_RATIO.0, GEAR_RATIO.1);
        self.gear.motor_steps = self.gear.motor_steps.clamp(1, 100_000);
        self.acceleration = self.acceleration.clamp(ACCELERATION.0, ACCELERATION.1);
        Ok(self)
    }
}

impl Default for AapaAxis {
    fn default() -> Self {
        Self {
            gear: GearTrain {
                ratio: 1.0,
                motor_steps: 200,
            },
            microsteps: 16,
            acceleration: 500,
        }
    }
}

/// Settings only AAPA has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AapaSettings {
    /// Azimuth axis.
    pub azimuth: AapaAxis,
    /// Altitude axis.
    pub altitude: AapaAxis,
    /// Largest correction of each axis per measurement, in arcminutes.
    pub max_correction: f64,
    /// Corrections after which an automated run gives up; 0 for no limit.
    pub max_iterations: u32,
}

impl Default for AapaSettings {
    fn default() -> Self {
        Self {
            azimuth: AapaAxis::default(),
            altitude: AapaAxis::default(),
            max_correction: 30.0,
            max_iterations: 20,
        }
    }
}

impl AapaSettings {
    /// The settings of one axis.
    #[must_use]
    pub fn axis(&self, axis: Axis) -> &AapaAxis {
        match axis {
            Axis::Azimuth => &self.azimuth,
            Axis::Altitude => &self.altitude,
        }
    }

    pub(crate) fn axis_mut(&mut self, axis: Axis) -> &mut AapaAxis {
        match axis {
            Axis::Azimuth => &mut self.azimuth,
            Axis::Altitude => &mut self.altitude,
        }
    }

    pub(crate) fn normalized(mut self) -> DeviceResult<Self> {
        self.azimuth = self.azimuth.normalized()?;
        self.altitude = self.altitude.normalized()?;
        self.max_correction = limited("largest correction", self.max_correction, MAX_CORRECTION)?;
        Ok(self)
    }

    /// The next correction of a run that has made `corrections` so far.
    pub(crate) fn next_correction(
        &self,
        error: [f64; 2],
        corrections: u32,
    ) -> DeviceResult<[f64; 2]> {
        if self.max_iterations > 0 && corrections >= self.max_iterations {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!(
                    "the alignment is not within the tolerance after {corrections} corrections"
                ),
            )
            .with_reason("polar-adjuster-not-converging"));
        }
        let amounts = self.correction(error);
        if amounts.iter().all(|amount| amount.abs() <= 0.0) {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "the error is outside the tolerance but less than one motor step; check the gear \
                 ratio",
            )
            .with_reason("polar-adjuster-gear-ratio"));
        }
        Ok(amounts)
    }

    /// The moves in arcminutes that answer a measured error: the whole error up to the limit, and
    /// nothing for an axis that would move by less than one step.
    fn correction(&self, error: [f64; 2]) -> [f64; 2] {
        [Axis::Azimuth, Axis::Altitude].map(|axis| {
            let amount = error[axis.index()].clamp(-self.max_correction, self.max_correction);
            if (amount * self.axis(axis).steps_per_arcmin()).round().abs() < 1.0 {
                0.0
            } else {
                amount
            }
        })
    }
}

/// Whole motor steps for a move of `amount` arcminutes. A reversal is longer by the play of the
/// axis; one that nothing has moved yet has no known `side` to reverse from.
pub(crate) fn steps_with_play(
    amount: f64,
    axis: &AxisSettings,
    side: Option<Direction>,
) -> DeviceResult<f64> {
    let steps = (amount * axis.steps_per_unit).round();
    if steps.abs() < 1.0 {
        return Err(DeviceError::invalid(format!(
            "{amount:.2}' is less than one motor step; check the gear ratio"
        )));
    }
    let play = if side.is_some_and(|side| side != Direction::of(steps)) {
        (axis.backlash * axis.steps_per_unit).round()
    } else {
        0.0
    };
    Ok(steps + play.copysign(steps))
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the values are exact")]
mod tests {
    use super::*;

    #[test]
    fn a_correction_is_the_whole_error_up_to_the_limit() {
        let mut settings = AapaSettings::default();
        settings.azimuth.gear.ratio = 100.0;
        settings.altitude.gear.ratio = 100.0;
        assert_eq!(settings.correction([12.0, -45.0]), [12.0, -30.0]);
        // 14.8 steps per arcminute.
        assert_eq!(settings.correction([0.02, 0.05]), [0.0, 0.05]);
        // With the ratio of the factory settings one step is 6.75'.
        assert_eq!(AapaSettings::default().correction([3.0, 4.0]), [0.0, 4.0]);
    }

    #[test]
    fn settings_stay_within_what_the_firmware_takes() {
        let mut settings = AapaSettings::default();
        settings.azimuth.acceleration = 9000;
        settings.max_correction = 500.0;
        let limited = settings.normalized().unwrap();
        assert_eq!(limited.azimuth.acceleration, 1500);
        assert_eq!(limited.max_correction, 120.0);
        for (ratio, microsteps) in [(0.0, 16), (f64::NAN, 16), (1.0, 3)] {
            let mut settings = AapaSettings::default();
            settings.altitude.gear.ratio = ratio;
            settings.altitude.microsteps = microsteps;
            assert!(settings.normalized().is_err());
        }
    }
}
