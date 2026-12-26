// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/InternalGuiderOptions.cs

//! Engine settings built from `settings.guiding.internal`. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/InternalGuiderOptions.cs`.
//!
//! PINS keeps the options as strings in the profile's plugin settings, with a PHD2 fallback per
//! setting. Ferrosky has a typed [`InternalGuiderOptions`] section in the profile, so this module
//! keeps the parts that remain: the engine settings ([`engine_settings`], C#
//! `ToEngineSettings`), the setting definitions for the advanced settings sheet
//! ([`DEFINITIONS`], C# `Definitions`) and the string get/set by name with the C# validation
//! ([`get`], [`set`], C# `GetString`/`TrySet`/`Validate`).
//!
//! The guide source (camera or simulator) is `settings.guiding.source` in Ferrosky, not an
//! internal guider setting. The actions `ForgetPeriodicError` and `SimulateFault` have
//! descriptors here but no stored value: [`set`] validates them and stores nothing, the guider
//! runs them.

use std::collections::BTreeMap;

use ferrosky_guide_engine::algorithms::{BacklashModel, GuideAlgorithmKind};
use ferrosky_guide_engine::calibration::adjuster::RotatorGuideCamera;
use ferrosky_guide_engine::calibration::calibration_process::CalibrationSettings;
use ferrosky_guide_engine::calibration::step_calculator::DEFAULT_CALIBRATION_DURATION_MS;
use ferrosky_guide_engine::core::{DecGuideMode, GuideAxis};
use ferrosky_guide_engine::guiding::dither_planner::DitherMode as EngineDitherMode;
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, BacklashSettings, GuiderSettings, SafetySettings, SettleParams,
};
use ferrosky_guide_engine::imaging::frame_preprocessor::NoiseReduction as EngineNoiseReduction;
use ferrosky_guide_engine::incidents::IncidentSettings;
use ferrosky_guide_engine::multi_star::types::MultiStarOptions;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::stars::star_finder_options::StarFinderOptions;
use ferrosky_profile::InternalGuiderOptions;
use ferrosky_profile::settings::{
    BacklashModelChoice, DecGuideModeChoice, DitherMode, GuideAlgorithmChoice, GuidePulseOutput,
    NoiseReduction, RotatorTurnsGuideCamera, WormPeriodUnit,
};

use crate::SettleSpec;

/// NINA's profile defaults for settling, used for missing or non-positive values (C#
/// `DefaultSettlePixels`, `DefaultSettleTimeSeconds`, `DefaultSettleTimeoutSeconds`).
pub const DEFAULT_SETTLE: SettleSpec = SettleSpec {
    pixels: 1.5,
    time_s: 10.0,
    timeout_s: 40.0,
};

/// Rejects the options the engine cannot run: `ResistSwitch` on RA, as PINS and the settings
/// validation do. (`GaussianProcess` and `ZFilter` are not selectable, as in PINS.)
///
/// # Errors
/// The first unsupported option, as text.
pub fn check_supported(o: &InternalGuiderOptions) -> Result<(), String> {
    if o.ra.algorithm == GuideAlgorithmChoice::ResistSwitch {
        return Err("resistSwitch is a Dec algorithm".into());
    }
    Ok(())
}

/// The engine settings of `o` (C# `ToEngineSettings`). A guide focal length of 0 takes
/// `fallback_focal_length_mm` (the equipment's guide optics; PINS falls back to the PHD2
/// profile's focal length); 0 there too leaves the image scale unknown.
///
/// # Errors
/// An option the engine does not support ([`check_supported`]).
pub fn engine_settings(
    o: &InternalGuiderOptions,
    fallback_focal_length_mm: f64,
) -> Result<GuiderSettings, String> {
    check_supported(o)?;
    let step_ms = i32::try_from(o.calibration_step_ms).unwrap_or(i32::MAX);
    let max_stars = i32::try_from(o.max_stars).unwrap_or(i32::MAX);
    let focal_length_mm = if o.focal_length_mm > 0.0 {
        o.focal_length_mm
    } else if fallback_focal_length_mm.is_finite() && fallback_focal_length_mm > 0.0 {
        fallback_focal_length_mm
    } else {
        0.0
    };
    Ok(GuiderSettings {
        exposure_ms: o.exposure_s * 1000.0,
        binning: i32::from(o.binning.max(1)),
        gain: o.gain.filter(|g| *g >= 0),
        offset: o.offset.filter(|g| *g >= 0),
        focal_length_mm,
        pixel_size_um: o.pixel_size_um,
        noise_reduction: match o.noise_reduction {
            NoiseReduction::Mean2x2 => EngineNoiseReduction::Mean2x2,
            NoiseReduction::Median3x3 => EngineNoiseReduction::Median3x3,
            NoiseReduction::None => EngineNoiseReduction::None,
        },
        star_finder: StarFinderOptions {
            search_region: i32::try_from(o.search_region_px).unwrap_or(i32::MAX),
            min_hfd: o.min_hfd_px,
            max_hfd: o.max_hfd_px,
            min_snr: o.min_snr,
            saturation_adu: u16::try_from(o.saturation_adu.min(65535)).unwrap_or(u16::MAX),
            max_stars: if o.multi_star { max_stars } else { 1 },
            ..StarFinderOptions::default()
        },
        multi_star: MultiStarOptions {
            multi_star_enabled: o.multi_star && max_stars > 1,
            mass_change_threshold_enabled: o.mass_change_enabled,
            mass_change_threshold: o.mass_change_threshold,
            primary_dropout_fallback: o.primary_dropout_fallback,
            ..MultiStarOptions::default()
        },
        calibration: CalibrationSettings {
            step_ms: if step_ms > 0 {
                step_ms
            } else {
                DEFAULT_CALIBRATION_DURATION_MS
            },
            assume_orthogonal: o.assume_orthogonal,
            ..CalibrationSettings::default()
        },
        auto_calibration_step: step_ms <= 0,
        ra_algorithm: algorithm(o, GuideAxis::Ra),
        dec_algorithm: algorithm(o, GuideAxis::Dec),
        dec_guide_mode: match o.dec_guide_mode {
            DecGuideModeChoice::Auto => DecGuideMode::Auto,
            DecGuideModeChoice::North => DecGuideMode::North,
            DecGuideModeChoice::South => DecGuideMode::South,
            DecGuideModeChoice::Off => DecGuideMode::Off,
            DecGuideModeChoice::Drift => DecGuideMode::Drift,
        },
        max_ra_duration_ms: i32::try_from(o.max_ra_duration_ms).unwrap_or(i32::MAX),
        max_dec_duration_ms: i32::try_from(o.max_dec_duration_ms).unwrap_or(i32::MAX),
        min_pulse_ms: i32::try_from(o.min_pulse_ms).unwrap_or(i32::MAX),
        simultaneous_pulses: o.simultaneous_pulses,
        backlash: BacklashSettings {
            enabled: o.backlash_compensation,
            pulse_ms: i32::try_from(o.backlash_pulse_ms).unwrap_or(i32::MAX),
            model: match o.backlash_model {
                BacklashModelChoice::Fixed => BacklashModel::Fixed,
                BacklashModelChoice::PlayModel => BacklashModel::PlayModel,
            },
            remeasure_after_slew_deg: o.backlash_remeasure_after_slew_deg,
            ..BacklashSettings::default()
        },
        pulse_model: o.pulse_model,
        live_hints: o.live_hints,
        // the incident disk budget (`incident_budget_mb`) is not an engine setting: the store
        // takes it (T73)
        incidents: IncidentSettings {
            enabled: o.incident_recorder,
            ..IncidentSettings::default()
        },
        dither_mode: match o.dither_mode {
            DitherMode::Spiral => EngineDitherMode::Spiral,
            DitherMode::Random => EngineDitherMode::Random,
        },
        dither_scale: o.dither_scale,
        dec_flip_required: o.dec_flip_required,
        verify_dec_after_flip: o.verify_dec_after_flip,
        rotator_turns_guide_camera: match o.rotator_turns_guide_camera {
            RotatorTurnsGuideCamera::No => RotatorGuideCamera::No,
            RotatorTurnsGuideCamera::Yes => RotatorGuideCamera::Yes,
            RotatorTurnsGuideCamera::Reversed => RotatorGuideCamera::Reversed,
        },
        dec_compensation: o.dec_compensation,
        fast_recenter: o.fast_recenter,
        safety: SafetySettings {
            reacquire_timeout_sec: f64::from(o.reacquire_timeout_s),
            max_pulse_duty: f64::from(o.max_pulse_duty_percent) / 100.0,
            ..SafetySettings::default()
        },
        ..GuiderSettings::default()
    })
}

/// The algorithm of one axis with its PHD2 parameters (C# `Algorithm`). "None" is the identity
/// algorithm, which ignores a min move as PHD2 does.
fn algorithm(o: &InternalGuiderOptions, axis: GuideAxis) -> AlgorithmSettings {
    let (choice, aggression, hysteresis, lowpass2, min_move) = match axis {
        GuideAxis::Ra => (
            o.ra.algorithm,
            o.ra.aggression,
            o.ra.hysteresis,
            o.ra.lowpass2_aggressiveness_pct,
            o.ra.min_move_px,
        ),
        GuideAxis::Dec => (
            o.dec.algorithm,
            o.dec.aggression,
            o.dec.hysteresis,
            o.dec.lowpass2_aggressiveness_pct,
            o.dec.min_move_px,
        ),
    };
    let mut p = BTreeMap::new();
    if min_move > 0.0 {
        p.insert("minMove".to_owned(), min_move);
    }
    let kind = match choice {
        GuideAlgorithmChoice::Hysteresis => {
            p.insert("aggression".to_owned(), aggression);
            p.insert("hysteresis".to_owned(), hysteresis);
            GuideAlgorithmKind::Hysteresis
        }
        GuideAlgorithmChoice::Lowpass2 => {
            p.insert("aggressiveness".to_owned(), lowpass2);
            GuideAlgorithmKind::Lowpass2
        }
        GuideAlgorithmChoice::Lowpass => GuideAlgorithmKind::Lowpass,
        GuideAlgorithmChoice::ResistSwitch => {
            p.insert("aggression".to_owned(), aggression);
            p.insert(
                "fastSwitch".to_owned(),
                if o.dec.fast_switch { 1.0 } else { 0.0 },
            );
            GuideAlgorithmKind::ResistSwitch
        }
        GuideAlgorithmChoice::Predictive => {
            // no min move: a dead band only adds error to its filtered estimate
            let mut p = BTreeMap::new();
            if axis == GuideAxis::Ra {
                let seconds = o.worm_period_unit == WormPeriodUnit::Seconds;
                p.insert("pace".to_owned(), o.ra.correction_pace);
                p.insert(
                    "periodicError".to_owned(),
                    if o.periodic_error_prediction {
                        1.0
                    } else {
                        0.0
                    },
                );
                p.insert(
                    "wormTeeth".to_owned(),
                    if seconds {
                        0.0
                    } else {
                        f64::from(o.worm_teeth)
                    },
                );
                p.insert(
                    "wormPeriod".to_owned(),
                    if seconds { o.worm_period_s } else { 0.0 },
                );
            } else {
                p.insert("pace".to_owned(), o.dec.correction_pace);
            }
            return AlgorithmSettings {
                kind: GuideAlgorithmKind::Predictive,
                parameters: Some(p),
            };
        }
        GuideAlgorithmChoice::None => {
            return AlgorithmSettings::new(GuideAlgorithmKind::Identity);
        }
    };
    AlgorithmSettings {
        kind,
        parameters: Some(p),
    }
}

/// The simulator preset named `name` (case-insensitive), `GoodMount` when unknown (C#
/// `SimulatorScenario` property).
#[must_use]
pub fn simulator_scenario(name: &str) -> SimulatorScenario {
    SimulatorScenario::presets()
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
        .unwrap_or_else(SimulatorScenario::good_mount)
}

/// The settle criteria of a request, NINA's defaults for non-positive values (C#
/// `SettleFromProfile`).
#[must_use]
pub fn settle_params(s: &SettleSpec) -> SettleParams {
    let pick = |v: f64, d: f64| if v.is_finite() && v > 0.0 { v } else { d };
    SettleParams::new(
        pick(s.pixels, DEFAULT_SETTLE.pixels),
        pick(s.time_s, DEFAULT_SETTLE.time_s),
        pick(s.timeout_s, DEFAULT_SETTLE.timeout_s),
    )
}

/// Value type of a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingType {
    /// `true`/`false`.
    Bool,
    /// Integer.
    Int,
    /// Floating point.
    Double,
    /// One of the options.
    Enum,
    /// A command, not a stored value (options = its arguments, if any).
    Action,
}

impl SettingType {
    /// The C# type name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Double => "double",
            Self::Enum => "enum",
            Self::Action => "action",
        }
    }
}

/// Definition of one internal guider setting (C# `SettingDef`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingDef {
    /// Name (PINS name, used by the settings API).
    pub name: &'static str,
    /// Label.
    pub label: &'static str,
    /// Group.
    pub group: &'static str,
    /// Type.
    pub kind: SettingType,
    /// Default value as text.
    pub default: &'static str,
    /// Shown in the basic view.
    pub basic: bool,
    /// Unit.
    pub unit: Option<&'static str>,
    /// Minimum.
    pub min: Option<f64>,
    /// Maximum.
    pub max: Option<f64>,
    /// Enum options.
    pub options: &'static [&'static str],
    /// A change applies only after a reconnect.
    pub requires_reconnect: bool,
    /// Description.
    pub description: &'static str,
    /// Setting this one depends on.
    pub depends_on: Option<&'static str>,
    /// Values of `depends_on` for which this one applies.
    pub applies_to: &'static [&'static str],
}

const fn def(
    name: &'static str,
    label: &'static str,
    group: &'static str,
    kind: SettingType,
    default: &'static str,
) -> SettingDef {
    SettingDef {
        name,
        label,
        group,
        kind,
        default,
        basic: false,
        unit: None,
        min: None,
        max: None,
        options: &[],
        requires_reconnect: false,
        description: "",
        depends_on: None,
        applies_to: &[],
    }
}

impl SettingDef {
    const fn basic(mut self) -> Self {
        self.basic = true;
        self
    }
    const fn unit(mut self, unit: &'static str) -> Self {
        self.unit = Some(unit);
        self
    }
    const fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }
    const fn options(mut self, options: &'static [&'static str]) -> Self {
        self.options = options;
        self
    }
    const fn reconnect(mut self) -> Self {
        self.requires_reconnect = true;
        self
    }
    const fn describe(mut self, d: &'static str) -> Self {
        self.description = d;
        self
    }
    const fn depends(mut self, on: &'static str, values: &'static [&'static str]) -> Self {
        self.depends_on = Some(on);
        self.applies_to = values;
        self
    }
}

const RA_ALGORITHMS: &[&str] = &["Hysteresis", "Lowpass2", "Lowpass", "None", "Predictive"];
const DEC_ALGORITHMS: &[&str] = &[
    "ResistSwitch",
    "Hysteresis",
    "Lowpass2",
    "Lowpass",
    "None",
    "Predictive",
];
const PREDICTIVE_ALGORITHMS: &[&str] = &["Predictive"];
const WORM_TEETH_UNIT: &[&str] = &["Teeth"];
const WORM_SECONDS_UNIT: &[&str] = &["Seconds"];
const SIMULATOR_FAULTS: &[&str] = &[
    "Clouds",
    "Bump",
    "MountStopsResponding",
    "CameraFailure",
    "Runaway",
];
const ALGORITHM_DESCRIPTION: &str = "Predictive (experimental) learns the seeing and the mount's own motion from the guide frames and corrects the error it predicts for the next frame, so aggression, hysteresis and min move don't apply to it.";
const CORRECTION_PACE_DESCRIPTION: &str = "Share of the remaining error the Predictive algorithm corrects per frame: 0.5 takes an offset out over 2-3 frames without swinging past zero, 1 corrects all of it at once. Drift and periodic error are always corrected in full.";
const RA_AGGRESSION_ALGORITHMS: &[&str] = &["Hysteresis"];
const DEC_AGGRESSION_ALGORITHMS: &[&str] = &["ResistSwitch", "Hysteresis"];
const HYSTERESIS_ALGORITHMS: &[&str] = &["Hysteresis"];
const LOWPASS2_ALGORITHMS: &[&str] = &["Lowpass2"];
const RA_MIN_MOVE_ALGORITHMS: &[&str] = &["Hysteresis", "Lowpass2", "Lowpass"];
const DEC_MIN_MOVE_ALGORITHMS: &[&str] = &["ResistSwitch", "Hysteresis", "Lowpass2", "Lowpass"];
const SIMULATOR_SCENARIOS: &[&str] = &[
    "GoodMount",
    "PoorPeriodicError",
    "HighSeeing",
    "Backlash",
    "Clouds",
    "HotPixelHeavy",
    "HarmonicDrive",
    "UMi20S",
    "UMi20SHeavy",
    "UMi17R",
];

use SettingType::{Action, Bool, Double, Enum, Int};

/// The internal guider settings with their metadata (C# `Definitions`).
pub const DEFINITIONS: &[SettingDef] = &[
    // Camera
    def("ExposureSeconds", "Exposure", "Camera", Double, "1").basic().unit("s").range(0.01, 30.0),
    def("Gain", "Gain", "Camera", Int, "-1").basic().range(-1.0, 10000.0)
        .describe("-1 uses the gain of the guide camera's settings."),
    def("Offset", "Offset", "Camera", Int, "-1").range(-1.0, 10000.0)
        .describe("-1 uses the offset of the guide camera's settings."),
    def("Binning", "Binning", "Camera", Int, "1").basic().range(1.0, 4.0),
    def("FocalLengthMm", "Guide focal length", "Camera", Double, "0").basic().unit("mm").range(0.0, 10000.0)
        .describe("Focal length of the guide scope (or main scope with an OAG). Needed for arcsec values and calibration step."),
    def("PixelSizeUm", "Pixel size override", "Camera", Double, "0").unit("µm").range(0.0, 50.0)
        .describe("0 uses the camera driver's pixel size."),
    def("NoiseReduction", "Noise reduction", "Camera", Enum, "None").options(&["None", "Mean2x2", "Median3x3"]),
    def("UseDarkLibrary", "Use dark library", "Camera", Bool, "true").basic()
        .describe("Subtract darks: the native library if built, otherwise PHD2's dark library for this camera size."),
    def("PulseOutput", "Guide output", "Camera", Enum, "Mount").basic().options(&["Mount", "CameraST4"]).reconnect()
        .describe("Mount: pulse guiding through the connected mount driver. CameraST4: through the guide camera's ST4 port."),
    // Stars
    def("MultiStar", "Multi-star guiding", "Stars", Bool, "true").basic(),
    def("MaxStars", "Max guide stars", "Stars", Int, "9").basic().range(1.0, 12.0),
    def("MinSnr", "Min star SNR", "Stars", Double, "6").basic().range(3.0, 100.0),
    def("SearchRegion", "Search region", "Stars", Int, "15").unit("px").range(7.0, 50.0),
    def("MinHfd", "Min star HFD", "Stars", Double, "1.5").unit("px").range(0.1, 10.0),
    def("MaxHfd", "Max star HFD", "Stars", Double, "20").unit("px").range(1.0, 50.0),
    def("MassChangeEnabled", "Star mass change detection", "Stars", Bool, "true"),
    def("MassChangeThreshold", "Mass change threshold", "Stars", Double, "0.5").range(0.1, 1.0),
    def("PrimaryDropoutFallback", "Keep guiding on secondaries", "Stars", Bool, "true")
        .describe("When the primary star drops out for a frame, estimate its position from ≥3 agreeing secondary stars."),
    def("SaturationAdu", "Saturation ADU", "Stars", Int, "0").range(0.0, 65535.0)
        .describe("0 = detect saturation from the star profile."),
    // Algorithms
    def("RaAlgorithm", "RA algorithm", "Algorithms", Enum, "Predictive").basic().options(RA_ALGORITHMS)
        .describe(ALGORITHM_DESCRIPTION),
    def("RaAggression", "RA aggression", "Algorithms", Double, "0.7").basic().range(0.0, 1.0)
        .describe("Share of the error corrected per frame (0..1).").depends("RaAlgorithm", RA_AGGRESSION_ALGORITHMS),
    def("RaHysteresis", "RA hysteresis", "Algorithms", Double, "0.1").range(0.0, 0.5)
        .depends("RaAlgorithm", HYSTERESIS_ALGORITHMS),
    def("RaLowpass2Aggressiveness", "RA Lowpass2 aggressiveness", "Algorithms", Double, "80").unit("%").range(0.0, 120.0)
        .depends("RaAlgorithm", LOWPASS2_ALGORITHMS),
    def("RaMinMove", "RA min move", "Algorithms", Double, "0").unit("px").range(0.0, 5.0)
        .describe("0 = automatic from the image scale.").depends("RaAlgorithm", RA_MIN_MOVE_ALGORITHMS),
    def("RaCorrectionPace", "RA correction pace", "Algorithms", Double, "0.5").range(0.2, 1.0)
        .describe(CORRECTION_PACE_DESCRIPTION).depends("RaAlgorithm", PREDICTIVE_ALGORITHMS),
    def("PeriodicErrorPrediction", "Periodic error prediction", "Algorithms", Bool, "true")
        .describe("Learns the periodic error of the RA worm and corrects it before it shows. The learned curve is kept per profile and mount.")
        .depends("RaAlgorithm", PREDICTIVE_ALGORITHMS),
    def("WormPeriodUnit", "RA worm period in", "Algorithms", Enum, "Teeth").options(&["Teeth", "Seconds"])
        .describe("Give the RA worm as the teeth of its wheel or as its period in seconds, e.g. from the mount's manual or a PEC tool. Seconds also suit a drive whose period is no whole tooth count (e.g. a belt stage). Only the chosen one is used.")
        .depends("RaAlgorithm", PREDICTIVE_ALGORITHMS),
    def("WormTeeth", "RA worm wheel teeth", "Algorithms", Int, "0").range(0.0, 2000.0)
        .describe("Teeth of the RA worm wheel (e.g. 180 on an EQ6-R, 135 on an HEQ5); gives the exact worm period. 0 = detect the period from the guide frames.")
        .depends("WormPeriodUnit", WORM_TEETH_UNIT),
    def("WormPeriodSeconds", "RA worm period", "Algorithms", Double, "0").unit("s").range(0.0, 1200.0)
        .describe("Period of the RA worm in seconds (e.g. 478.7 for 180 teeth); it is then not detected. After a meridian flip its phase is learned anew, as without a tooth count. 0 = detect the period from the guide frames; the guider takes 180 to 1200 s.")
        .depends("WormPeriodUnit", WORM_SECONDS_UNIT),
    def("ForgetPeriodicError", "Forget periodic error", "Algorithms", Action, "")
        .describe("Forgets the periodic error learned for this mount, e.g. after the worm was adjusted; it is then learned anew.")
        .depends("RaAlgorithm", PREDICTIVE_ALGORITHMS),
    def("DecAlgorithm", "Dec algorithm", "Algorithms", Enum, "Predictive").basic().options(DEC_ALGORITHMS)
        .describe(ALGORITHM_DESCRIPTION),
    def("DecAggression", "Dec aggression", "Algorithms", Double, "1.0").basic().range(0.0, 1.0)
        .depends("DecAlgorithm", DEC_AGGRESSION_ALGORITHMS),
    def("DecHysteresis", "Dec hysteresis", "Algorithms", Double, "0.1").range(0.0, 0.5)
        .depends("DecAlgorithm", HYSTERESIS_ALGORITHMS),
    def("DecLowpass2Aggressiveness", "Dec Lowpass2 aggressiveness", "Algorithms", Double, "80").unit("%").range(0.0, 120.0)
        .depends("DecAlgorithm", LOWPASS2_ALGORITHMS),
    def("DecFastSwitch", "Dec fast switch", "Algorithms", Bool, "true").depends("DecAlgorithm", &["ResistSwitch"]),
    def("DecMinMove", "Dec min move", "Algorithms", Double, "0").unit("px").range(0.0, 5.0)
        .describe("0 = automatic from the image scale.").depends("DecAlgorithm", DEC_MIN_MOVE_ALGORITHMS),
    def("DecCorrectionPace", "Dec correction pace", "Algorithms", Double, "0.5").range(0.2, 1.0)
        .describe(CORRECTION_PACE_DESCRIPTION).depends("DecAlgorithm", PREDICTIVE_ALGORITHMS),
    def("DecGuideMode", "Dec guide mode", "Algorithms", Enum, "Auto").basic().options(&["Auto", "North", "South", "Off", "Drift"])
        .describe("Auto guides Dec both ways, North or South one way only, Off not at all. Drift follows the drift: it measures the Dec drift while guiding and guides only against it, so the Dec gears never reverse and backlash stops mattering; it switches when the drift reverses and guides both ways until the drift is known, while settling and to bring back a large error."),
    def("MaxRaDurationMs", "Max RA pulse", "Algorithms", Int, "2500").unit("ms").range(50.0, 8000.0),
    def("MaxDecDurationMs", "Max Dec pulse", "Algorithms", Int, "2500").unit("ms").range(50.0, 8000.0),
    def("MinPulseMs", "Min pulse", "Algorithms", Int, "20").unit("ms").range(0.0, 50.0)
        .describe("Shorter guide pulses are rounded to 0 or to this length: some mounts mishandle very short pulses. 0 = any length."),
    def("SimultaneousPulses", "Simultaneous RA and Dec pulses", "Algorithms", Bool, "false")
        .describe("Sends a frame's RA and Dec pulses at the same time instead of one after the other. Only with outputs that time both axes separately."),
    def("BacklashCompensation", "Dec backlash compensation", "Algorithms", Bool, "false"),
    def("BacklashPulseMs", "Dec backlash pulse", "Algorithms", Int, "20").unit("ms").range(20.0, 8000.0),
    def("BacklashModel", "Dec backlash model", "Algorithms", Enum, "Fixed").options(&["Fixed", "PlayModel"])
        .describe("Fixed adds the Dec backlash pulse at every Dec reversal and adjusts it slowly, as PHD2 does. Play model tracks where the Dec gear is inside its play: while the error is only seeing it holds back corrections that would just cross the play, and a needed reversal is lengthened by the play that is left. It learns the size and shape of the play from the calibration and from every reversal, also when the play changes over the night, and the Dec backlash pulse is only its first guess. It needs the Predictive Dec algorithm; with the other algorithms the fixed pulse is used.")
        .depends("BacklashCompensation", &["true"]),
    def("BacklashRemeasureAfterSlewDeg", "Re-measure Dec play after a slew of", "Algorithms", Double, "5").unit("°").range(0.0, 180.0)
        .describe("When guiding starts after the mount moved farther than this or changed pier side, the play model measures the play again first: Dec pulses North until the star follows, then South back to the start. The gear then rests on a known side and the model knows the play at the new target. Takes about 10 to 20 guide frames. 0 = never.")
        .depends("BacklashModel", &["PlayModel"]),
    def("PulseModel", "Pulse model", "Algorithms", Bool, "true")
        .describe("Learns from the dithers how far a guide pulse really moves the star on each axis, and sizes the pulses by it, so a calibration that is off no longer makes the guiding over- or under-correct. It starts as calibrated, changes only what the dithers clearly show, and keeps what it learned per profile and mount until the next calibration."),
    def("LiveHints", "Live coaching hints", "Algorithms", Bool, "true")
        .describe("Analyses the guiding statistics while guiding and raises coaching hints."),
    // Calibration
    def("CalibrationStepMs", "Calibration step", "Calibration", Int, "0").unit("ms").range(0.0, 10000.0)
        .describe("0 = automatic from optics, guide rate and declination."),
    def("ReuseCalibration", "Reuse calibration", "Calibration", Bool, "true")
        .describe("Keep the calibration across sessions and adjust it for declination and pier side."),
    def("AssumeOrthogonal", "Assume Dec orthogonal", "Calibration", Bool, "false"),
    def("DecCompensation", "Declination compensation", "Calibration", Bool, "true"),
    def("DecFlipRequired", "Reverse Dec after meridian flip", "Calibration", Bool, "false")
        .describe("Per-mount setting; corrected automatically by the post-flip Dec self-check."),
    def("VerifyDecAfterFlip", "Post-flip Dec self-check", "Calibration", Bool, "true"),
    def("RotatorTurnsGuideCamera", "Rotator turns the guide camera", "Calibration", Enum, "No").options(&["No", "Yes", "Reversed"])
        .describe("Whether the connected rotator turns the guide camera too: Yes when the rotator sits between the telescope and the off-axis guider, No for a guide scope or a rotator between the off-axis guider and the imaging camera."),
    // Dither
    def("DitherMode", "Dither mode", "Dither", Enum, "Random").options(&["Random", "Spiral"]),
    def("DitherScale", "Dither scale", "Dither", Double, "1").range(0.1, 100.0),
    def("FastRecenter", "Fast recenter after dither", "Dither", Bool, "true"),
    // Safety
    def("ReacquireTimeoutSec", "Lost star timeout", "Safety", Int, "60").unit("s").range(10.0, 600.0),
    def("MaxPulseDutyPercent", "Max correction duty", "Safety", Int, "50").unit("%").range(10.0, 100.0)
        .describe("Guiding stops when an axis is pulsed more than this share of a minute (runaway protection)."),
    def("PauseWhenSlewing", "Pause while mount slews", "Safety", Bool, "true")
        .describe("Pause corrections while the mount reports slewing/parked. Turn off only if the mount driver reports 'slewing' permanently."),
    def("PauseWhenTrackingOff", "Pause when tracking is off", "Safety", Bool, "true")
        .describe("Pause corrections while the mount reports tracking off. Turn off if the mount driver cannot report its tracking state."),
    def("SaveGuideLog", "Write guide log", "Safety", Bool, "true")
        .describe("PHD2-compatible guide log in <data>/guider/logs."),
    // Incidents (flight recorder)
    def("IncidentRecorder", "Record incidents", "Incidents", Bool, "true")
        .describe("Keeps the last minutes of guide frames in memory and saves them around star losses, runaways, mount and camera problems and spikes, for a replay and a download."),
    def("IncidentBudgetMb", "Incident disk budget", "Incidents", Int, "1000").unit("MB").range(100.0, 20000.0)
        .describe("Disk space for recorded incidents; the oldest ones that are not kept are deleted first. Simulator incidents have their own 200 MB."),
    // Simulator
    def("SimulatorScenario", "Simulator scenario", "Simulator", Enum, "GoodMount").options(SIMULATOR_SCENARIOS).reconnect()
        .describe("Mount, sky and camera the built-in simulator simulates (guider source simulator)."),
    def("SimulateFault", "Simulate a fault", "Simulator", Action, "").options(SIMULATOR_FAULTS)
        .describe("Injects a fault into the running simulator: clouds (110 s), a bump of the mount, a mount that stops responding (60 s), 3 failed exposures, or Dec corrections going the wrong way (120 s)."),
];

/// The definition named `name` (case-insensitive; C# `Find`).
#[must_use]
pub fn find(name: &str) -> Option<&'static SettingDef> {
    DEFINITIONS
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(name))
}

fn num(v: f64) -> String {
    // invariant culture, shortest round-trip form
    format!("{v}")
}

fn flag(b: bool) -> String {
    if b { "true" } else { "false" }.to_owned()
}

fn ra_algorithm_name(a: GuideAlgorithmChoice) -> &'static str {
    match a {
        GuideAlgorithmChoice::None => "None",
        GuideAlgorithmChoice::Hysteresis => "Hysteresis",
        GuideAlgorithmChoice::Lowpass => "Lowpass",
        GuideAlgorithmChoice::Lowpass2 => "Lowpass2",
        GuideAlgorithmChoice::ResistSwitch => "ResistSwitch",
        GuideAlgorithmChoice::Predictive => "Predictive",
    }
}

fn algorithm_of(name: &str) -> GuideAlgorithmChoice {
    match name {
        "Predictive" => GuideAlgorithmChoice::Predictive,
        "Hysteresis" => GuideAlgorithmChoice::Hysteresis,
        "Lowpass" => GuideAlgorithmChoice::Lowpass,
        "Lowpass2" => GuideAlgorithmChoice::Lowpass2,
        "ResistSwitch" => GuideAlgorithmChoice::ResistSwitch,
        _ => GuideAlgorithmChoice::None,
    }
}

/// The current value of setting `name` as invariant text (C# `GetString`); `None` for an
/// unknown name.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one arm per setting, as the C# property list"
)]
pub fn get(o: &InternalGuiderOptions, name: &str) -> Option<String> {
    let d = find(name)?;
    Some(match d.name {
        "ExposureSeconds" => num(o.exposure_s),
        "Gain" => o.gain.unwrap_or(-1).to_string(),
        "Offset" => o.offset.unwrap_or(-1).to_string(),
        "Binning" => o.binning.to_string(),
        "FocalLengthMm" => num(o.focal_length_mm),
        "PixelSizeUm" => num(o.pixel_size_um),
        "NoiseReduction" => match o.noise_reduction {
            NoiseReduction::None => "None",
            NoiseReduction::Mean2x2 => "Mean2x2",
            NoiseReduction::Median3x3 => "Median3x3",
        }
        .to_owned(),
        "UseDarkLibrary" => flag(o.use_dark_library),
        "PulseOutput" => match o.pulse_output {
            GuidePulseOutput::Mount => "Mount",
            GuidePulseOutput::CameraSt4 => "CameraST4",
        }
        .to_owned(),
        "MultiStar" => flag(o.multi_star),
        "MaxStars" => o.max_stars.to_string(),
        "MinSnr" => num(o.min_snr),
        "SearchRegion" => o.search_region_px.to_string(),
        "MinHfd" => num(o.min_hfd_px),
        "MaxHfd" => num(o.max_hfd_px),
        "MassChangeEnabled" => flag(o.mass_change_enabled),
        "MassChangeThreshold" => num(o.mass_change_threshold),
        "PrimaryDropoutFallback" => flag(o.primary_dropout_fallback),
        "SaturationAdu" => o.saturation_adu.to_string(),
        "RaAlgorithm" => ra_algorithm_name(o.ra.algorithm).to_owned(),
        "RaAggression" => num(o.ra.aggression),
        "RaHysteresis" => num(o.ra.hysteresis),
        "RaLowpass2Aggressiveness" => num(o.ra.lowpass2_aggressiveness_pct),
        "RaMinMove" => num(o.ra.min_move_px),
        "RaCorrectionPace" => num(o.ra.correction_pace),
        "PeriodicErrorPrediction" => flag(o.periodic_error_prediction),
        "WormPeriodUnit" => match o.worm_period_unit {
            WormPeriodUnit::Teeth => "Teeth",
            WormPeriodUnit::Seconds => "Seconds",
        }
        .to_owned(),
        "WormTeeth" => o.worm_teeth.to_string(),
        "WormPeriodSeconds" => num(o.worm_period_s),
        "ForgetPeriodicError" | "SimulateFault" => String::new(),
        "DecCorrectionPace" => num(o.dec.correction_pace),
        "DecAlgorithm" => ra_algorithm_name(o.dec.algorithm).to_owned(),
        "DecAggression" => num(o.dec.aggression),
        "DecHysteresis" => num(o.dec.hysteresis),
        "DecLowpass2Aggressiveness" => num(o.dec.lowpass2_aggressiveness_pct),
        "DecFastSwitch" => flag(o.dec.fast_switch),
        "DecMinMove" => num(o.dec.min_move_px),
        "DecGuideMode" => match o.dec_guide_mode {
            DecGuideModeChoice::Auto => "Auto",
            DecGuideModeChoice::North => "North",
            DecGuideModeChoice::South => "South",
            DecGuideModeChoice::Off => "Off",
            DecGuideModeChoice::Drift => "Drift",
        }
        .to_owned(),
        "MaxRaDurationMs" => o.max_ra_duration_ms.to_string(),
        "MaxDecDurationMs" => o.max_dec_duration_ms.to_string(),
        "MinPulseMs" => o.min_pulse_ms.to_string(),
        "SimultaneousPulses" => flag(o.simultaneous_pulses),
        "BacklashCompensation" => flag(o.backlash_compensation),
        "BacklashPulseMs" => o.backlash_pulse_ms.to_string(),
        "BacklashModel" => match o.backlash_model {
            BacklashModelChoice::Fixed => "Fixed",
            BacklashModelChoice::PlayModel => "PlayModel",
        }
        .to_owned(),
        "BacklashRemeasureAfterSlewDeg" => num(o.backlash_remeasure_after_slew_deg),
        "PulseModel" => flag(o.pulse_model),
        "LiveHints" => flag(o.live_hints),
        "IncidentRecorder" => flag(o.incident_recorder),
        "IncidentBudgetMb" => o.incident_budget_mb.to_string(),
        "CalibrationStepMs" => o.calibration_step_ms.to_string(),
        "ReuseCalibration" => flag(o.reuse_calibration),
        "AssumeOrthogonal" => flag(o.assume_orthogonal),
        "DecCompensation" => flag(o.dec_compensation),
        "DecFlipRequired" => flag(o.dec_flip_required),
        "VerifyDecAfterFlip" => flag(o.verify_dec_after_flip),
        "RotatorTurnsGuideCamera" => match o.rotator_turns_guide_camera {
            RotatorTurnsGuideCamera::No => "No",
            RotatorTurnsGuideCamera::Yes => "Yes",
            RotatorTurnsGuideCamera::Reversed => "Reversed",
        }
        .to_owned(),
        "DitherMode" => match o.dither_mode {
            DitherMode::Random => "Random",
            DitherMode::Spiral => "Spiral",
        }
        .to_owned(),
        "DitherScale" => num(o.dither_scale),
        "FastRecenter" => flag(o.fast_recenter),
        "ReacquireTimeoutSec" => o.reacquire_timeout_s.to_string(),
        "MaxPulseDutyPercent" => o.max_pulse_duty_percent.to_string(),
        "PauseWhenSlewing" => flag(o.pause_when_slewing),
        "PauseWhenTrackingOff" => flag(o.pause_when_tracking_off),
        "SaveGuideLog" => flag(o.save_guide_log),
        "SimulatorScenario" => o.simulator_scenario.clone(),
        _ => return None,
    })
}

/// The shortest worm period the guider takes, seconds.
const MIN_WORM_PERIOD_S: f64 = 180.0;

/// A validated value (C# `Validate`).
enum Parsed {
    Num(f64),
    Int(i64),
    Bool(bool),
    Enum(&'static str),
}

fn validate(d: &SettingDef, value: &str) -> Result<Parsed, String> {
    let value = value.trim();
    let range_error = || {
        format!(
            "{} must be between {} and {}",
            d.label,
            d.min.map_or_else(String::new, num),
            d.max.map_or_else(String::new, num)
        )
    };
    match d.kind {
        SettingType::Double => {
            let v: f64 = value
                .replace(',', ".")
                .parse()
                .ok()
                .filter(|v: &f64| !v.is_nan())
                .ok_or_else(|| format!("{}: '{value}' is not a number", d.label))?;
            if d.min.is_some_and(|m| v < m) || d.max.is_some_and(|m| v > m) {
                return Err(range_error());
            }
            // 0 = detect; a shorter period than the guider takes would be dropped without a word
            if d.name == "WormPeriodSeconds" && v > 0.0 && v < MIN_WORM_PERIOD_S {
                return Err(format!(
                    "{} must be 0 (detect) or {} to {} s",
                    d.label,
                    num(MIN_WORM_PERIOD_S),
                    d.max.map_or_else(String::new, num)
                ));
            }
            Ok(Parsed::Num(v))
        }
        SettingType::Int => {
            let v: i64 = value
                .parse()
                .map_err(|_| format!("{}: '{value}' is not an integer", d.label))?;
            #[allow(clippy::cast_precision_loss, reason = "setting ranges are small")]
            let f = v as f64;
            if d.min.is_some_and(|m| f < m) || d.max.is_some_and(|m| f > m) {
                return Err(range_error());
            }
            Ok(Parsed::Int(v))
        }
        SettingType::Bool => match value.to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Parsed::Bool(true)),
            "false" | "0" => Ok(Parsed::Bool(false)),
            _ => Err(format!("{}: '{value}' is not true/false", d.label)),
        },
        SettingType::Action if d.options.is_empty() => Ok(Parsed::Enum("")),
        SettingType::Enum | SettingType::Action => d
            .options
            .iter()
            .find(|o| o.eq_ignore_ascii_case(value))
            .map(|o| Parsed::Enum(o))
            .ok_or_else(|| format!("{} must be one of {}", d.label, d.options.join(", "))),
    }
}

/// Sets setting `name` from invariant text (C# `TrySet`), validated against its definition.
/// Returns the definition of the changed setting.
///
/// # Errors
/// Unknown name or invalid value, as the C# error text.
#[allow(
    clippy::too_many_lines,
    reason = "one arm per setting, as the C# property list"
)]
pub fn set(
    opts: &mut InternalGuiderOptions,
    name: &str,
    value: &str,
) -> Result<&'static SettingDef, String> {
    let def = find(name).ok_or_else(|| format!("Unknown setting '{name}'"))?;
    let parsed = validate(def, value)?;
    if def.kind == SettingType::Action {
        // an action stores nothing: the guider runs it (C# `TrySet` validates and returns true)
        return Ok(def);
    }
    let num_v = || match parsed {
        Parsed::Num(x) => x,
        #[allow(clippy::cast_precision_loss, reason = "setting ranges are small")]
        Parsed::Int(n) => n as f64,
        _ => 0.0,
    };
    let uint_v = || match parsed {
        Parsed::Int(n) => u32::try_from(n.max(0)).unwrap_or(u32::MAX),
        _ => 0,
    };
    let int_v = || match parsed {
        Parsed::Int(n) => i32::try_from(n).unwrap_or(i32::MAX),
        _ => 0,
    };
    let bool_v = || matches!(parsed, Parsed::Bool(true));
    let enum_v = || match parsed {
        Parsed::Enum(text) => text,
        _ => "",
    };
    let opt = |n: i32| (n >= 0).then_some(n);
    match def.name {
        "ExposureSeconds" => opts.exposure_s = num_v(),
        "Gain" => opts.gain = opt(int_v()),
        "Offset" => opts.offset = opt(int_v()),
        "Binning" => opts.binning = u8::try_from(uint_v()).unwrap_or(1),
        "FocalLengthMm" => opts.focal_length_mm = num_v(),
        "PixelSizeUm" => opts.pixel_size_um = num_v(),
        "NoiseReduction" => {
            opts.noise_reduction = match enum_v() {
                "Mean2x2" => NoiseReduction::Mean2x2,
                "Median3x3" => NoiseReduction::Median3x3,
                _ => NoiseReduction::None,
            }
        }
        "UseDarkLibrary" => opts.use_dark_library = bool_v(),
        "PulseOutput" => {
            opts.pulse_output = if enum_v() == "CameraST4" {
                GuidePulseOutput::CameraSt4
            } else {
                GuidePulseOutput::Mount
            }
        }
        "MultiStar" => opts.multi_star = bool_v(),
        "MaxStars" => opts.max_stars = uint_v(),
        "MinSnr" => opts.min_snr = num_v(),
        "SearchRegion" => opts.search_region_px = uint_v(),
        "MinHfd" => opts.min_hfd_px = num_v(),
        "MaxHfd" => opts.max_hfd_px = num_v(),
        "MassChangeEnabled" => opts.mass_change_enabled = bool_v(),
        "MassChangeThreshold" => opts.mass_change_threshold = num_v(),
        "PrimaryDropoutFallback" => opts.primary_dropout_fallback = bool_v(),
        "SaturationAdu" => opts.saturation_adu = uint_v(),
        "RaAlgorithm" => opts.ra.algorithm = algorithm_of(enum_v()),
        "RaAggression" => opts.ra.aggression = num_v(),
        "RaHysteresis" => opts.ra.hysteresis = num_v(),
        "RaLowpass2Aggressiveness" => opts.ra.lowpass2_aggressiveness_pct = num_v(),
        "RaMinMove" => opts.ra.min_move_px = num_v(),
        "RaCorrectionPace" => opts.ra.correction_pace = num_v(),
        "PeriodicErrorPrediction" => opts.periodic_error_prediction = bool_v(),
        "WormPeriodUnit" => {
            opts.worm_period_unit = if enum_v() == "Seconds" {
                WormPeriodUnit::Seconds
            } else {
                WormPeriodUnit::Teeth
            }
        }
        "WormTeeth" => opts.worm_teeth = uint_v(),
        "WormPeriodSeconds" => opts.worm_period_s = num_v(),
        "DecCorrectionPace" => opts.dec.correction_pace = num_v(),
        "DecAlgorithm" => opts.dec.algorithm = algorithm_of(enum_v()),
        "DecAggression" => opts.dec.aggression = num_v(),
        "DecHysteresis" => opts.dec.hysteresis = num_v(),
        "DecLowpass2Aggressiveness" => opts.dec.lowpass2_aggressiveness_pct = num_v(),
        "DecFastSwitch" => opts.dec.fast_switch = bool_v(),
        "DecMinMove" => opts.dec.min_move_px = num_v(),
        "DecGuideMode" => {
            opts.dec_guide_mode = match enum_v() {
                "North" => DecGuideModeChoice::North,
                "South" => DecGuideModeChoice::South,
                "Off" => DecGuideModeChoice::Off,
                "Drift" => DecGuideModeChoice::Drift,
                _ => DecGuideModeChoice::Auto,
            }
        }
        "MaxRaDurationMs" => opts.max_ra_duration_ms = uint_v(),
        "MaxDecDurationMs" => opts.max_dec_duration_ms = uint_v(),
        "MinPulseMs" => opts.min_pulse_ms = uint_v(),
        "SimultaneousPulses" => opts.simultaneous_pulses = bool_v(),
        "BacklashCompensation" => opts.backlash_compensation = bool_v(),
        "BacklashPulseMs" => opts.backlash_pulse_ms = uint_v(),
        "BacklashModel" => {
            opts.backlash_model = if enum_v() == "PlayModel" {
                BacklashModelChoice::PlayModel
            } else {
                BacklashModelChoice::Fixed
            }
        }
        "BacklashRemeasureAfterSlewDeg" => opts.backlash_remeasure_after_slew_deg = num_v(),
        "PulseModel" => opts.pulse_model = bool_v(),
        "LiveHints" => opts.live_hints = bool_v(),
        "IncidentRecorder" => opts.incident_recorder = bool_v(),
        "IncidentBudgetMb" => opts.incident_budget_mb = uint_v(),
        "CalibrationStepMs" => opts.calibration_step_ms = uint_v(),
        "ReuseCalibration" => opts.reuse_calibration = bool_v(),
        "AssumeOrthogonal" => opts.assume_orthogonal = bool_v(),
        "DecCompensation" => opts.dec_compensation = bool_v(),
        "DecFlipRequired" => opts.dec_flip_required = bool_v(),
        "VerifyDecAfterFlip" => opts.verify_dec_after_flip = bool_v(),
        "RotatorTurnsGuideCamera" => {
            opts.rotator_turns_guide_camera = match enum_v() {
                "Yes" => RotatorTurnsGuideCamera::Yes,
                "Reversed" => RotatorTurnsGuideCamera::Reversed,
                _ => RotatorTurnsGuideCamera::No,
            }
        }
        "DitherMode" => {
            opts.dither_mode = if enum_v() == "Spiral" {
                DitherMode::Spiral
            } else {
                DitherMode::Random
            }
        }
        "DitherScale" => opts.dither_scale = num_v(),
        "FastRecenter" => opts.fast_recenter = bool_v(),
        "ReacquireTimeoutSec" => opts.reacquire_timeout_s = uint_v(),
        "MaxPulseDutyPercent" => opts.max_pulse_duty_percent = uint_v(),
        "PauseWhenSlewing" => opts.pause_when_slewing = bool_v(),
        "PauseWhenTrackingOff" => opts.pause_when_tracking_off = bool_v(),
        "SaveGuideLog" => opts.save_guide_log = bool_v(),
        "SimulatorScenario" => enum_v().clone_into(&mut opts.simulator_scenario),
        _ => return Err(format!("Unknown setting '{name}'")),
    }
    Ok(def)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_map_to_the_engine_defaults() {
        let o = InternalGuiderOptions::default();
        let s = engine_settings(&o, 0.0).unwrap();
        let e = GuiderSettings::default();
        assert!((s.exposure_ms - 1000.0).abs() < 1e-9);
        assert_eq!(s.binning, 1);
        assert_eq!(s.gain, None);
        assert_eq!(s.ra_algorithm.kind, GuideAlgorithmKind::Predictive);
        assert_eq!(s.dec_algorithm.kind, GuideAlgorithmKind::Predictive);
        let ra = s.ra_algorithm.parameters.as_ref().unwrap();
        assert!((ra["pace"] - 0.5).abs() < 1e-12);
        assert!((ra["periodicError"] - 1.0).abs() < 1e-12);
        assert!(ra["wormTeeth"].abs() < 1e-12 && ra["wormPeriod"].abs() < 1e-12);
        assert!(!ra.contains_key("minMove"));
        let dec = s.dec_algorithm.parameters.as_ref().unwrap();
        assert!((dec["pace"] - 0.5).abs() < 1e-12);
        assert_eq!(dec.len(), 1);
        assert!(s.auto_calibration_step);
        assert_eq!(s.calibration.step_ms, DEFAULT_CALIBRATION_DURATION_MS);
        assert_eq!(s.dec_guide_mode, DecGuideMode::Auto);
        assert_eq!(s.star_finder, e.star_finder);
        assert_eq!(s.max_ra_duration_ms, e.max_ra_duration_ms);
        assert_eq!(s.min_pulse_ms, e.min_pulse_ms);
        assert!((s.safety.max_pulse_duty - 0.5).abs() < 1e-12);
        assert!((s.safety.reacquire_timeout_sec - 60.0).abs() < 1e-12);
        assert!(s.pulse_model && s.live_hints);
        assert!(s.incidents.enabled);
        assert_eq!(s.backlash.model, BacklashModel::Fixed);
    }

    #[test]
    fn classic_algorithms_still_map() {
        let mut o = InternalGuiderOptions::default();
        o.ra.algorithm = GuideAlgorithmChoice::Hysteresis;
        o.dec.algorithm = GuideAlgorithmChoice::ResistSwitch;
        let s = engine_settings(&o, 0.0).unwrap();
        assert_eq!(s.ra_algorithm.kind, GuideAlgorithmKind::Hysteresis);
        let ra = s.ra_algorithm.parameters.unwrap();
        assert!((ra["aggression"] - 0.7).abs() < 1e-12);
        assert!((ra["hysteresis"] - 0.1).abs() < 1e-12);
        let dec = s.dec_algorithm.parameters.unwrap();
        assert!((dec["fastSwitch"] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn predictive_options_map() {
        let mut o = InternalGuiderOptions {
            worm_period_unit: WormPeriodUnit::Seconds,
            worm_teeth: 180,
            worm_period_s: 478.7,
            periodic_error_prediction: false,
            backlash_compensation: true,
            backlash_model: BacklashModelChoice::PlayModel,
            backlash_remeasure_after_slew_deg: 12.0,
            pulse_model: false,
            live_hints: false,
            incident_recorder: false,
            dec_guide_mode: DecGuideModeChoice::Drift,
            ..InternalGuiderOptions::default()
        };
        o.ra.correction_pace = 0.8;
        o.dec.correction_pace = 0.3;
        let s = engine_settings(&o, 0.0).unwrap();
        let ra = s.ra_algorithm.parameters.unwrap();
        assert!((ra["pace"] - 0.8).abs() < 1e-12);
        assert!(ra["periodicError"].abs() < 1e-12);
        assert!(ra["wormTeeth"].abs() < 1e-12);
        assert!((ra["wormPeriod"] - 478.7).abs() < 1e-12);
        assert!((s.dec_algorithm.parameters.unwrap()["pace"] - 0.3).abs() < 1e-12);
        assert_eq!(s.backlash.model, BacklashModel::PlayModel);
        assert!((s.backlash.remeasure_after_slew_deg - 12.0).abs() < 1e-12);
        assert!(!s.pulse_model && !s.live_hints && !s.incidents.enabled);
        assert_eq!(s.dec_guide_mode, DecGuideMode::Drift);
        o.worm_period_unit = WormPeriodUnit::Teeth;
        let ra = engine_settings(&o, 0.0)
            .unwrap()
            .ra_algorithm
            .parameters
            .unwrap();
        assert!((ra["wormTeeth"] - 180.0).abs() < 1e-12);
        assert!(ra["wormPeriod"].abs() < 1e-12);
    }

    #[test]
    fn options_map_faithfully() {
        let mut o = InternalGuiderOptions {
            exposure_s: 2.5,
            gain: Some(120),
            offset: Some(-1),
            binning: 2,
            multi_star: false,
            calibration_step_ms: 900,
            ..InternalGuiderOptions::default()
        };
        o.ra.algorithm = GuideAlgorithmChoice::Lowpass2;
        o.ra.min_move_px = 0.3;
        o.dec.algorithm = GuideAlgorithmChoice::None;
        let s = engine_settings(&o, 400.0).unwrap();
        assert!((s.exposure_ms - 2500.0).abs() < 1e-9);
        assert_eq!((s.gain, s.offset, s.binning), (Some(120), None, 2));
        assert!((s.focal_length_mm - 400.0).abs() < 1e-12);
        assert_eq!(s.star_finder.max_stars, 1);
        assert!(!s.multi_star.multi_star_enabled);
        assert_eq!(s.calibration.step_ms, 900);
        assert!(!s.auto_calibration_step);
        assert_eq!(s.ra_algorithm.kind, GuideAlgorithmKind::Lowpass2);
        let ra = s.ra_algorithm.parameters.unwrap();
        assert!((ra["aggressiveness"] - 80.0).abs() < 1e-12);
        assert!((ra["minMove"] - 0.3).abs() < 1e-12);
        assert_eq!(
            s.dec_algorithm,
            AlgorithmSettings::new(GuideAlgorithmKind::Identity)
        );
        o.focal_length_mm = 240.0;
        assert!((engine_settings(&o, 400.0).unwrap().focal_length_mm - 240.0).abs() < 1e-12);
    }

    #[test]
    fn only_resist_switch_on_ra_is_rejected() {
        let mut o = InternalGuiderOptions::default();
        o.ra.algorithm = GuideAlgorithmChoice::Predictive;
        assert!(engine_settings(&o, 0.0).is_ok());
        let o = InternalGuiderOptions {
            dec_guide_mode: DecGuideModeChoice::Drift,
            ..InternalGuiderOptions::default()
        };
        assert!(check_supported(&o).is_ok());
        let mut o = InternalGuiderOptions::default();
        o.ra.algorithm = GuideAlgorithmChoice::ResistSwitch;
        assert!(check_supported(&o).is_err());
    }

    #[test]
    fn every_definition_round_trips_its_default() {
        let defaults = InternalGuiderOptions::default();
        for d in DEFINITIONS.iter().filter(|d| d.kind != SettingType::Action) {
            let v = get(&defaults, d.name).unwrap_or_else(|| panic!("{} has no getter", d.name));
            let mut o = defaults.clone();
            set(&mut o, d.name, &v).unwrap_or_else(|e| panic!("{}: {e}", d.name));
            assert_eq!(o, defaults, "{}", d.name);
            let mut o = defaults.clone();
            set(&mut o, d.name, d.default).unwrap_or_else(|e| panic!("{} default: {e}", d.name));
            assert_eq!(
                get(&o, d.name),
                get(&defaults, d.name),
                "{} default",
                d.name
            );
        }
    }

    #[test]
    fn set_validates_like_pins() {
        let mut o = InternalGuiderOptions::default();
        assert!(
            set(&mut o, "nope", "1")
                .unwrap_err()
                .contains("Unknown setting")
        );
        assert!(set(&mut o, "ExposureSeconds", "abc").is_err());
        assert!(
            set(&mut o, "ExposureSeconds", "31")
                .unwrap_err()
                .contains("between")
        );
        set(&mut o, "exposureseconds", "2,5").unwrap();
        assert!((o.exposure_s - 2.5).abs() < 1e-12);
        set(&mut o, "Gain", "-1").unwrap();
        assert_eq!(o.gain, None);
        set(&mut o, "Gain", "100").unwrap();
        assert_eq!(o.gain, Some(100));
        set(&mut o, "MultiStar", "0").unwrap();
        assert!(!o.multi_star);
        set(&mut o, "pulseoutput", "camerast4").unwrap();
        assert_eq!(o.pulse_output, GuidePulseOutput::CameraSt4);
        set(&mut o, "RaAlgorithm", "predictive").unwrap();
        assert_eq!(o.ra.algorithm, GuideAlgorithmChoice::Predictive);
        set(&mut o, "DecGuideMode", "Drift").unwrap();
        assert_eq!(o.dec_guide_mode, DecGuideModeChoice::Drift);
        set(&mut o, "WormPeriodSeconds", "0").unwrap();
        set(&mut o, "WormPeriodSeconds", "478.7").unwrap();
        assert!(
            set(&mut o, "WormPeriodSeconds", "100")
                .unwrap_err()
                .contains("0 (detect)")
        );
        assert!(set(&mut o, "WormPeriodSeconds", "1201").is_err());
        assert!(set(&mut o, "RaCorrectionPace", "0.1").is_err());
        assert!(set(&mut o, "IncidentBudgetMb", "99").is_err());
        set(&mut o, "BacklashModel", "playmodel").unwrap();
        assert_eq!(o.backlash_model, BacklashModelChoice::PlayModel);
        assert!(set(&mut o, "Binning", "1.5").is_err());
    }

    #[test]
    fn actions_have_descriptors_and_store_nothing() {
        for name in ["ForgetPeriodicError", "SimulateFault"] {
            let d = find(name).unwrap();
            assert_eq!(d.kind, SettingType::Action);
            assert_eq!(
                get(&InternalGuiderOptions::default(), name).as_deref(),
                Some("")
            );
        }
        let mut o = InternalGuiderOptions::default();
        assert_eq!(
            set(&mut o, "ForgetPeriodicError", "true").unwrap().name,
            "ForgetPeriodicError"
        );
        assert_eq!(
            set(&mut o, "SimulateFault", "bump").unwrap().name,
            "SimulateFault"
        );
        assert!(
            set(&mut o, "SimulateFault", "Earthquake")
                .unwrap_err()
                .contains("Clouds")
        );
        assert_eq!(o, InternalGuiderOptions::default());
    }

    #[test]
    fn scenario_lookup_and_settle_defaults() {
        assert_eq!(
            simulator_scenario("poorperiodicerror").name,
            "PoorPeriodicError"
        );
        assert_eq!(simulator_scenario("unknown").name, "GoodMount");
        for name in SIMULATOR_SCENARIOS {
            assert_eq!(simulator_scenario(name).name, *name);
        }
        let p = settle_params(&SettleSpec {
            pixels: 0.0,
            time_s: 5.0,
            timeout_s: -1.0,
        });
        assert!((p.tolerance_px - 1.5).abs() < 1e-12);
        assert!((p.settle_time_sec - 5.0).abs() < 1e-12);
        assert!((p.timeout_sec - 40.0).abs() < 1e-12);
    }
}
