// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The one place that knows the adjusters: how a configured kind becomes a driver, and how its
//! settings map to those of `ferrosky-polar-adjust`.
//!
//! A new kind needs an entry in [`OPTIONS`] and an arm in [`library_kind`]; settings of its own
//! are added to [`to_library`] and [`from_library`].

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_dev_sim::SimWorld;
use ferrosky_polar_adjust::mlastro::DEFAULT_HOST;
use ferrosky_polar_adjust::{
    AapaAxis, AapaSettings, Address, AdjusterKind, AdjusterSettings, Axis, AxisMode, AxisSettings,
    BacklashMode, EngagementState, GearTrain, MlastroSettings, OapaAxis, OapaSettings, Overshoot,
    ParameterSource, PolarAdjuster, create_adjuster,
};
use ferrosky_proto::polar_adjuster::{
    PolarAapaAxisSettings, PolarAapaSettings, PolarAxisMode, PolarMlastroSettings, PolarOvershoot,
};
use ferrosky_proto::{
    PolarAdjusterAxis, PolarAdjusterAxisSettings, PolarAdjusterKind, PolarAdjusterOption,
    PolarAdjusterSettings, PolarBacklashMode, PolarGearTrain, PolarOapaAxisSettings,
    PolarOapaSettings, PolarParameterSource,
};

use super::sim::SimAdjuster;

/// Kind, product name, serial port, network, address when none is given.
type Offer = (
    PolarAdjusterKind,
    &'static str,
    bool,
    bool,
    Option<&'static str>,
);

const OPTIONS: &[Offer] = &[
    (
        PolarAdjusterKind::AvalonUpa,
        "Avalon UPA",
        true,
        false,
        None,
    ),
    (PolarAdjusterKind::Oapa, "OAPA", true, true, None),
    (
        PolarAdjusterKind::MlastroRpa,
        "MLAstro RPA",
        true,
        true,
        Some(DEFAULT_HOST),
    ),
    (PolarAdjusterKind::Aapa, "AAPA", true, true, None),
    (
        PolarAdjusterKind::External,
        "Other program",
        false,
        false,
        None,
    ),
    (
        PolarAdjusterKind::Simulator,
        "Simulator",
        false,
        false,
        None,
    ),
];

/// The adjusters this daemon can drive.
pub(super) fn options(simulated: bool) -> Vec<PolarAdjusterOption> {
    OPTIONS
        .iter()
        .filter(|(kind, ..)| simulated || *kind != PolarAdjusterKind::Simulator)
        .map(
            |&(kind, name, serial, network, address)| PolarAdjusterOption {
                kind,
                name: name.to_owned(),
                serial,
                network,
                default_address: address.map(str::to_owned),
            },
        )
        .collect()
}

/// The driver family of `kind`. The simulator behaves like an adjuster that needs the daemon to
/// plan its moves.
fn library_kind(kind: PolarAdjusterKind) -> Option<AdjusterKind> {
    match kind {
        // Another program has a driver of its own.
        PolarAdjusterKind::None | PolarAdjusterKind::External => None,
        PolarAdjusterKind::AvalonUpa | PolarAdjusterKind::Simulator => {
            Some(AdjusterKind::AvalonUpa)
        }
        PolarAdjusterKind::Oapa => Some(AdjusterKind::Oapa),
        PolarAdjusterKind::MlastroRpa => Some(AdjusterKind::MlastroRpa),
        PolarAdjusterKind::Aapa => Some(AdjusterKind::Aapa),
    }
}

/// `COM5`, `\\.\COM12` or a path such as `/dev/ttyUSB0`.
fn is_serial_port(text: &str) -> bool {
    let name = text.strip_prefix(r"\\.\").unwrap_or(text);
    text.starts_with('/')
        || name
            .get(..3)
            .is_some_and(|start| start.eq_ignore_ascii_case("COM"))
            && name.len() > 3
            && name[3..].bytes().all(|byte| byte.is_ascii_digit())
}

fn address(kind: PolarAdjusterKind, text: &str) -> DeviceResult<Address> {
    let text = text.trim();
    let network = OPTIONS
        .iter()
        .any(|(known, _, _, network, _)| *known == kind && *network);
    let parsed = if network && !is_serial_port(text) {
        library_kind(kind).and_then(|family| Address::parse_network(family, text).ok())
    } else {
        (!text.is_empty()).then(|| Address::Serial(text.to_owned()))
    };
    parsed.ok_or_else(|| {
        DeviceError::invalid(format!(
            "'{text}' is neither a serial port nor a network address of the polar adjuster"
        ))
        .with_reason("polar-adjuster-address-invalid")
        .with_arg("address", text)
    })
}

/// The driver of a configured adjuster. Opens nothing.
pub(super) fn build(
    kind: PolarAdjusterKind,
    at: &str,
    settings: Option<&PolarAdjusterSettings>,
    engagement: &EngagementState,
    world: Option<&Arc<SimWorld>>,
) -> DeviceResult<Arc<dyn PolarAdjuster>> {
    let family = library_kind(kind).ok_or_else(|| {
        DeviceError::new(
            ErrorKind::Conflict,
            "the profile has no motorized polar adjuster",
        )
        .with_reason("polar-adjuster-none")
    })?;
    let settings = to_library(kind, settings);
    if kind == PolarAdjusterKind::Simulator {
        let world = world.ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotSupported,
                "the simulated polar adjuster needs a daemon with simulated devices",
            )
            .with_reason("polar-adjuster-simulator-only")
        })?;
        return Ok(Arc::new(SimAdjuster::new(world.clone(), &settings)?));
    }
    create_adjuster(family, &address(kind, at)?, settings, engagement.clone())
}

pub(crate) fn axis(axis: PolarAdjusterAxis) -> Axis {
    match axis {
        PolarAdjusterAxis::Azimuth => Axis::Azimuth,
        PolarAdjusterAxis::Altitude => Axis::Altitude,
    }
}

/// Settings for the driver; the factory settings of `kind` without any.
pub(super) fn to_library(
    kind: PolarAdjusterKind,
    settings: Option<&PolarAdjusterSettings>,
) -> AdjusterSettings {
    let mut library =
        AdjusterSettings::defaults(library_kind(kind).unwrap_or(AdjusterKind::AvalonUpa));
    if let Some(settings) = settings {
        library.azimuth = axis_to_library(&settings.azimuth);
        library.altitude = axis_to_library(&settings.altitude);
        library.settle = Duration::try_from_secs_f64(settings.settle_s).unwrap_or(library.settle);
        library.oapa = OapaSettings {
            azimuth: oapa_to_library(&settings.oapa.azimuth),
            altitude: oapa_to_library(&settings.oapa.altitude),
            move_cap: settings.oapa.move_cap_arcmin,
        };
        library.mlastro = mlastro_to_library(&settings.mlastro);
        library.aapa = AapaSettings {
            azimuth: aapa_to_library(&settings.aapa.azimuth),
            altitude: aapa_to_library(&settings.aapa.altitude),
            max_correction: settings.aapa.max_correction_arcmin,
            max_iterations: settings.aapa.max_iterations,
        };
    }
    library
}

fn mlastro_to_library(settings: &PolarMlastroSettings) -> MlastroSettings {
    MlastroSettings {
        axis_mode: match settings.axis_mode {
            PolarAxisMode::Both => AxisMode::Both,
            PolarAxisMode::Larger => AxisMode::Larger,
        },
        fraction: settings.fraction,
        max_step: settings.max_step_arcmin,
        overshoot: match settings.overshoot {
            PolarOvershoot::Off => Overshoot::Off,
            PolarOvershoot::Up => Overshoot::Up,
            PolarOvershoot::Down => Overshoot::Down,
        },
        overshoot_up: settings.overshoot_up_arcmin,
        overshoot_down: settings.overshoot_down_arcmin,
        auto_reverse: settings.auto_reverse,
    }
}

fn mlastro_from_library(settings: &MlastroSettings) -> PolarMlastroSettings {
    PolarMlastroSettings {
        axis_mode: match settings.axis_mode {
            AxisMode::Both => PolarAxisMode::Both,
            AxisMode::Larger => PolarAxisMode::Larger,
        },
        fraction: settings.fraction,
        max_step_arcmin: settings.max_step,
        overshoot: match settings.overshoot {
            Overshoot::Off => PolarOvershoot::Off,
            Overshoot::Up => PolarOvershoot::Up,
            Overshoot::Down => PolarOvershoot::Down,
        },
        overshoot_up_arcmin: settings.overshoot_up,
        overshoot_down_arcmin: settings.overshoot_down,
        auto_reverse: settings.auto_reverse,
    }
}

fn aapa_to_library(axis: &PolarAapaAxisSettings) -> AapaAxis {
    AapaAxis {
        gear: GearTrain {
            ratio: axis.gear.ratio,
            motor_steps: axis.gear.motor_steps,
        },
        microsteps: axis.microsteps,
        acceleration: axis.acceleration,
    }
}

fn aapa_from_library(axis: &AapaAxis) -> PolarAapaAxisSettings {
    PolarAapaAxisSettings {
        gear: PolarGearTrain {
            ratio: axis.gear.ratio,
            motor_steps: axis.gear.motor_steps,
        },
        microsteps: axis.microsteps,
        acceleration: axis.acceleration,
    }
}

/// Axes that still have the gear ratio of the factory settings, which fits no AAPA.
pub(super) fn gear_ratio_missing(adjuster: &dyn PolarAdjuster) -> Vec<PolarAdjusterAxis> {
    if adjuster.kind() != AdjusterKind::Aapa {
        return Vec::new();
    }
    let settings = adjuster.settings();
    let factory = AapaAxis::default().gear.ratio;
    [PolarAdjusterAxis::Azimuth, PolarAdjusterAxis::Altitude]
        .into_iter()
        .filter(|which| {
            let ratio = settings.aapa.axis(axis(*which)).gear.ratio;
            (ratio - factory).abs() < f64::EPSILON
        })
        .collect()
}

fn axis_to_library(axis: &PolarAdjusterAxisSettings) -> AxisSettings {
    AxisSettings {
        steps_per_unit: axis.steps_per_unit,
        speed: axis.speed,
        reversed: axis.reversed,
        backlash: axis.backlash,
        backlash_negative: axis.backlash_negative,
    }
}

fn oapa_to_library(axis: &PolarOapaAxisSettings) -> OapaAxis {
    let source = |source| match source {
        PolarParameterSource::Default => ParameterSource::Default,
        PolarParameterSource::Manual => ParameterSource::Manual,
        PolarParameterSource::Calibrated => ParameterSource::Calibrated,
        PolarParameterSource::Gear => ParameterSource::Gear,
    };
    OapaAxis {
        factor_source: source(axis.factor_source),
        backlash_source: source(axis.backlash_source),
        backlash_mode: match axis.backlash_mode {
            PolarBacklashMode::Off => BacklashMode::Off,
            PolarBacklashMode::Soft => BacklashMode::Soft,
            PolarBacklashMode::Full => BacklashMode::Full,
            PolarBacklashMode::Unidirectional => BacklashMode::Unidirectional,
        },
        microsteps: axis.microsteps,
        run_current_ma: axis.run_current_ma,
        hold_percent: axis.hold_percent,
        gear: axis.gear.map(|gear| GearTrain {
            ratio: gear.ratio,
            motor_steps: gear.motor_steps,
        }),
    }
}

/// Settings for the profile and the API.
pub(super) fn from_library(settings: &AdjusterSettings) -> PolarAdjusterSettings {
    PolarAdjusterSettings {
        azimuth: axis_from_library(&settings.azimuth),
        altitude: axis_from_library(&settings.altitude),
        settle_s: settings.settle.as_secs_f64(),
        oapa: PolarOapaSettings {
            azimuth: oapa_from_library(&settings.oapa.azimuth),
            altitude: oapa_from_library(&settings.oapa.altitude),
            move_cap_arcmin: settings.oapa.move_cap,
        },
        mlastro: mlastro_from_library(&settings.mlastro),
        aapa: PolarAapaSettings {
            azimuth: aapa_from_library(&settings.aapa.azimuth),
            altitude: aapa_from_library(&settings.aapa.altitude),
            max_correction_arcmin: settings.aapa.max_correction,
            max_iterations: settings.aapa.max_iterations,
        },
    }
}

fn axis_from_library(axis: &AxisSettings) -> PolarAdjusterAxisSettings {
    PolarAdjusterAxisSettings {
        steps_per_unit: axis.steps_per_unit,
        speed: axis.speed,
        reversed: axis.reversed,
        backlash: axis.backlash,
        backlash_negative: axis.backlash_negative,
    }
}

fn oapa_from_library(axis: &OapaAxis) -> PolarOapaAxisSettings {
    let source = |source| match source {
        ParameterSource::Default => PolarParameterSource::Default,
        ParameterSource::Manual => PolarParameterSource::Manual,
        ParameterSource::Calibrated => PolarParameterSource::Calibrated,
        ParameterSource::Gear => PolarParameterSource::Gear,
    };
    PolarOapaAxisSettings {
        factor_source: source(axis.factor_source),
        backlash_source: source(axis.backlash_source),
        backlash_mode: match axis.backlash_mode {
            BacklashMode::Off => PolarBacklashMode::Off,
            BacklashMode::Soft => PolarBacklashMode::Soft,
            BacklashMode::Full => PolarBacklashMode::Full,
            BacklashMode::Unidirectional => PolarBacklashMode::Unidirectional,
        },
        microsteps: axis.microsteps,
        run_current_ma: axis.run_current_ma,
        hold_percent: axis.hold_percent,
        gear: axis.gear.map(|gear| PolarGearTrain {
            ratio: gear.ratio,
            motor_steps: gear.motor_steps,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_apart_and_ports_are_not_taken_for_hosts() {
        let oapa = |text| address(PolarAdjusterKind::Oapa, text);
        for port in ["COM5", "com12", r"\\.\COM10", "/dev/ttyUSB0", " COM5 "] {
            assert_eq!(oapa(port).unwrap(), Address::Serial(port.trim().into()));
        }
        assert_eq!(oapa("oapa.local").unwrap().to_string(), "oapa.local:2323");
        assert_eq!(oapa("com.example:9").unwrap().to_string(), "com.example:9");
        for wrong in ["", "  ", "host:0", "a b"] {
            let error = oapa(wrong).unwrap_err();
            assert_eq!(error.reason.unwrap().id, "polar-adjuster-address-invalid");
        }
        let network = |kind, text| address(kind, text).unwrap().to_string();
        assert_eq!(network(PolarAdjusterKind::Aapa, "10.0.0.7"), "10.0.0.7:23");
        for (text, expected) in [
            ("", "ws://MLAstroRPA.local:80/ws"),
            ("10.0.0.7", "ws://10.0.0.7:80/ws"),
        ] {
            assert_eq!(network(PolarAdjusterKind::MlastroRpa, text), expected);
        }
        assert!(address(PolarAdjusterKind::Aapa, "").is_err());
        // The UPA has no network connection.
        assert!(matches!(
            address(PolarAdjusterKind::AvalonUpa, "upa").unwrap(),
            Address::Serial(_)
        ));
    }

    #[test]
    fn settings_survive_the_way_through_the_library() {
        for kind in [
            PolarAdjusterKind::AvalonUpa,
            PolarAdjusterKind::Oapa,
            PolarAdjusterKind::MlastroRpa,
            PolarAdjusterKind::Aapa,
        ] {
            let mut settings = from_library(&to_library(kind, None));
            settings.azimuth.reversed = true;
            settings.altitude.backlash_negative = Some(3.5);
            settings.settle_s = 4.5;
            settings.oapa.move_cap_arcmin = 90.0;
            settings.oapa.altitude = PolarOapaAxisSettings {
                factor_source: PolarParameterSource::Gear,
                backlash_source: PolarParameterSource::Calibrated,
                backlash_mode: PolarBacklashMode::Unidirectional,
                microsteps: 64,
                run_current_ma: 800,
                hold_percent: 20,
                gear: Some(PolarGearTrain {
                    ratio: 100.0,
                    motor_steps: 400,
                }),
            };
            settings.mlastro = PolarMlastroSettings {
                axis_mode: PolarAxisMode::Larger,
                fraction: 0.5,
                max_step_arcmin: 60.0,
                overshoot: PolarOvershoot::Up,
                overshoot_up_arcmin: 7.0,
                overshoot_down_arcmin: 8.0,
                auto_reverse: true,
            };
            settings.aapa.altitude = PolarAapaAxisSettings {
                gear: PolarGearTrain {
                    ratio: 120.0,
                    motor_steps: 400,
                },
                microsteps: 32,
                acceleration: 700,
            };
            settings.aapa.max_correction_arcmin = 12.0;
            settings.aapa.max_iterations = 5;
            assert_eq!(from_library(&to_library(kind, Some(&settings))), settings);
        }
        let factory = from_library(&to_library(PolarAdjusterKind::Oapa, None));
        assert_eq!(factory.mlastro, PolarMlastroSettings::default());
        assert_eq!(factory.aapa, PolarAapaSettings::default());
        assert_eq!(
            PolarOapaSettings::default(),
            from_library(&to_library(PolarAdjusterKind::Oapa, None)).oapa
        );
    }

    #[test]
    fn the_simulator_is_offered_only_with_simulated_devices() {
        let kinds = |simulated| {
            options(simulated)
                .iter()
                .any(|option| option.kind == PolarAdjusterKind::Simulator)
        };
        assert!(kinds(true) && !kinds(false));
        let build = build(
            PolarAdjusterKind::Simulator,
            "",
            None,
            &EngagementState::default(),
            None,
        );
        assert_eq!(
            build.err().unwrap().reason.unwrap().id,
            "polar-adjuster-simulator-only"
        );
    }
}
