// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaDriverCommands.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (ControllerParameterCommands)

//! Configuration commands. The firmware answers `ok` to everything, also to what it ignores, so
//! the exact shape matters: type letter, axis letter, value.

use crate::adjuster::Axis;
use crate::settings::{AdjusterSettings, AxisSettings, BacklashMode, MOVE_CAP, ParameterSource};

/// The stepper driver settings, which the controller loses at power-off. Microsteps go first:
/// they change what a step means.
pub(crate) fn driver_configuration(settings: &AdjusterSettings) -> [String; 6] {
    let (x, y) = (&settings.oapa.azimuth, &settings.oapa.altitude);
    [
        format!("SX{}", x.microsteps),
        format!("SY{}", y.microsteps),
        format!("CX{}", x.run_current_ma),
        format!("HX{}", x.hold_percent),
        format!("CY{}", y.run_current_ma),
        format!("HY{}", y.hold_percent),
    ]
}

/// What the controller plans its alignment with. Factory factors are left out: it calibrates
/// itself when it has none.
pub(crate) fn controller_parameters(
    settings: &AdjusterSettings,
    tolerance_arcmin: Option<f64>,
    move_cap_limit: f64,
) -> Vec<String> {
    let oapa = &settings.oapa;
    let mut commands = Vec::with_capacity(5);
    if [oapa.azimuth, oapa.altitude]
        .iter()
        .all(|axis| axis.factor_source != ParameterSource::Default)
    {
        commands.push(format!(
            "$F={},{}",
            wire(settings.azimuth.steps_per_unit),
            wire(settings.altitude.steps_per_unit)
        ));
    }
    commands.push(backlash(
        Axis::Azimuth,
        oapa.azimuth.backlash_mode,
        &settings.azimuth,
    ));
    commands.push(backlash(
        Axis::Altitude,
        oapa.altitude.backlash_mode,
        &settings.altitude,
    ));
    commands.extend(tolerance_arcmin.map(tolerance));
    let cap = oapa
        .move_cap
        .clamp(MOVE_CAP.0, move_cap_limit.max(MOVE_CAP.0));
    commands.push(format!("$M={}", wire(cap)));
    commands
}

pub(crate) fn tolerance(arcmin: f64) -> String {
    format!("$T={arcmin}")
}

fn backlash(axis: Axis, mode: BacklashMode, settings: &AxisSettings) -> String {
    let mode = match mode {
        BacklashMode::Off => 'O',
        BacklashMode::Soft => 'S',
        BacklashMode::Full => 'F',
        BacklashMode::Unidirectional => 'U',
    };
    let positive = settings.backlash;
    let negative = settings.backlash_negative.unwrap_or(positive);
    format!(
        "$B={},{mode},{},{}",
        axis.letter(),
        wire(positive),
        wire(negative)
    )
}

/// The controller calculates in single precision; more digits are noise.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the wire has single precision"
)]
pub(crate) fn wire(value: f64) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    //! Ports of `OapaDriverCommandsTest`, the parts of `OapaFirmwareWireContractTest` that check
    //! commands, and the parameter tests of `OapaControllerAlignsTest`.

    use super::*;
    use crate::adjuster::AdjusterKind;

    fn settings() -> AdjusterSettings {
        AdjusterSettings::defaults(AdjusterKind::Oapa)
    }

    #[test]
    fn the_driver_configuration_is_type_first_with_microsteps_first() {
        let mut settings = settings();
        settings.oapa.altitude.microsteps = 4;
        settings.oapa.altitude.run_current_ma = 700;
        settings.oapa.altitude.hold_percent = 40;
        let commands = driver_configuration(&settings);
        assert_eq!(commands, ["SX16", "SY4", "CX600", "HX50", "CY700", "HY40"]);
        // The firmware's dispatcher: `C`, `H` or `S`, then the axis, then digits. Axis first
        // ("XC600") is acknowledged and ignored.
        for command in &commands {
            let (kind, value) = command.split_at(2);
            assert!(["SX", "SY", "CX", "CY", "HX", "HY"].contains(&kind));
            assert!(value.parse::<u32>().is_ok());
        }
    }

    #[test]
    fn the_parameters_carry_factors_backlash_tolerance_and_cap() {
        let mut settings = settings();
        settings.azimuth.steps_per_unit = 12.5;
        settings.altitude.steps_per_unit = 40.0;
        settings.oapa.azimuth.factor_source = ParameterSource::Calibrated;
        settings.oapa.altitude.factor_source = ParameterSource::Manual;
        settings.oapa.azimuth.backlash_mode = BacklashMode::Unidirectional;
        settings.azimuth.backlash = 14.78;
        settings.azimuth.backlash_negative = Some(10.21);
        settings.oapa.altitude.backlash_mode = BacklashMode::Soft;
        settings.altitude.backlash = 4.0;
        settings.oapa.move_cap = 90.0;
        assert_eq!(
            controller_parameters(&settings, Some(0.75), 120.0),
            [
                "$F=12.5,40",
                "$B=X,U,14.78,10.21",
                "$B=Y,S,4,4",
                "$T=0.75",
                "$M=90"
            ]
        );
    }

    #[test]
    fn factory_factors_are_not_sent() {
        let mut settings = settings();
        settings.oapa.altitude.factor_source = ParameterSource::Calibrated;
        let commands = controller_parameters(&settings, None, 120.0);
        assert!(!commands.iter().any(|command| command.starts_with("$F=")));
        assert!(!commands.iter().any(|command| command.starts_with("$T=")));
    }

    #[test]
    fn the_move_cap_stays_within_what_the_controller_accepts() {
        let mut settings = settings();
        for (cap, limit, expected) in [
            (250.0, 180.0, "$M=180"),
            (250.0, 120.0, "$M=120"),
            (150.0, 180.0, "$M=150"),
        ] {
            settings.oapa.move_cap = cap;
            let commands = controller_parameters(&settings, None, limit);
            assert_eq!(commands.last().unwrap(), expected);
        }
    }
}
