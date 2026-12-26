// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Advanced/AdvancedGuiderModels.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/InternalGuider.cs

//! Mapping of engine state onto the [`crate::AdvancedGuider`] types. Port of the guider part of `reference/pins/NINA.Equipment/Equipment/MyGuider/Advanced/AdvancedGuiderModels.cs`.
//!
//! The DTO shapes themselves are the host types of `crate::advanced` and `crate` (T49); this
//! module holds the `ToDto` helpers of `InternalGuider.cs` that fill them from the engine's
//! events, statistics, timing and calibration, and the settings descriptors (C#
//! `InternalGuiderOptions.Describe`), and the M7 status parts: what Predictive learned
//! ([`algorithm_state`]), the Dec direction of guide mode Drift ([`dec_drift_state`]) and the
//! Dec backlash play model ([`dec_backlash_state`]).

use ferrosky_guide_engine::algorithms::GuideAlgorithm;
use ferrosky_guide_engine::algorithms::dec_direction_policy::DecDirectionState;
use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelValues;
use ferrosky_guide_engine::algorithms::predictive::as_predictive;
use ferrosky_guide_engine::calibration::calibration_data::CalibrationData;
use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::calibration::sanity_checker::CalibrationIssueType;
use ferrosky_guide_engine::core::{GuideDirection, PierSide};
use ferrosky_guide_engine::guiding::events::{AlertEvent, GuideStepEvent, StarLostEvent};
use ferrosky_guide_engine::guiding::{
    GuideErrorCatalog, GuideErrorSeverity, GuideTiming, GuiderState as EngineState,
    StarInfo as EngineStar,
};
use ferrosky_guide_engine::stats::guiding_statistics::{GuidingStatsBlock, GuidingStatsSnapshot};
use ferrosky_profile::InternalGuiderOptions;

use super::options::{self, DEFINITIONS};
use crate::{
    AlertSeverity, CalibrationInfo, CalibrationPoint, DecBacklashStateInfo, DecDriftStateInfo,
    GuideAlgorithmStateInfo, GuideStepRecord, GuideTimingInfo, GuiderAlert,
    GuiderSettingDescriptor, GuiderState, GuidingStatsInfo, PeriodicErrorStateInfo, PulseDirection,
    StarInfo, StarLostInfo,
};

/// .NET `Math.Round(value, digits)` (midpoints to even).
fn round_digits_even(value: f64, digits: i32) -> f64 {
    let power10 = 10f64.powi(digits);
    (value * power10).round_ties_even() / power10
}

/// C# `ToDto(PlayModelValues?)` (`AdvancedDecBacklashState`).
#[must_use]
pub fn dec_backlash_state(v: Option<&PlayModelValues>) -> Option<DecBacklashStateInfo> {
    let v = v?;
    Some(DecBacklashStateInfo {
        full_reversal_ms: v.full_reversal_ms.round_ties_even(),
        slack_north_ms: v
            .slack_north_ms
            .is_finite()
            .then(|| v.slack_north_ms.round_ties_even()),
        slack_south_ms: v
            .slack_south_ms
            .is_finite()
            .then(|| v.slack_south_ms.round_ties_even()),
        gear: v.engaged.map_or_else(
            || {
                if v.state_known {
                    "Floating".to_owned()
                } else {
                    "Unknown".to_owned()
                }
            },
            |d| format!("{d:?}"),
        ),
        shape: v.shape.clone(),
        shape_from_calibration: v.shape_from_calibration,
        reversals: v.reversals,
        held_corrections: v.held_moves,
        learned_take_ups: round_digits_even(v.learned_windows, 1),
        last_compensation_ms: v.last_compensation_ms,
    })
}

/// C# `ToDecDriftDto`: Dec guide mode Drift in the status; `None` in the other modes.
#[must_use]
pub fn dec_drift_state(
    state: Option<&DecDirectionState>,
    pixel_scale: f64,
) -> Option<DecDriftStateInfo> {
    let s = state?;
    Some(DecDriftStateInfo {
        direction: format!("{:?}", s.direction),
        drift_arcsec_per_min: s.drift_px_per_sec.map(|d| d * 60.0 * pixel_scale),
        safety_valve_open: s.valve_open,
    })
}

/// C# `ToDto(IGuideAlgorithm?, pixelScale)`: what a learning algorithm (Predictive) knows about
/// its axis; `None` for the PHD2 algorithms.
#[must_use]
pub fn algorithm_state(
    algorithm: &dyn GuideAlgorithm,
    pixel_scale: f64,
) -> Option<GuideAlgorithmStateInfo> {
    let predictive = as_predictive(algorithm)?;
    let s = predictive.state();
    Some(GuideAlgorithmStateInfo {
        name: predictive.name().to_owned(),
        phase: format!("{:?}", s.phase),
        progress: s.progress,
        frames_learned: s.frames_learned,
        gain: s.gain,
        seeing_px: s.seeing_px,
        seeing_arcsec: s.seeing_px * pixel_scale,
        wander_px: s.wander_px,
        wander_arcsec: s.wander_px * pixel_scale,
        drift_px_per_min: s.drift_px_per_sec * 60.0,
        drift_arcsec_per_min: s.drift_px_per_sec * 60.0 * pixel_scale,
        fit: s.fit,
        model_changes: s.takeovers,
        frames_since_model_change: s.frames_since_takeover,
        periodic_error: s.periodic_error.as_ref().map(|pe| PeriodicErrorStateInfo {
            phase: format!("{:?}", pe.phase),
            progress: pe.progress,
            stable: pe.stable,
            period_seconds: pe.period_seconds,
            worm_teeth: pe.teeth,
            amplitude_arcsec: pe.amplitude.map(|a| {
                if pe.amplitude_in_arcsec {
                    a
                } else {
                    a * pixel_scale
                }
            }),
            amplitude_px: pe.amplitude.and_then(|b| {
                if !pe.amplitude_in_arcsec {
                    Some(b)
                } else if pixel_scale > 0.0 {
                    Some(b / pixel_scale)
                } else {
                    None
                }
            }),
            weight: pe.weight,
        }),
    })
}

/// The host state of an engine state (C# `AdvancedGuiderStates`, by name).
#[must_use]
pub fn state_of(s: EngineState) -> GuiderState {
    match s {
        EngineState::Stopped => GuiderState::Stopped,
        EngineState::Selected => GuiderState::Selected,
        EngineState::Calibrating => GuiderState::Calibrating,
        EngineState::Guiding => GuiderState::Guiding,
        EngineState::LostLock => GuiderState::LostLock,
        EngineState::Paused => GuiderState::Paused,
        EngineState::Looping => GuiderState::Looping,
        EngineState::Reacquiring => GuiderState::Reacquiring,
        EngineState::Failed => GuiderState::Failed,
    }
}

/// The host direction of an engine guide direction.
#[must_use]
pub fn direction_of(d: GuideDirection) -> PulseDirection {
    match d {
        GuideDirection::North => PulseDirection::North,
        GuideDirection::South => PulseDirection::South,
        GuideDirection::East => PulseDirection::East,
        GuideDirection::West => PulseDirection::West,
    }
}

/// C# `ToDto(StarInfo)` (`AdvancedGuideStar`).
#[must_use]
pub fn star_info(s: &EngineStar) -> StarInfo {
    StarInfo {
        x: s.x,
        y: s.y,
        snr: s.snr,
        mass: s.mass,
        hfd: s.hfd,
        is_primary: s.is_primary,
        used: s.used,
        weight: s.weight,
        reject_reason: s.reject_reason.clone(),
    }
}

fn ms_u32(ms: i32) -> u32 {
    ms.unsigned_abs()
}

/// C# `OnGuideStep` (`AdvancedGuideStep`), numbered `seq` by the host.
#[must_use]
pub fn step_record(seq: u64, s: &GuideStepEvent) -> GuideStepRecord {
    GuideStepRecord {
        seq,
        time: s.t,
        elapsed_s: s.time,
        frame: u64::try_from(s.frame).unwrap_or(0),
        dx: s.dx,
        dy: s.dy,
        ra_distance_raw: s.ra_distance_raw,
        dec_distance_raw: s.dec_distance_raw,
        pixel_scale_arcsec: (s.pixel_scale.is_finite() && s.pixel_scale > 0.0)
            .then_some(s.pixel_scale),
        ra_distance_guide: s.ra_distance_guide,
        dec_distance_guide: s.dec_distance_guide,
        ra_direction: s.ra_direction.map(direction_of),
        ra_duration_ms: ms_u32(s.ra_duration),
        ra_limited: s.ra_limited,
        dec_direction: s.dec_direction.map(direction_of),
        dec_duration_ms: ms_u32(s.dec_duration),
        dec_limited: s.dec_limited,
        star_mass: s.star_mass,
        snr: s.snr,
        hfd: s.hfd,
        stars_used: u32::try_from(s.stars_used).unwrap_or(0),
        settling: s.is_settling,
        error_code: (s.error_code != 0).then_some(s.error_code),
        timing: Some(s.timing.clone()),
    }
}

/// C# `OnAlert` (`AdvancedGuiderAlert`) with the catalogue texts.
#[must_use]
pub fn alert(a: &AlertEvent) -> GuiderAlert {
    let info = GuideErrorCatalog::get(a.code);
    GuiderAlert {
        time: a.t,
        severity: match a.severity {
            GuideErrorSeverity::Info => AlertSeverity::Info,
            GuideErrorSeverity::Warning => AlertSeverity::Warning,
            GuideErrorSeverity::Critical => AlertSeverity::Critical,
        },
        code: a.code as i32,
        code_name: Some(a.code.name().to_owned()),
        title: info.title,
        explanation: Some(info.explanation).filter(|s| !s.is_empty()),
        fix: Some(info.fix).filter(|s| !s.is_empty()),
        detail: a.detail.clone().filter(|s| !s.is_empty()),
    }
}

/// The host form of a `StarLost` event.
#[must_use]
pub fn star_lost(e: &StarLostEvent) -> StarLostInfo {
    StarLostInfo {
        time: e.t,
        frame: u64::try_from(e.frame).unwrap_or(0),
        star_mass: e.star_mass,
        snr: e.snr,
        avg_dist: e.avg_dist,
        error_code: e.error_code,
        status: e.status.clone(),
    }
}

/// C# `ToDto(GuideTiming)` (`AdvancedGuideTiming`): medians and the last cycle.
#[must_use]
pub fn timing_info(t: &GuideTiming) -> GuideTimingInfo {
    GuideTimingInfo {
        fps: t.frames_per_second,
        cycles: u32::try_from(t.cycles).unwrap_or(0),
        cycle_ms: t.median.cycle_ms,
        exposure_ms: t.median.exposure_ms,
        camera_ms: t.median.camera_ms,
        processing_ms: t.median.processing_ms,
        frame_to_pulse_ms: t.median.frame_to_pulse_ms,
        pulse_ms: t.median.pulse_ms,
        other_ms: t.median.other_ms,
        last_cycle_ms: t.last.cycle_ms,
        last_camera_ms: t.last.camera_ms,
        last_processing_ms: t.last.processing_ms,
        last_frame_to_pulse_ms: t.last.frame_to_pulse_ms,
        last_pulse_ms: t.last.pulse_ms,
        last_other_ms: t.last.other_ms,
    }
}

/// C# `ToDto(GuidingStatsBlock, GuidingStatsSnapshot)` (`AdvancedGuiderStats`).
#[must_use]
pub fn stats_info(b: &GuidingStatsBlock, snap: &GuidingStatsSnapshot) -> GuidingStatsInfo {
    GuidingStatsInfo {
        frames: u32::try_from(b.included_frames).unwrap_or(0),
        rms_ra_arcsec: b.rms_ra_arcsec,
        rms_dec_arcsec: b.rms_dec_arcsec,
        rms_total_arcsec: b.rms_total_arcsec,
        rms_ra_px: b.rms_ra_px,
        rms_dec_px: b.rms_dec_px,
        rms_total_px: b.rms_total_px,
        peak_ra_arcsec: b.peak_ra_arcsec,
        peak_dec_arcsec: b.peak_dec_arcsec,
        drift_ra_arcsec_per_min: b.ra_drift_arcsec_per_min,
        drift_dec_arcsec_per_min: b.dec_drift_arcsec_per_min,
        polar_alignment_error_arcmin: b.polar_alignment_error_arcmin,
        oscillation_index: b.oscillation_index,
        ra_duty_percent: b.ra_duty_percent,
        dec_duty_percent: b.dec_duty_percent,
        snr_min: b.snr_min,
        snr_avg: b.snr_avg,
        snr_last: b.snr_last,
        avg_star_count: b.star_count_avg,
        star_lost_count: u32::try_from(snap.star_lost_count).unwrap_or(0),
        elapsed_s: snap.elapsed.as_secs_f64(),
    }
}

fn pier_side_name(p: PierSide) -> &'static str {
    match p {
        PierSide::East => "east",
        PierSide::West => "west",
        PierSide::Unknown => "unknown",
    }
}

/// The direction of a calibration point (`Backlash` clearing moves North, as PHD2 does).
fn point_direction(d: &str) -> Option<PulseDirection> {
    match d {
        "West" => Some(PulseDirection::West),
        "East" => Some(PulseDirection::East),
        "North" | "Backlash" => Some(PulseDirection::North),
        "South" | "NudgeSouth" => Some(PulseDirection::South),
        _ => None,
    }
}

/// C# `GetCalibration` (`AdvancedGuiderCalibration`). Rates are px/ms in the engine; `scale` is
/// the image scale (″/px, `None` when unknown).
#[must_use]
pub fn calibration_info(
    c: &CalibrationData,
    scale: Option<f64>,
    dec_flip_required: bool,
) -> CalibrationInfo {
    CalibrationInfo {
        time: Some(c.timestamp),
        ra_angle_deg: c.x_angle.to_degrees(),
        dec_angle_deg: c.y_angle.to_degrees(),
        ra_rate_px_per_s: c.x_rate * 1000.0,
        dec_rate_px_per_s: c.y_rate * 1000.0,
        ra_rate_arcsec_per_s: scale.map(|s| c.x_rate * 1000.0 * s),
        dec_rate_arcsec_per_s: scale.map(|s| c.y_rate * 1000.0 * s),
        orthogonality_error_deg: if c.y_rate > 0.0 {
            MountTransform::orthogonality_error_degrees(c.x_angle, c.y_angle)
        } else {
            0.0
        },
        declination_deg: c.declination.map(f64::to_degrees),
        pier_side: Some(pier_side_name(c.pier_side).to_owned()),
        binning: u32::try_from(c.binning.max(1)).unwrap_or(1),
        ra_steps: u32::try_from(c.ra_step_count).unwrap_or(0),
        dec_steps: u32::try_from(c.dec_step_count).unwrap_or(0),
        last_issue: (c.last_issue != CalibrationIssueType::None)
            .then(|| format!("{:?}", c.last_issue)),
        dec_flip_required,
        points: c
            .points
            .iter()
            .filter_map(|p| {
                Some(CalibrationPoint {
                    direction: point_direction(&p.direction)?,
                    step: u32::try_from(p.step).unwrap_or(0),
                    x: p.x,
                    y: p.y,
                })
            })
            .collect(),
    }
}

/// The settings sheet (C# `InternalGuiderOptions.Describe`).
#[must_use]
pub fn descriptors(o: &InternalGuiderOptions) -> Vec<GuiderSettingDescriptor> {
    DEFINITIONS
        .iter()
        .map(|d| GuiderSettingDescriptor {
            name: d.name.to_owned(),
            label: d.label.to_owned(),
            group: d.group.to_owned(),
            description: d.description.to_owned(),
            kind: d.kind.as_str().to_owned(),
            value: options::get(o, d.name).unwrap_or_else(|| d.default.to_owned()),
            default_value: d.default.to_owned(),
            min: d.min,
            max: d.max,
            unit: d.unit.map(str::to_owned),
            options: (!d.options.is_empty())
                .then(|| d.options.iter().map(|s| (*s).to_owned()).collect()),
            requires_reconnect: d.requires_reconnect,
            basic: d.basic,
            depends_on: d.depends_on.map(str::to_owned),
            applies_to: (!d.applies_to.is_empty())
                .then(|| d.applies_to.iter().map(|s| (*s).to_owned()).collect()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ferrosky_guide_engine::core::Time;
    use ferrosky_guide_engine::guiding::GuideErrorCode;

    use super::*;

    #[test]
    fn step_maps_directions_and_codes() {
        let t = Time::constant(1_768_507_200, 0);
        let mut s = GuideStepEvent::new(t);
        s.frame = 7;
        s.ra_duration = 120;
        s.ra_direction = Some(GuideDirection::West);
        s.dec_duration = 40;
        s.dec_direction = Some(GuideDirection::South);
        s.error_code = 0;
        s.stars_used = 4;
        s.pixel_scale = 1.5;
        let r = step_record(3, &s);
        assert_eq!((r.seq, r.frame, r.stars_used), (3, 7, 4));
        assert_eq!(r.ra_direction, Some(PulseDirection::West));
        assert_eq!((r.ra_duration_ms, r.dec_duration_ms), (120, 40));
        assert_eq!(r.error_code, None);
        assert_eq!(r.pixel_scale_arcsec, Some(1.5));
        assert_eq!(r.time, t);
    }

    #[test]
    fn alert_takes_the_catalogue_texts() {
        let a = AlertEvent {
            t: Time::constant(1_768_507_200, 0),
            code: GuideErrorCode::StarLost,
            severity: GuideErrorSeverity::Critical,
            message: "x".into(),
            detail: Some(String::new()),
            incident_id: None,
        };
        let g = alert(&a);
        assert_eq!(g.code, 100);
        assert_eq!(g.code_name.as_deref(), Some("StarLost"));
        assert_eq!(g.severity, AlertSeverity::Critical);
        assert_ne!(g.title, "");
        assert_eq!(g.detail, None);
    }

    #[test]
    fn descriptors_cover_every_definition() {
        let d = descriptors(&InternalGuiderOptions::default());
        assert_eq!(d.len(), DEFINITIONS.len());
        let ra = d.iter().find(|d| d.name == "RaAggression").unwrap();
        assert_eq!(ra.value, "0.7");
        assert_eq!(ra.depends_on.as_deref(), Some("RaAlgorithm"));
        let alg = d.iter().find(|d| d.name == "RaAlgorithm").unwrap();
        assert_eq!(alg.kind, "enum");
        assert!(
            alg.options
                .as_ref()
                .unwrap()
                .contains(&"Hysteresis".to_owned())
        );
    }

    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/InternalGuiderTests.cs
    #[test]
    fn predictive_state_is_reported_for_learning_algorithms_only() {
        use ferrosky_guide_engine::algorithms::hysteresis::HysteresisAlgorithm;
        use ferrosky_guide_engine::algorithms::predictive::PredictiveAlgorithm;
        use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;

        assert!(algorithm_state(&HysteresisAlgorithm::new(), 1.5).is_none());
        let mut predictive = PredictiveAlgorithm::new(false);
        let fresh = algorithm_state(&predictive, 1.5).unwrap();
        assert_eq!(fresh.name, "Predictive");
        assert_eq!(fresh.phase, "Learning");
        assert!(fresh.progress.abs() < f64::EPSILON);

        let mut rng = DotnetRandom::new(3);
        for k in 0..150_i64 {
            let c = predictive.result_at(
                0.3 * (rng.next_double() - 0.5),
                Time::from_second(2 * k).unwrap(),
            );
            predictive.correction_applied(c);
        }
        let learned = algorithm_state(&predictive, 1.5).unwrap();
        assert!(learned.periodic_error.is_none(), "Dec has no worm");
        assert_eq!(learned.phase, "Adapted");
        assert!((learned.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(learned.frames_learned, 149);
        assert!(learned.seeing_px > 0.0);
        assert!((learned.seeing_arcsec - learned.seeing_px * 1.5).abs() < 1e-9);
        assert!((learned.drift_arcsec_per_min - learned.drift_px_per_min * 1.5).abs() < 1e-9);
        assert!((0.0..=1.0).contains(&learned.gain));
    }

    #[test]
    fn predictive_ra_reports_its_periodic_error() {
        use ferrosky_guide_engine::algorithms::predictive::PredictiveAlgorithm;

        let ra = algorithm_state(&PredictiveAlgorithm::new(true), 1.5).unwrap();
        let pe = ra.periodic_error.unwrap();
        assert_eq!(pe.phase, "Learning");
        assert_eq!(pe.amplitude_arcsec, None, "nothing fitted yet");
        assert!(!pe.stable, "nothing learned yet");
    }

    #[test]
    fn status_shows_the_dec_drift_of_the_drift_mode_only() {
        use ferrosky_guide_engine::core::DecGuideDirection;

        assert!(dec_drift_state(None, 1.5).is_none());
        let both = dec_drift_state(
            Some(&DecDirectionState {
                direction: DecGuideDirection::Both,
                ..DecDirectionState::default()
            }),
            1.5,
        )
        .unwrap();
        assert_eq!(both.direction, "Both");
        assert_eq!(both.drift_arcsec_per_min, None, "not enough data yet");
        assert!(!both.safety_valve_open);

        let south = dec_drift_state(
            Some(&DecDirectionState {
                direction: DecGuideDirection::South,
                drift_px_per_sec: Some(0.01),
                valve_open: true,
                ..DecDirectionState::default()
            }),
            1.5,
        )
        .unwrap();
        assert_eq!(south.direction, "South");
        assert!((south.drift_arcsec_per_min.unwrap() - 0.9).abs() < 1e-9);
        assert!(south.safety_valve_open);
        // the shape agreed with the UI
        let json = serde_json::to_value(&south).unwrap();
        assert_eq!(
            json.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["direction", "driftArcsecPerMin", "safetyValveOpen"]
        );
    }

    #[test]
    fn play_model_values_map_to_the_backlash_state() {
        let v = PlayModelValues {
            full_reversal_ms: 1200.4,
            slack_north_ms: 600.6,
            slack_south_ms: f64::NAN,
            engaged: None,
            state_known: true,
            shape: "Hard".into(),
            noise_sigma_px: 0.2,
            reversals: 3,
            held_moves: 1,
            learned_windows: 2.25,
            last_compensation_ms: 40,
            shape_from_calibration: false,
        };
        let s = dec_backlash_state(Some(&v)).unwrap();
        assert!((s.full_reversal_ms - 1200.0).abs() < f64::EPSILON);
        assert_eq!(s.slack_north_ms, Some(601.0));
        assert_eq!(s.slack_south_ms, None);
        assert_eq!(s.gear, "Floating");
        assert!(
            (s.learned_take_ups - 2.2).abs() < 1e-12,
            "{}",
            s.learned_take_ups
        );
        assert_eq!(s.held_corrections, 1);
        let north = dec_backlash_state(Some(&PlayModelValues {
            engaged: Some(GuideDirection::North),
            ..v
        }))
        .unwrap();
        assert_eq!(north.gear, "North");
        assert!(dec_backlash_state(None).is_none());
    }

    #[test]
    fn states_map_by_name() {
        for (e, h) in [
            (EngineState::Stopped, GuiderState::Stopped),
            (EngineState::Reacquiring, GuiderState::Reacquiring),
            (EngineState::Failed, GuiderState::Failed),
        ] {
            assert_eq!(state_of(e), h);
        }
    }
}
