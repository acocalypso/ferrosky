// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/GuiderSettings.cs

//! All guider settings with the C# defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::dither_planner::DitherMode;
use super::safety::SafetySettings;
use crate::algorithms::axis_corrector;
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::algorithms::i_backlash_compensation::BacklashModel;
use crate::algorithms::pulse_limiter;
use crate::calibration::adjuster::RotatorGuideCamera;
use crate::calibration::calibration_process::CalibrationSettings;
use crate::core::directions::DecGuideMode;
use crate::core::optics::GuideOptics;
use crate::imaging::frame_preprocessor::NoiseReduction;
use crate::incidents::IncidentSettings;
use crate::multi_star::types::MultiStarOptions;
use crate::stars::star_finder_options::StarFinderOptions;

/// Per-axis algorithm selection and parameters (PHD2 parameter names, see
/// `GuideAlgorithm::param_names`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlgorithmSettings {
    /// Algorithm kind.
    pub kind: GuideAlgorithmKind,
    /// Parameter values by PHD2 name; `None` keeps the defaults.
    pub parameters: Option<BTreeMap<String, f64>>,
}

impl AlgorithmSettings {
    /// The kind with default parameters.
    #[must_use]
    pub const fn new(kind: GuideAlgorithmKind) -> Self {
        Self {
            kind,
            parameters: None,
        }
    }
}

/// Dec backlash compensation settings (PHD2 defaults: off).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BacklashSettings {
    /// Compensation on (default off).
    pub enabled: bool,
    /// Pulse, ms (default 20).
    pub pulse_ms: i32,
    /// Floor, ms (default 20).
    pub floor_ms: i32,
    /// Ceiling, ms; 0 = automatic (1.5 × pulse).
    pub ceiling_ms: i32,
    /// Fixed: PHD2's pulse at every reversal. `PlayModel`: the gear's play is tracked, reversals
    /// the offset does not need are held back, and a reversal takes up the play that is left
    /// (`PlayModelBacklash`, M7); `pulse_ms` is then only its first guess of the play.
    pub model: BacklashModel,
    /// Play model only: when guiding starts with a kept calibration after the mount moved more
    /// than this (degrees) or changed pier side since the play was last measured, the play is
    /// measured again first (`DecPlayProbe`): the gear is driven North until the star follows,
    /// then South back to the start. 0 = never (default 5).
    pub remeasure_after_slew_deg: f64,
}

impl Default for BacklashSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            pulse_ms: 20,
            floor_ms: 20,
            ceiling_ms: 0,
            model: BacklashModel::Fixed,
            remeasure_after_slew_deg: 5.0,
        }
    }
}

/// All guider settings. Immutable by convention; apply changes with `Guider::update_settings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct GuiderSettings {
    /// Guide exposure in milliseconds (1000).
    pub exposure_ms: f64,
    /// Hardware binning (1).
    pub binning: i32,
    /// Camera gain, `None` for the camera's own.
    pub gain: Option<i32>,
    /// Camera offset, `None` for the camera's own.
    pub offset: Option<i32>,
    /// Guide optics focal length (mm); used for the image scale and calibration step.
    pub focal_length_mm: f64,
    /// Pixel size override (µm); 0 uses the camera's pixel size.
    pub pixel_size_um: f64,
    /// Star detection.
    pub star_finder: StarFinderOptions,
    /// Multi-star tracking.
    pub multi_star: MultiStarOptions,
    /// Noise reduction.
    pub noise_reduction: NoiseReduction,
    /// Calibration settings; `auto_calibration_step` recomputes `step_ms`/`distance_px` from
    /// optics and guide rate.
    pub calibration: CalibrationSettings,
    /// Recompute the calibration step (true).
    pub auto_calibration_step: bool,
    /// RA algorithm (Hysteresis).
    pub ra_algorithm: AlgorithmSettings,
    /// Dec algorithm (`ResistSwitch`).
    pub dec_algorithm: AlgorithmSettings,
    /// Min-move override for both axes (px); `None` uses PHD2's smart default from the image
    /// scale.
    pub min_move_px: Option<f64>,
    /// Dec guide mode (Auto). M5 settings validation rejects `Drift` (M7).
    pub dec_guide_mode: DecGuideMode,
    /// Largest RA pulse, ms (2500).
    pub max_ra_duration_ms: i32,
    /// Largest Dec pulse, ms (2500).
    pub max_dec_duration_ms: i32,
    /// Shortest guide pulse sent (ms, 0–50); shorter algorithm pulses are rounded to 0 or to it.
    /// 0 sends any length (20).
    pub min_pulse_ms: i32,
    /// Dec backlash compensation.
    pub backlash: BacklashSettings,
    /// Size the pulses by what they really move: per axis the share of a calibrated pulse that
    /// moves the star, learned from the dithers (M7; default off).
    pub pulse_model: bool,
    /// Dither pattern (Random).
    pub dither_mode: DitherMode,
    /// Dither scale (1).
    pub dither_scale: f64,
    /// PHD2 `CalibrationFlipRequiresDecFlip` (per mount). May be corrected by the post-flip Dec
    /// self-check.
    pub dec_flip_required: bool,
    /// Run the post-flip Dec self-check (true).
    pub verify_dec_after_flip: bool,
    /// Whether the rotator (`MountSnapshot::rotator_angle_deg`) turns the guide camera, so that a
    /// kept calibration is turned by the rotator's move when guiding starts or resumes. Deviation
    /// from PHD2, which turns the calibration whenever a rotator is connected: a rotator usually
    /// serves the imaging camera, and turning the calibration for a guide camera that did not turn
    /// breaks the guiding, so the default is that it does not.
    pub rotator_turns_guide_camera: RotatorGuideCamera,
    /// Issue RA and Dec pulses concurrently when the output supports it (false).
    pub simultaneous_pulses: bool,
    /// Dec compensation of the RA rate (true).
    pub dec_compensation: bool,
    /// Fast recenter after dither (PHD2 default on).
    pub fast_recenter: bool,
    /// Safety limits.
    pub safety: SafetySettings,
    /// Frames in the statistics window (100).
    pub stats_window: i32,
    /// Frames to try auto-selecting a star before giving up when guiding is started (3).
    pub auto_select_attempts: i32,
    /// Consecutive guide-pulse failures before guiding fails (3).
    pub max_pulse_failures: i32,
    /// Analyse the guiding statistics while guiding and raise live coaching hints (M7; true).
    pub live_hints: bool,
    /// Publish the processed frame (full resolution) with `FrameReady` every N frames (1 = every
    /// frame).
    pub frame_event_interval: i32,
    /// Flight recorder (incidents). M5 stand-in, ignored until M7.
    pub incidents: IncidentSettings,
}

impl Default for GuiderSettings {
    fn default() -> Self {
        Self {
            exposure_ms: 1000.0,
            binning: 1,
            gain: None,
            offset: None,
            focal_length_mm: 0.0,
            pixel_size_um: 0.0,
            star_finder: StarFinderOptions::default(),
            multi_star: MultiStarOptions::default(),
            noise_reduction: NoiseReduction::None,
            calibration: CalibrationSettings::default(),
            auto_calibration_step: true,
            ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis),
            dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::ResistSwitch),
            min_move_px: None,
            dec_guide_mode: DecGuideMode::Auto,
            max_ra_duration_ms: pulse_limiter::DEFAULT_MAX_DURATION_MS,
            max_dec_duration_ms: pulse_limiter::DEFAULT_MAX_DURATION_MS,
            min_pulse_ms: axis_corrector::DEFAULT_MIN_PULSE_MS,
            backlash: BacklashSettings::default(),
            pulse_model: false,
            dither_mode: DitherMode::Random,
            dither_scale: 1.0,
            dec_flip_required: false,
            verify_dec_after_flip: true,
            rotator_turns_guide_camera: RotatorGuideCamera::No,
            simultaneous_pulses: false,
            dec_compensation: true,
            fast_recenter: true,
            safety: SafetySettings::default(),
            stats_window: 100,
            auto_select_attempts: 3,
            max_pulse_failures: 3,
            live_hints: true,
            frame_event_interval: 1,
            incidents: IncidentSettings::default(),
        }
    }
}

impl GuiderSettings {
    /// Image scale (″/px, binned) from the optics; 1.0 when unknown. `camera_pixel_size_um` is
    /// used when `pixel_size_um` is 0.
    #[must_use]
    pub fn pixel_scale(&self, camera_pixel_size_um: f64) -> f64 {
        GuideOptics {
            focal_length_mm: self.focal_length_mm,
            pixel_size_um: if self.pixel_size_um > 0.0 {
                self.pixel_size_um
            } else {
                camera_pixel_size_um
            },
            binning: self.binning,
        }
        .pixel_scale()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csharp_defaults() {
        let s = GuiderSettings::default();
        assert_eq!(s.ra_algorithm.kind, GuideAlgorithmKind::Hysteresis);
        assert_eq!(s.dec_algorithm.kind, GuideAlgorithmKind::ResistSwitch);
        assert_eq!(s.max_ra_duration_ms, 2500);
        assert_eq!(s.min_pulse_ms, 20);
        assert_eq!(s.calibration.step_ms, 750);
        assert_eq!(s.calibration.distance_px, 25);
        assert_eq!(s.star_finder.search_region, 15);
        assert!((s.pixel_scale(3.75) - 1.0).abs() < f64::EPSILON);
        let s = GuiderSettings {
            focal_length_mm: 200.0,
            binning: 2,
            ..GuiderSettings::default()
        };
        assert!((s.pixel_scale(3.75) - 206.265 * 3.75 * 2.0 / 200.0).abs() < 1e-12);
        let json = serde_json::to_string(&s).unwrap();
        let back: GuiderSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }
}
