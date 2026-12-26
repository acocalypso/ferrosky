// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPAVM.cs (settings, microsteps, gear factor, calibration result)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaBacklashMode.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaParameterSource.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Avalon/UniversalPolarAlignmentVM.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Properties/Settings.Designer.cs (defaults)

//! Settings of an adjuster, their limits and how they depend on each other.

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult};

use crate::aapa::AapaSettings;
use crate::adjuster::{AdjusterKind, Axis};
use crate::mlastro::MlastroSettings;
use crate::oapa::CalibrationResult;

/// Microstep values the OAPA stepper drivers support.
pub const SUPPORTED_MICROSTEPS: [u16; 9] = [1, 2, 4, 8, 16, 32, 64, 128, 256];

/// Steps per unit: below 1 is meaningless, above this it is a typo.
const FACTOR: (f64, f64) = (1.0, 100_000.0);
/// Backlash beyond 1.5 degrees is physically absurd.
const MAX_BACKLASH: f64 = 90.0;
/// Largest move cap that can be asked for; the controller may accept less.
pub(crate) const MOVE_CAP: (f64, f64) = (1.0, 300.0);
const ARCMIN_PER_TURN: f64 = 360.0 * 60.0;
const UNCHANGED: f64 = 1e-6;

/// How an OAPA axis handles its play when it reverses, in the controller's own alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BacklashMode {
    /// Plain moves.
    Off,
    /// One move, longer by 75 % of the play.
    Soft,
    /// One move, longer by the whole play.
    #[default]
    Full,
    /// Overshoot and return, so that the final approach always comes from the engaged side.
    Unidirectional,
}

/// Where the current value of a calibration parameter came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParameterSource {
    /// Factory default; never sent to the controller.
    #[default]
    Default,
    /// Typed in.
    Manual,
    /// Measured by the controller.
    Calibrated,
    /// Computed from the gear train.
    Gear,
}

/// Settings both adjusters have for each axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisSettings {
    /// Controller steps per unit of the axis (the gear ratio on Avalon, steps per arcminute on
    /// OAPA). On AAPA it always follows from [`AapaSettings`]; `MLAstro` RPA takes angles.
    pub steps_per_unit: f64,
    /// Feed value sent with every move; steps per second on AAPA. On `MLAstro` RPA the speed level
    /// 1 to 5, which the device keeps for both axes: the azimuth value counts, and connecting
    /// takes over the level of the device.
    pub speed: u32,
    /// The motor turns the axis the other way round.
    pub reversed: bool,
    /// Mechanical play in units of the axis (entering the positive direction on OAPA). `MLAstro` RPA
    /// compensates in its firmware and ignores it.
    pub backlash: f64,
    /// Play entering the negative direction when it differs; OAPA only.
    pub backlash_negative: Option<f64>,
}

/// A known reduction from which the steps per arcminute follow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GearTrain {
    /// Motor turns per axis turn, for example 100 for a 100:1 worm.
    pub ratio: f64,
    /// Full steps per motor turn.
    pub motor_steps: u32,
}

impl GearTrain {
    /// Steps per arcminute with `microsteps`.
    #[must_use]
    pub fn steps_per_arcmin(self, microsteps: u16) -> f64 {
        f64::from(self.motor_steps) * f64::from(microsteps) * self.ratio / ARCMIN_PER_TURN
    }
}

/// OAPA settings of one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OapaAxis {
    /// Origin of [`AxisSettings::steps_per_unit`].
    pub factor_source: ParameterSource,
    /// Origin of the backlash.
    pub backlash_source: ParameterSource,
    /// Backlash handling in the controller's alignment.
    pub backlash_mode: BacklashMode,
    /// Microsteps per full step, one of [`SUPPORTED_MICROSTEPS`].
    pub microsteps: u16,
    /// Motor current while moving, in mA.
    pub run_current_ma: u32,
    /// Motor current at rest, in percent of the run current.
    pub hold_percent: u32,
    /// When set, the steps per arcminute are computed from it.
    pub gear: Option<GearTrain>,
}

impl Default for OapaAxis {
    fn default() -> Self {
        Self {
            factor_source: ParameterSource::Default,
            backlash_source: ParameterSource::Default,
            backlash_mode: BacklashMode::Full,
            microsteps: 16,
            run_current_ma: 600,
            hold_percent: 50,
            gear: None,
        }
    }
}

/// Settings only OAPA has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OapaSettings {
    /// Azimuth axis.
    pub azimuth: OapaAxis,
    /// Altitude axis.
    pub altitude: OapaAxis,
    /// Largest single correction of the controller's alignment, in arcminutes. Above
    /// [`crate::oapa::MOVE_CAP_WARN_ABOVE`] the user should confirm that the platform can travel
    /// that far.
    pub move_cap: f64,
}

impl Default for OapaSettings {
    fn default() -> Self {
        Self {
            azimuth: OapaAxis::default(),
            altitude: OapaAxis::default(),
            move_cap: 30.0,
        }
    }
}

/// All settings of an adjuster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdjusterSettings {
    /// Azimuth axis.
    pub azimuth: AxisSettings,
    /// Altitude axis.
    pub altitude: AxisSettings,
    /// Wait after a correction before the next measurement.
    pub settle: Duration,
    /// OAPA settings; ignored by the others.
    pub oapa: OapaSettings,
    /// `MLAstro` RPA settings; ignored by the others.
    pub mlastro: MlastroSettings,
    /// AAPA settings; ignored by the others.
    pub aapa: AapaSettings,
}

impl AdjusterSettings {
    /// Factory settings of an adjuster.
    #[must_use]
    pub fn defaults(kind: AdjusterKind) -> Self {
        let aapa = AapaSettings::default();
        let (ratios, speed, settle) = match kind {
            AdjusterKind::AvalonUpa => ([2.0, 22.0], 700, 2),
            AdjusterKind::Oapa => ([1.0, 1.0], 1000, 2),
            AdjusterKind::MlastroRpa => ([1.0, 1.0], 3, 3),
            AdjusterKind::Aapa => (
                [
                    aapa.azimuth.steps_per_arcmin(),
                    aapa.altitude.steps_per_arcmin(),
                ],
                1500,
                3,
            ),
        };
        let axis = |steps_per_unit| AxisSettings {
            steps_per_unit,
            speed,
            reversed: false,
            backlash: 0.0,
            backlash_negative: None,
        };
        Self {
            azimuth: axis(ratios[0]),
            altitude: axis(ratios[1]),
            settle: Duration::from_secs(settle),
            oapa: OapaSettings::default(),
            mlastro: MlastroSettings::default(),
            aapa,
        }
    }

    /// The common settings of one axis.
    #[must_use]
    pub fn axis(&self, axis: Axis) -> &AxisSettings {
        match axis {
            Axis::Azimuth => &self.azimuth,
            Axis::Altitude => &self.altitude,
        }
    }

    fn axes_mut(&mut self) -> [(&mut AxisSettings, &mut OapaAxis); 2] {
        [
            (&mut self.azimuth, &mut self.oapa.azimuth),
            (&mut self.altitude, &mut self.oapa.altitude),
        ]
    }

    /// Apply the limits of `kind`. Values that are not numbers and microsteps the driver cannot
    /// do are refused.
    pub fn normalized(mut self, kind: AdjusterKind) -> DeviceResult<Self> {
        let speeds = speed_range(kind);
        for (axis, oapa) in self.axes_mut() {
            axis.steps_per_unit = limited("steps per unit", axis.steps_per_unit, FACTOR)?;
            axis.speed = axis.speed.clamp(*speeds.start(), *speeds.end());
            axis.backlash = limited("backlash", axis.backlash, (0.0, MAX_BACKLASH))?;
            axis.backlash_negative = axis
                .backlash_negative
                .map(|play| limited("backlash", play, (0.0, MAX_BACKLASH)))
                .transpose()?;
            if kind == AdjusterKind::Oapa {
                if !SUPPORTED_MICROSTEPS.contains(&oapa.microsteps) {
                    return Err(DeviceError::invalid(format!(
                        "{} microsteps are not supported by the stepper driver",
                        oapa.microsteps
                    )));
                }
                if let Some(gear) = &mut oapa.gear {
                    if !(gear.ratio.is_finite() && gear.ratio > 0.0) {
                        return Err(DeviceError::invalid("the gear ratio must be above zero"));
                    }
                    gear.motor_steps = gear.motor_steps.clamp(1, 100_000);
                }
                oapa.hold_percent = oapa.hold_percent.min(100);
            }
        }
        if kind == AdjusterKind::AvalonUpa {
            // The altitude axis of the UPA carries no configured play.
            self.altitude.backlash = 0.0;
            self.azimuth.backlash_negative = None;
            self.altitude.backlash_negative = None;
        }
        self.oapa.move_cap = limited("move cap", self.oapa.move_cap, MOVE_CAP)?;
        match kind {
            AdjusterKind::AvalonUpa | AdjusterKind::Oapa => {}
            AdjusterKind::MlastroRpa => {
                self.mlastro = self.mlastro.normalized()?;
                self.altitude.speed = self.azimuth.speed;
                self.azimuth.steps_per_unit = 1.0;
                self.altitude.steps_per_unit = 1.0;
            }
            AdjusterKind::Aapa => {
                self.aapa = self.aapa.normalized()?;
                // A factor of its own could contradict the gear and make every move wrong.
                self.azimuth.steps_per_unit = self.aapa.azimuth.steps_per_arcmin();
                self.altitude.steps_per_unit = self.aapa.altitude.steps_per_arcmin();
                self.azimuth.backlash_negative = None;
                self.altitude.backlash_negative = None;
            }
        }
        Ok(self)
    }

    /// Let dependent OAPA values follow an edit of `previous`.
    ///
    /// Steps per arcminute scale with the microsteps: a stale factor would make every move wrong
    /// by that ratio and could drive an axis into its end stop. So changed microsteps rescale a
    /// factor that was left alone, a gear train computes it, and a value that was edited counts
    /// as typed in.
    #[must_use]
    pub fn reconciled(mut self, previous: &Self) -> Self {
        let mut before = *previous;
        for ((axis, oapa), (old_axis, old)) in self.axes_mut().into_iter().zip(before.axes_mut()) {
            let edited = |new: f64, old: f64| (new - old).abs() > UNCHANGED;
            if let Some(gear) = oapa.gear {
                axis.steps_per_unit = gear
                    .steps_per_arcmin(oapa.microsteps)
                    .clamp(FACTOR.0, FACTOR.1);
                oapa.factor_source = ParameterSource::Gear;
            } else if edited(axis.steps_per_unit, old_axis.steps_per_unit) {
                if oapa.factor_source == old.factor_source {
                    oapa.factor_source = ParameterSource::Manual;
                }
            } else if oapa.microsteps != old.microsteps {
                let scale = f64::from(oapa.microsteps) / f64::from(old.microsteps.max(1));
                axis.steps_per_unit = (axis.steps_per_unit * scale).clamp(FACTOR.0, FACTOR.1);
            }
            let negative = |axis: &AxisSettings| axis.backlash_negative.unwrap_or(axis.backlash);
            if oapa.backlash_source == old.backlash_source
                && (edited(axis.backlash, old_axis.backlash)
                    || edited(negative(axis), negative(old_axis)))
            {
                oapa.backlash_source = ParameterSource::Manual;
            }
        }
        self
    }

    /// Take over what the controller measured. The play is the mean of the two directions: a
    /// split the mechanism does not have would bias every reversal.
    #[must_use]
    pub fn with_calibration(mut self, result: &CalibrationResult) -> Self {
        let measured = result.factors.into_iter().zip(result.play);
        for ((axis, oapa), (factor, play)) in self.axes_mut().into_iter().zip(measured) {
            axis.steps_per_unit = factor.clamp(FACTOR.0, FACTOR.1);
            oapa.factor_source = ParameterSource::Calibrated;
            oapa.gear = None;
            if let Some((mean, mode)) = play {
                axis.backlash = mean.clamp(0.0, MAX_BACKLASH);
                axis.backlash_negative = None;
                oapa.backlash_mode = mode;
                oapa.backlash_source = ParameterSource::Calibrated;
            }
        }
        self
    }
}

/// Speeds the reference implementations offer; OAPA firmware clamps to the same maximum.
pub(crate) fn speed_range(kind: AdjusterKind) -> std::ops::RangeInclusive<u32> {
    match kind {
        AdjusterKind::AvalonUpa => 100..=1000,
        AdjusterKind::Oapa => 100..=3000,
        AdjusterKind::MlastroRpa => 1..=5,
        // The range the AAPA firmware clamps to.
        AdjusterKind::Aapa => 50..=2500,
    }
}

pub(crate) fn limited(what: &str, value: f64, (low, high): (f64, f64)) -> DeviceResult<f64> {
    if value.is_finite() {
        Ok(value.clamp(low, high))
    } else {
        Err(DeviceError::invalid(format!("{what} must be a number")))
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the values are exact")]
mod tests {
    //! Ports of `OapaMicrostepTest`, `OapaSpeedRangeTest` and the settings tests of
    //! `OapaControllerAlignsTest`.

    use super::*;

    fn calibrated() -> AdjusterSettings {
        let mut settings = AdjusterSettings::defaults(AdjusterKind::Oapa);
        settings.azimuth.steps_per_unit = 400.0;
        settings.altitude.steps_per_unit = 800.0;
        settings.oapa.azimuth.factor_source = ParameterSource::Calibrated;
        settings.oapa.altitude.factor_source = ParameterSource::Calibrated;
        settings
    }

    #[test]
    fn microsteps_rescale_the_factor_of_their_axis_and_keep_its_source() {
        let before = calibrated();
        let mut edit = before;
        edit.oapa.azimuth.microsteps = 8;
        let after = edit.reconciled(&before);
        assert_eq!(after.azimuth.steps_per_unit, 200.0);
        assert_eq!(after.altitude.steps_per_unit, 800.0);
        assert_eq!(
            after.oapa.azimuth.factor_source,
            ParameterSource::Calibrated
        );
        assert_eq!(after.reconciled(&after), after);

        let mut edit = before;
        edit.oapa.altitude.microsteps = 32;
        let after = edit.reconciled(&before);
        assert_eq!(after.altitude.steps_per_unit, 1600.0);
        assert_eq!(after.azimuth.steps_per_unit, 400.0);
    }

    #[test]
    fn microsteps_the_driver_cannot_do_are_refused() {
        let mut settings = calibrated();
        settings.oapa.azimuth.microsteps = 3;
        assert!(settings.normalized(AdjusterKind::Oapa).is_err());
        assert!(SUPPORTED_MICROSTEPS.is_sorted());
    }

    #[test]
    fn the_gear_ratio_gives_steps_per_arcminute() {
        let gear = |ratio, motor_steps| GearTrain { ratio, motor_steps };
        assert!((gear(100.0, 200).steps_per_arcmin(16) - 14.8148).abs() < 1e-3);
        assert!((gear(144.0, 400).steps_per_arcmin(8) - 21.3333).abs() < 1e-3);
    }

    #[test]
    fn with_a_gear_train_the_factor_follows_it_until_a_calibration() {
        let before = AdjusterSettings::defaults(AdjusterKind::Oapa);
        let mut edit = before;
        edit.oapa.azimuth.gear = Some(GearTrain {
            ratio: 100.0,
            motor_steps: 200,
        });
        let geared = edit.reconciled(&before);
        assert!((geared.azimuth.steps_per_unit - 14.8148).abs() < 1e-3);
        assert_eq!(geared.oapa.azimuth.factor_source, ParameterSource::Gear);
        assert_eq!(geared.oapa.altitude.factor_source, ParameterSource::Default);

        let mut edit = geared;
        edit.oapa.azimuth.microsteps = 32;
        let finer = edit.reconciled(&geared);
        assert!((finer.azimuth.steps_per_unit - 29.6296).abs() < 1e-3);

        let measured = finer.with_calibration(&CalibrationResult {
            factors: [15.02, 14.98],
            play: [Some((6.0, BacklashMode::Unidirectional)), None],
        });
        assert_eq!(measured.oapa.azimuth.gear, None);
        assert_eq!(measured.azimuth.steps_per_unit, 15.02);
        assert_eq!(measured.azimuth.backlash, 6.0);
        assert_eq!(
            measured.oapa.azimuth.backlash_mode,
            BacklashMode::Unidirectional
        );
        assert_eq!(
            measured.oapa.altitude.backlash_source,
            ParameterSource::Default
        );
    }

    #[test]
    fn an_edited_value_counts_as_typed_in() {
        let before = calibrated();
        let mut edit = before;
        edit.azimuth.steps_per_unit = 20.0;
        edit.altitude.backlash = 4.0;
        let after = edit.reconciled(&before);
        assert_eq!(after.oapa.azimuth.factor_source, ParameterSource::Manual);
        assert_eq!(
            after.oapa.altitude.factor_source,
            ParameterSource::Calibrated
        );
        assert_eq!(after.oapa.altitude.backlash_source, ParameterSource::Manual);
    }

    #[test]
    fn values_stay_within_the_limits_of_the_adjuster() {
        let mut settings = calibrated();
        settings.azimuth.steps_per_unit = 0.2;
        settings.azimuth.speed = 9999;
        settings.altitude.backlash = 400.0;
        settings.oapa.move_cap = 400.0;
        let oapa = settings.normalized(AdjusterKind::Oapa).unwrap();
        assert_eq!(oapa.azimuth.steps_per_unit, 1.0);
        assert_eq!(oapa.azimuth.speed, 3000);
        assert_eq!(oapa.altitude.backlash, 90.0);
        assert_eq!(oapa.oapa.move_cap, 300.0);
        let avalon = settings.normalized(AdjusterKind::AvalonUpa).unwrap();
        assert_eq!(avalon.altitude.backlash, 0.0);

        settings.azimuth.steps_per_unit = f64::NAN;
        assert!(settings.normalized(AdjusterKind::Oapa).is_err());
    }
}
