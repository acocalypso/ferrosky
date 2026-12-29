// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guiding section (`guiding`): guider source, internal guider options, PHD2 connection and
//! dithering.
//!
//! [`InternalGuiderOptions`] mirrors the entries of PINS
//! `NINA.Equipment/Equipment/MyGuider/Internal/InternalGuiderOptions.cs` with their PINS
//! defaults (Predictive on both axes since schema version 3). PHD2 and dither defaults follow
//! NINA's `GuiderSettings`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{MAX_HOST, MAX_NAME, MAX_PATH, Violation, check_length, check_range, push};

/// Which guider drives the guider slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GuidingSource {
    /// Built-in guide engine on the guide camera.
    #[default]
    Internal,
    /// External PHD2.
    Phd2,
    /// Direct guiding: dithers as mount pulses, no guide camera.
    Direct,
    /// Built-in guide engine on simulated frames.
    Simulator,
    /// Read-only mirror of the group leader's guider (M11 followers).
    Peer,
    /// Lacerta MGEN-2 standalone autoguider on a serial port.
    Mgen2,
    /// Lacerta MGEN-3 standalone autoguider through the vendor's library.
    Mgen3,
}

/// Guide algorithm (PHD2 algorithm ids).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GuideAlgorithmChoice {
    /// No corrections on this axis.
    None,
    /// Hysteresis.
    Hysteresis,
    /// Lowpass.
    Lowpass,
    /// Lowpass2.
    Lowpass2,
    /// Resist switch (Dec only).
    ResistSwitch,
    /// Predictive (model-based; the PINS default).
    Predictive,
}

/// Frame noise reduction before star detection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum NoiseReduction {
    /// None.
    #[default]
    None,
    /// 2×2 mean.
    Mean2x2,
    /// 3×3 median.
    Median3x3,
}

/// Where guide pulses go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GuidePulseOutput {
    /// Mount pulse guiding.
    #[default]
    Mount,
    /// ST-4 port of the guide camera.
    CameraSt4,
}

/// Dec guide mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum DecGuideModeChoice {
    /// Both directions.
    #[default]
    Auto,
    /// North only.
    North,
    /// South only.
    South,
    /// No Dec guiding.
    Off,
    /// Follow the Dec drift: guide only against the measured drift.
    Drift,
}

/// Whether a rotator turns the guide camera.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RotatorTurnsGuideCamera {
    /// The guide camera does not rotate (separate guide scope).
    #[default]
    No,
    /// The rotator turns the guide camera (OAG behind the rotator).
    Yes,
    /// It turns it in the opposite sense.
    Reversed,
}

/// How the RA worm is given to the Predictive algorithm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum WormPeriodUnit {
    /// By the teeth of the worm wheel.
    #[default]
    Teeth,
    /// By the period in seconds.
    Seconds,
}

/// Dec backlash compensation model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum BacklashModelChoice {
    /// PHD2's fixed pulse at every Dec reversal.
    #[default]
    Fixed,
    /// Track the play of the Dec gear (needs the Predictive Dec algorithm).
    PlayModel,
}

/// Dither offset pattern.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum DitherMode {
    /// Random offsets.
    #[default]
    Random,
    /// Spiral.
    Spiral,
}

/// RA algorithm and its parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RaAlgorithmSettings {
    /// Algorithm (`none`, `hysteresis`, `lowpass`, `lowpass2`).
    pub algorithm: GuideAlgorithmChoice,
    /// Share of the error corrected per frame, 0 to 1.
    #[schema(minimum = 0.0, maximum = 1.0)]
    pub aggression: f64,
    /// Hysteresis, 0 to 0.5.
    #[schema(minimum = 0.0, maximum = 0.5)]
    pub hysteresis: f64,
    /// Lowpass2 aggressiveness, percent (0 to 120).
    #[schema(minimum = 0.0, maximum = 120.0)]
    pub lowpass2_aggressiveness_pct: f64,
    /// Minimum move, pixels (0 = automatic from the image scale).
    #[schema(minimum = 0.0, maximum = 5.0)]
    pub min_move_px: f64,
    /// Predictive: share of the remaining error corrected per frame, 0.2 to 1.
    #[schema(minimum = 0.2, maximum = 1.0)]
    pub correction_pace: f64,
}

impl Default for RaAlgorithmSettings {
    fn default() -> Self {
        Self {
            algorithm: GuideAlgorithmChoice::Predictive,
            aggression: 0.7,
            hysteresis: 0.1,
            lowpass2_aggressiveness_pct: 80.0,
            min_move_px: 0.0,
            correction_pace: 0.5,
        }
    }
}

/// Dec algorithm and its parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DecAlgorithmSettings {
    /// Algorithm (`resistSwitch`, `hysteresis`, `lowpass`, `lowpass2`, `none`).
    pub algorithm: GuideAlgorithmChoice,
    /// Share of the error corrected per frame, 0 to 1.
    #[schema(minimum = 0.0, maximum = 1.0)]
    pub aggression: f64,
    /// Hysteresis, 0 to 0.5.
    #[schema(minimum = 0.0, maximum = 0.5)]
    pub hysteresis: f64,
    /// Lowpass2 aggressiveness, percent (0 to 120).
    #[schema(minimum = 0.0, maximum = 120.0)]
    pub lowpass2_aggressiveness_pct: f64,
    /// Resist switch: switch direction quickly on large errors.
    pub fast_switch: bool,
    /// Minimum move, pixels (0 = automatic from the image scale).
    #[schema(minimum = 0.0, maximum = 5.0)]
    pub min_move_px: f64,
    /// Predictive: share of the remaining error corrected per frame, 0.2 to 1.
    #[schema(minimum = 0.2, maximum = 1.0)]
    pub correction_pace: f64,
}

impl Default for DecAlgorithmSettings {
    fn default() -> Self {
        Self {
            algorithm: GuideAlgorithmChoice::Predictive,
            aggression: 1.0,
            hysteresis: 0.1,
            lowpass2_aggressiveness_pct: 80.0,
            fast_switch: true,
            min_move_px: 0.0,
            correction_pace: 0.5,
        }
    }
}

/// Options of the internal guider (PINS `InternalGuiderOptions`).
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the independent PINS option switches"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct InternalGuiderOptions {
    /// Guide exposure, seconds (0.01 to 30).
    #[schema(minimum = 0.01, maximum = 30.0)]
    pub exposure_s: f64,
    /// Gain; `null` = the guide camera defaults (`guideCamera.gain`).
    #[schema(minimum = 0)]
    pub gain: Option<i32>,
    /// Offset; `null` = the guide camera defaults.
    #[schema(minimum = 0)]
    pub offset: Option<i32>,
    /// Binning (1 to 4).
    #[schema(minimum = 1, maximum = 4)]
    pub binning: u8,
    /// Guide focal length, mm (0 = from the profile's guide telescope).
    #[schema(minimum = 0.0, maximum = 10000.0)]
    pub focal_length_mm: f64,
    /// Pixel size override, µm (0 = camera driver value).
    #[schema(minimum = 0.0, maximum = 50.0)]
    pub pixel_size_um: f64,
    /// Noise reduction.
    pub noise_reduction: NoiseReduction,
    /// Subtract a dark (and defect map) from the library when one matches.
    pub use_dark_library: bool,
    /// Guide output.
    pub pulse_output: GuidePulseOutput,

    /// Guide on several stars.
    pub multi_star: bool,
    /// Maximum guide stars (1 to 12).
    #[schema(minimum = 1, maximum = 12)]
    pub max_stars: u32,
    /// Minimum star SNR (3 to 100).
    #[schema(minimum = 3.0, maximum = 100.0)]
    pub min_snr: f64,
    /// Search region, pixels (7 to 50).
    #[schema(minimum = 7, maximum = 50)]
    pub search_region_px: u32,
    /// Minimum star HFD, pixels.
    #[schema(minimum = 0.1, maximum = 10.0)]
    pub min_hfd_px: f64,
    /// Maximum star HFD, pixels.
    #[schema(minimum = 1.0, maximum = 50.0)]
    pub max_hfd_px: f64,
    /// Reject frames whose star mass changes abruptly.
    pub mass_change_enabled: bool,
    /// Star mass change threshold, 0.1 to 1.
    #[schema(minimum = 0.1, maximum = 1.0)]
    pub mass_change_threshold: f64,
    /// Keep guiding on the secondary stars when the primary drops out.
    pub primary_dropout_fallback: bool,
    /// Saturation level, ADU (0 = detect from the star profile).
    #[schema(minimum = 0, maximum = 65535)]
    pub saturation_adu: u32,

    /// RA algorithm.
    pub ra: RaAlgorithmSettings,
    /// Dec algorithm.
    pub dec: DecAlgorithmSettings,
    /// Dec guide mode.
    pub dec_guide_mode: DecGuideModeChoice,
    /// Maximum RA pulse, ms (50 to 8000).
    #[schema(minimum = 50, maximum = 8000)]
    pub max_ra_duration_ms: u32,
    /// Maximum Dec pulse, ms (50 to 8000).
    #[schema(minimum = 50, maximum = 8000)]
    pub max_dec_duration_ms: u32,
    /// Minimum pulse, ms (0 to 50).
    #[schema(minimum = 0, maximum = 50)]
    pub min_pulse_ms: u32,
    /// Issue RA and Dec pulses at the same time when the output allows it.
    pub simultaneous_pulses: bool,
    /// Dec backlash compensation.
    pub backlash_compensation: bool,
    /// Dec backlash pulse, ms (20 to 8000).
    #[schema(minimum = 20, maximum = 8000)]
    pub backlash_pulse_ms: u32,
    /// Dec backlash model (the play model needs the Predictive Dec algorithm).
    pub backlash_model: BacklashModelChoice,
    /// Play model: measure the Dec play again after a slew of more than this, degrees (0 to 180;
    /// 0 = never).
    #[schema(minimum = 0.0, maximum = 180.0)]
    pub backlash_remeasure_after_slew_deg: f64,
    /// Learn the pulse size per axis from the dithers.
    pub pulse_model: bool,
    /// Predictive RA: learn and correct the periodic error of the worm.
    pub periodic_error_prediction: bool,
    /// Whether the worm is given as teeth or as seconds.
    pub worm_period_unit: WormPeriodUnit,
    /// Teeth of the RA worm wheel (0 to 2000; 0 = detect).
    #[schema(minimum = 0, maximum = 2000)]
    pub worm_teeth: u32,
    /// RA worm period, seconds (0 = detect, otherwise 180 to 1200).
    #[schema(minimum = 0.0, maximum = 1200.0)]
    pub worm_period_s: f64,
    /// Analyse the guiding while it runs and raise live coaching hints.
    pub live_hints: bool,
    /// Record incidents (flight recorder).
    pub incident_recorder: bool,
    /// Disk budget of the recorded incidents, MB (100 to 20000).
    #[schema(minimum = 100, maximum = 20000)]
    pub incident_budget_mb: u32,

    /// Calibration step, ms (0 = automatic from optics, guide rate and declination).
    #[schema(minimum = 0, maximum = 10000)]
    pub calibration_step_ms: u32,
    /// Keep the calibration across sessions, adjusted for declination and pier side.
    pub reuse_calibration: bool,
    /// Assume the Dec axis is orthogonal to RA.
    pub assume_orthogonal: bool,
    /// Scale RA corrections with declination.
    pub dec_compensation: bool,
    /// Reverse Dec output after a meridian flip.
    pub dec_flip_required: bool,
    /// Verify the Dec direction after a meridian flip.
    pub verify_dec_after_flip: bool,
    /// Whether a rotator turns the guide camera.
    pub rotator_turns_guide_camera: RotatorTurnsGuideCamera,

    /// Dither pattern.
    pub dither_mode: DitherMode,
    /// Dither scale factor (0.1 to 100).
    #[schema(minimum = 0.1, maximum = 100.0)]
    pub dither_scale: f64,
    /// Recentre quickly after a dither.
    pub fast_recenter: bool,

    /// Lost-star timeout, seconds (10 to 600).
    #[schema(minimum = 10, maximum = 600)]
    pub reacquire_timeout_s: u32,
    /// Maximum correction duty, percent (10 to 100).
    #[schema(minimum = 10, maximum = 100)]
    pub max_pulse_duty_percent: u32,
    /// Pause guiding while the mount slews.
    pub pause_when_slewing: bool,
    /// Pause guiding while tracking is off.
    pub pause_when_tracking_off: bool,
    /// Write a PHD2-compatible guide log under `<data>/guider/logs`.
    pub save_guide_log: bool,

    /// Scenario of the simulator source (`GoodMount`, `PoorPeriodicError`, ...).
    pub simulator_scenario: String,
}

impl Default for InternalGuiderOptions {
    fn default() -> Self {
        Self {
            exposure_s: 1.0,
            gain: None,
            offset: None,
            binning: 1,
            focal_length_mm: 0.0,
            pixel_size_um: 0.0,
            noise_reduction: NoiseReduction::None,
            use_dark_library: true,
            pulse_output: GuidePulseOutput::Mount,
            multi_star: true,
            max_stars: 9,
            min_snr: 6.0,
            search_region_px: 15,
            min_hfd_px: 1.5,
            max_hfd_px: 20.0,
            mass_change_enabled: true,
            mass_change_threshold: 0.5,
            primary_dropout_fallback: true,
            saturation_adu: 0,
            ra: RaAlgorithmSettings::default(),
            dec: DecAlgorithmSettings::default(),
            dec_guide_mode: DecGuideModeChoice::Auto,
            max_ra_duration_ms: 2500,
            max_dec_duration_ms: 2500,
            min_pulse_ms: 20,
            simultaneous_pulses: false,
            backlash_compensation: false,
            backlash_pulse_ms: 20,
            backlash_model: BacklashModelChoice::Fixed,
            backlash_remeasure_after_slew_deg: 5.0,
            pulse_model: true,
            periodic_error_prediction: true,
            worm_period_unit: WormPeriodUnit::Teeth,
            worm_teeth: 0,
            worm_period_s: 0.0,
            live_hints: true,
            incident_recorder: true,
            incident_budget_mb: 1000,
            calibration_step_ms: 0,
            reuse_calibration: true,
            assume_orthogonal: false,
            dec_compensation: true,
            dec_flip_required: false,
            verify_dec_after_flip: true,
            rotator_turns_guide_camera: RotatorTurnsGuideCamera::No,
            dither_mode: DitherMode::Random,
            dither_scale: 1.0,
            fast_recenter: true,
            reacquire_timeout_s: 60,
            max_pulse_duty_percent: 50,
            pause_when_slewing: true,
            pause_when_tracking_off: true,
            save_guide_log: true,
            simulator_scenario: "GoodMount".into(),
        }
    }
}

impl InternalGuiderOptions {
    fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(out, p, "exposureS", self.exposure_s, 0.01, 30.0);
        if self.gain.is_some_and(|g| g < 0) {
            push(out, &format!("{p}/gain"), "must be >= 0".into());
        }
        if self.offset.is_some_and(|g| g < 0) {
            push(out, &format!("{p}/offset"), "must be >= 0".into());
        }
        check_range(out, p, "binning", f64::from(self.binning), 1.0, 4.0);
        check_range(out, p, "focalLengthMm", self.focal_length_mm, 0.0, 10000.0);
        check_range(out, p, "pixelSizeUm", self.pixel_size_um, 0.0, 50.0);
        check_range(out, p, "maxStars", f64::from(self.max_stars), 1.0, 12.0);
        check_range(out, p, "minSnr", self.min_snr, 3.0, 100.0);
        check_range(
            out,
            p,
            "searchRegionPx",
            f64::from(self.search_region_px),
            7.0,
            50.0,
        );
        check_range(out, p, "minHfdPx", self.min_hfd_px, 0.1, 10.0);
        check_range(out, p, "maxHfdPx", self.max_hfd_px, 1.0, 50.0);
        if self.min_hfd_px.is_finite()
            && self.max_hfd_px.is_finite()
            && self.min_hfd_px >= self.max_hfd_px
        {
            push(
                out,
                &format!("{p}/maxHfdPx"),
                "must be greater than minHfdPx".into(),
            );
        }
        check_range(
            out,
            p,
            "massChangeThreshold",
            self.mass_change_threshold,
            0.1,
            1.0,
        );
        check_range(
            out,
            p,
            "saturationAdu",
            f64::from(self.saturation_adu),
            0.0,
            65535.0,
        );
        self.validate_algorithms(p, out);
        check_range(
            out,
            p,
            "calibrationStepMs",
            f64::from(self.calibration_step_ms),
            0.0,
            10000.0,
        );
        check_range(out, p, "ditherScale", self.dither_scale, 0.1, 100.0);
        check_range(
            out,
            p,
            "reacquireTimeoutS",
            f64::from(self.reacquire_timeout_s),
            10.0,
            600.0,
        );
        check_range(
            out,
            p,
            "maxPulseDutyPercent",
            f64::from(self.max_pulse_duty_percent),
            10.0,
            100.0,
        );
        if self.simulator_scenario.trim().is_empty() {
            push(
                out,
                &format!("{p}/simulatorScenario"),
                "must not be empty".into(),
            );
        }
    }

    fn validate_algorithms(&self, p: &str, out: &mut Vec<Violation>) {
        let ra = format!("{p}/ra");
        if self.ra.algorithm == GuideAlgorithmChoice::ResistSwitch {
            push(
                out,
                &format!("{ra}/algorithm"),
                "resistSwitch is a Dec algorithm".into(),
            );
        }
        check_range(
            out,
            &ra,
            "correctionPace",
            self.ra.correction_pace,
            0.2,
            1.0,
        );
        check_range(out, &ra, "aggression", self.ra.aggression, 0.0, 1.0);
        check_range(out, &ra, "hysteresis", self.ra.hysteresis, 0.0, 0.5);
        check_range(
            out,
            &ra,
            "lowpass2AggressivenessPct",
            self.ra.lowpass2_aggressiveness_pct,
            0.0,
            120.0,
        );
        check_range(out, &ra, "minMovePx", self.ra.min_move_px, 0.0, 5.0);

        let dec = format!("{p}/dec");
        check_range(
            out,
            &dec,
            "correctionPace",
            self.dec.correction_pace,
            0.2,
            1.0,
        );
        check_range(out, &dec, "aggression", self.dec.aggression, 0.0, 1.0);
        check_range(out, &dec, "hysteresis", self.dec.hysteresis, 0.0, 0.5);
        check_range(
            out,
            &dec,
            "lowpass2AggressivenessPct",
            self.dec.lowpass2_aggressiveness_pct,
            0.0,
            120.0,
        );
        check_range(out, &dec, "minMovePx", self.dec.min_move_px, 0.0, 5.0);
        self.validate_pulses_and_models(p, out);
    }

    fn validate_pulses_and_models(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(
            out,
            p,
            "maxRaDurationMs",
            f64::from(self.max_ra_duration_ms),
            50.0,
            8000.0,
        );
        check_range(
            out,
            p,
            "maxDecDurationMs",
            f64::from(self.max_dec_duration_ms),
            50.0,
            8000.0,
        );
        check_range(
            out,
            p,
            "minPulseMs",
            f64::from(self.min_pulse_ms),
            0.0,
            50.0,
        );
        check_range(
            out,
            p,
            "backlashPulseMs",
            f64::from(self.backlash_pulse_ms),
            20.0,
            8000.0,
        );
        check_range(
            out,
            p,
            "backlashRemeasureAfterSlewDeg",
            self.backlash_remeasure_after_slew_deg,
            0.0,
            180.0,
        );
        check_range(out, p, "wormTeeth", f64::from(self.worm_teeth), 0.0, 2000.0);
        check_range(out, p, "wormPeriodS", self.worm_period_s, 0.0, 1200.0);
        if self.worm_period_s.is_finite() && self.worm_period_s > 0.0 && self.worm_period_s < 180.0
        {
            push(
                out,
                &format!("{p}/wormPeriodS"),
                "must be 0 (detect) or 180 to 1200 s".into(),
            );
        }
        check_range(
            out,
            p,
            "incidentBudgetMb",
            f64::from(self.incident_budget_mb),
            100.0,
            20000.0,
        );
    }
}

/// PHD2 connection (NINA `GuiderSettings` PHD2 fields).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Phd2Settings {
    /// Host of the PHD2 event server.
    #[schema(max_length = 253)]
    pub host: String,
    /// Base port; the instance's port is `port + instance - 1`.
    #[schema(minimum = 1, maximum = 65535)]
    pub port: u16,
    /// PHD2 instance number (1 to 32).
    #[schema(minimum = 1, maximum = 32)]
    pub instance: u32,
    /// PHD2 executable; `null` = the platform default.
    #[schema(max_length = 1024)]
    pub exe_path: Option<String>,
    /// PHD2 equipment profile selected on connect; `null` = keep PHD2's current one.
    #[schema(max_length = 200)]
    pub profile: Option<String>,
    /// Start PHD2 when it is not running (local host only).
    pub auto_launch: bool,
}

impl Default for Phd2Settings {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 4400,
            instance: 1,
            exe_path: None,
            profile: None,
            auto_launch: true,
        }
    }
}

impl Phd2Settings {
    /// TCP port of the configured instance (`port + instance - 1`, saturating).
    #[must_use]
    pub fn instance_port(&self) -> u16 {
        let offset = u16::try_from(self.instance.saturating_sub(1)).unwrap_or(u16::MAX);
        self.port.saturating_add(offset)
    }

    fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        if self.host.trim().is_empty() {
            push(out, &format!("{p}/host"), "must not be empty".into());
        }
        check_length(out, p, "host", &self.host, MAX_HOST);
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        check_length(out, p, "exePath", &text(&self.exe_path), MAX_PATH);
        check_length(out, p, "profile", &text(&self.profile), MAX_NAME);
        if self.port == 0 {
            push(out, &format!("{p}/port"), "must be > 0".into());
        }
        check_range(out, p, "instance", f64::from(self.instance), 1.0, 32.0);
        if u32::from(self.port) + self.instance.saturating_sub(1) > u32::from(u16::MAX) {
            push(
                out,
                &format!("{p}/instance"),
                "port + instance - 1 exceeds 65535".into(),
            );
        }
    }
}

/// Lacerta MGEN standalone autoguider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct MgenSettings {
    /// Serial port of the MGEN-2; `null` = the one port that names itself an MGEN.
    pub port: Option<String>,
    /// Focal length of the guide scope, mm (0 = the profile's telescope).
    #[schema(minimum = 0.0, maximum = 10000.0)]
    pub focal_length_mm: f64,
    /// How far from the sensor edge the MGEN-2 may choose a guide star, pixels.
    #[schema(minimum = 0, maximum = 200)]
    pub pixel_margin: u32,
}

impl Default for MgenSettings {
    fn default() -> Self {
        Self {
            port: None,
            focal_length_mm: 0.0,
            pixel_margin: 10,
        }
    }
}

impl MgenSettings {
    fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(out, p, "focalLengthMm", self.focal_length_mm, 0.0, 10000.0);
        check_range(
            out,
            p,
            "pixelMargin",
            f64::from(self.pixel_margin),
            0.0,
            200.0,
        );
    }
}

/// Settle criteria.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SettleSettings {
    /// Tolerance, guide pixels.
    #[schema(minimum = 0.1, maximum = 50.0)]
    pub pixels: f64,
    /// Seconds within tolerance.
    #[schema(minimum = 0.0, maximum = 600.0)]
    pub time_s: f64,
    /// Timeout, seconds.
    #[schema(minimum = 1.0, maximum = 3600.0)]
    pub timeout_s: f64,
}

impl Default for SettleSettings {
    fn default() -> Self {
        Self {
            pixels: 1.5,
            time_s: 10.0,
            timeout_s: 40.0,
        }
    }
}

/// Dithering between exposures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DitherSettings {
    /// Maximum dither amount, guide pixels.
    #[schema(minimum = 0.0, maximum = 100.0)]
    pub pixels: f64,
    /// Dither in RA only.
    pub ra_only: bool,
    /// Dither after every N light exposures (0 = never).
    #[schema(minimum = 0, maximum = 1000)]
    pub every_n_exposures: u32,
    /// Settle criteria after a dither and at guide start.
    pub settle: SettleSettings,
}

impl Default for DitherSettings {
    fn default() -> Self {
        Self {
            pixels: 5.0,
            ra_only: false,
            every_n_exposures: 1,
            settle: SettleSettings::default(),
        }
    }
}

impl DitherSettings {
    fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(out, p, "pixels", self.pixels, 0.0, 100.0);
        check_range(
            out,
            p,
            "everyNExposures",
            f64::from(self.every_n_exposures),
            0.0,
            1000.0,
        );
        let sp = format!("{p}/settle");
        check_range(out, &sp, "pixels", self.settle.pixels, 0.1, 50.0);
        check_range(out, &sp, "timeS", self.settle.time_s, 0.0, 600.0);
        check_range(out, &sp, "timeoutS", self.settle.timeout_s, 1.0, 3600.0);
    }
}

/// Guiding settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GuidingSettings {
    /// Guider source.
    pub source: GuidingSource,
    /// Internal guider options (also used by the simulator source).
    pub internal: InternalGuiderOptions,
    /// PHD2 connection.
    pub phd2: Phd2Settings,
    /// Lacerta MGEN.
    pub mgen: MgenSettings,
    /// Dithering.
    pub dither: DitherSettings,
}

impl GuidingSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        self.internal.validate(&format!("{p}/internal"), out);
        self.phd2.validate(&format!("{p}/phd2"), out);
        self.mgen.validate(&format!("{p}/mgen"), out);
        self.dither.validate(&format!("{p}/dither"), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn violations(s: &GuidingSettings) -> Vec<Violation> {
        let mut out = Vec::new();
        s.validate("/guiding", &mut out);
        out
    }

    #[test]
    fn defaults_are_valid_and_pins() {
        let s = GuidingSettings::default();
        assert_eq!(violations(&s), Vec::new());
        assert_eq!(s.internal.ra.algorithm, GuideAlgorithmChoice::Predictive);
        assert_eq!(s.internal.dec.algorithm, GuideAlgorithmChoice::Predictive);
        assert!(s.internal.pulse_model && s.internal.live_hints && s.internal.incident_recorder);
        assert_eq!(s.internal.incident_budget_mb, 1000);
        assert_eq!(s.phd2.instance_port(), 4400);
        // a fresh profile uses the internal guider, Predictive on both axes
        assert_eq!(s.source, GuidingSource::Internal);
        let fresh = crate::Settings::default();
        assert_eq!(fresh.guiding.source, GuidingSource::Internal);
        assert_eq!(
            fresh.guiding.internal.ra.algorithm,
            GuideAlgorithmChoice::Predictive
        );
        assert_eq!(
            fresh.guiding.internal.dec.algorithm,
            GuideAlgorithmChoice::Predictive
        );
    }

    #[test]
    fn predictive_and_drift_are_allowed_resist_switch_on_ra_is_not() {
        let mut s = GuidingSettings::default();
        s.internal.dec_guide_mode = DecGuideModeChoice::Drift;
        s.internal.backlash_model = BacklashModelChoice::PlayModel;
        assert_eq!(violations(&s), Vec::new());
        s.internal.ra.algorithm = GuideAlgorithmChoice::ResistSwitch;
        let v = violations(&s);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].pointer, "/guiding/internal/ra/algorithm");
    }

    #[test]
    fn new_options_are_validated() {
        let mut s = GuidingSettings::default();
        s.internal.ra.correction_pace = 0.1;
        s.internal.dec.correction_pace = 1.5;
        s.internal.worm_period_s = 100.0;
        s.internal.worm_teeth = 2001;
        s.internal.incident_budget_mb = 50;
        s.internal.backlash_remeasure_after_slew_deg = 181.0;
        let v = violations(&s);
        let p: Vec<_> = v.iter().map(|v| v.pointer.as_str()).collect();
        for want in [
            "/guiding/internal/ra/correctionPace",
            "/guiding/internal/dec/correctionPace",
            "/guiding/internal/wormPeriodS",
            "/guiding/internal/wormTeeth",
            "/guiding/internal/incidentBudgetMb",
            "/guiding/internal/backlashRemeasureAfterSlewDeg",
        ] {
            assert!(p.contains(&want), "{want}");
        }
        s.internal = InternalGuiderOptions::default();
        s.internal.worm_period_s = 478.7;
        assert_eq!(violations(&s), Vec::new());
    }

    #[test]
    fn partial_objects_keep_axis_defaults() {
        let s: GuidingSettings = serde_json::from_value(serde_json::json!({
            "source": "phd2",
            "internal": { "dec": { "aggression": 0.5 } },
            "phd2": { "instance": 3 }
        }))
        .unwrap();
        assert_eq!(s.source, GuidingSource::Phd2);
        assert_eq!(s.internal.dec.algorithm, GuideAlgorithmChoice::Predictive);
        assert!((s.internal.dec.aggression - 0.5).abs() < f64::EPSILON);
        assert_eq!(s.phd2.instance_port(), 4402);
    }
}
