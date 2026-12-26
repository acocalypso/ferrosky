// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/GuidingCoach.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachReportBuilder.cs

//! Builds the report card: guided RMS, quadrature error budget, grade and ranked actions (PINS
//! docs/COACH.md §3).

use std::cmp::Ordering;

use jiff::SignedDuration;
use jiff::tz::TimeZone;

use super::camera_check;
use super::findings;
use super::models::{
    CoachCameraCheck, CoachDrift, CoachFinding, CoachReport, CoachResponse, CoachTrial,
    coach_codes, coach_grades, coach_guided_sources, coach_severities, coach_step_names,
    coach_trial_states,
};
use super::settings_map::{self, coach_setting_names, round_digits};
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::algorithms::play_model_backlash::PlayModelBacklash;
use crate::core::clock::Time;
use crate::core::param_value::{ParamMap, ParamValue};

/// Suggested compensation for measured Dec backlash, with explanatory finding parameters.
///
/// `fits` means Dec guide mode is Auto and no drift-mode action is already proposed.
#[must_use]
pub fn backlash_suggestion(
    backlash_ms: f64,
    large_move_backlash_ms: Option<f64>,
    fits: bool,
    dec_algorithm: GuideAlgorithmKind,
    parameters: &mut ParamMap,
) -> Vec<(&'static str, String)> {
    if !fits || backlash_ms < 100.0 {
        return Vec::new();
    }

    let reason = if large_move_backlash_ms.is_some_and(|ms| ms >= 1.5 * backlash_ms) {
        Some("soft")
    } else {
        (backlash_ms >= 1000.0).then_some("large")
    };
    let mut changes = vec![(coach_setting_names::BACKLASH_COMPENSATION, "true".into())];
    let mut pulse_ms = backlash_ms;
    if let Some(reason) = reason {
        parameters.insert("playReason".into(), reason.into());
        if dec_algorithm == GuideAlgorithmKind::Predictive {
            parameters.insert("playModel".into(), true.into());
            changes.push((coach_setting_names::BACKLASH_MODEL, "PlayModel".into()));
            pulse_ms = pulse_ms.min(f64::from(PlayModelBacklash::MAX_COMPENSATION_MS));
        } else {
            parameters.insert("playModelNeedsPredictive".into(), true.into());
        }
    }
    if changes.len() == 1 && backlash_ms > 3000.0 {
        return Vec::new();
    }
    changes.push((
        coach_setting_names::BACKLASH_PULSE_MS,
        settings_map::format((pulse_ms / 10.0).floor() * 10.0),
    ));
    changes
}

/// Inputs of the report card.
#[derive(Debug, Clone, PartialEq)]
pub struct CoachReportInput {
    /// Report id (C# `required`).
    pub id: String,
    /// When it was made.
    pub timestamp: Time,
    /// Profile name.
    pub profile_name: Option<String>,
    /// Guide camera name.
    pub camera_name: Option<String>,
    /// Guide focal length, mm.
    pub focal_length_mm: Option<f64>,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Imaging scale, arcsec/px.
    pub imaging_scale: Option<f64>,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
    /// Pier side.
    pub pier_side: Option<String>,
    /// Steps that ran.
    pub steps_done: Vec<String>,
    /// Findings of the steps.
    pub findings: Vec<CoachFinding>,
    /// Camera check.
    pub camera: Option<CoachCameraCheck>,
    /// Drift measurement.
    pub drift: Option<CoachDrift>,
    /// Semi-amplitude of the RA worm curve the Predictive algorithm learned (arcsec on the sky),
    /// `None` without one.
    pub learned_periodic_error_arcsec: Option<f64>,
    /// Mount response.
    pub response: Option<CoachResponse>,
    /// Trials.
    pub trials: Vec<CoachTrial>,
    /// Guiding statistics window before the session (fallback for the guided RMS): total, RA,
    /// Dec arcsec.
    pub window_rms: Option<(f64, f64, f64)>,
}

impl Default for CoachReportInput {
    fn default() -> Self {
        Self {
            id: String::new(),
            timestamp: Time::UNIX_EPOCH,
            profile_name: None,
            camera_name: None,
            focal_length_mm: None,
            pixel_scale: 0.0,
            imaging_scale: None,
            declination_deg: None,
            pier_side: None,
            steps_done: Vec::new(),
            findings: Vec::new(),
            camera: None,
            drift: None,
            learned_periodic_error_arcsec: None,
            response: None,
            trials: Vec::new(),
            window_rms: None,
        }
    }
}

/// Ratio below which the grade is excellent.
pub const EXCELLENT_BELOW: f64 = 0.5;
/// Ratio below which the grade is good.
pub const GOOD_BELOW: f64 = 0.75;
/// Ratio below which the grade is fair.
pub const FAIR_BELOW: f64 = 1.0;

/// Grade of a guided RMS: relative to the imaging scale when known, else the RMS in arcsec with
/// the same thresholds.
#[must_use]
pub fn grade(
    guided_arcsec: Option<f64>,
    imaging_scale: Option<f64>,
) -> (&'static str, Option<f64>) {
    let Some(g) = guided_arcsec.filter(|g| g.is_finite()) else {
        return (coach_grades::UNKNOWN, None);
    };

    let ratio = match imaging_scale {
        Some(s) if s > 0.0 => g / s,
        _ => g,
    };
    let grade = if ratio < EXCELLENT_BELOW {
        coach_grades::EXCELLENT
    } else if ratio < GOOD_BELOW {
        coach_grades::GOOD
    } else if ratio < FAIR_BELOW {
        coach_grades::FAIR
    } else {
        coach_grades::POOR
    };
    (grade, Some(round_digits(ratio, 3)))
}

/// Observing night (noon to noon, local time) of a timestamp, yyyy-MM-dd.
#[must_use]
pub fn night(t: Time) -> String {
    night_in(t, &TimeZone::system())
}

/// [`night`] in a given time zone (C# `ToLocalTime().AddHours(-12)`: the offset at `t` is kept).
#[must_use]
pub fn night_in(t: Time, tz: &TimeZone) -> String {
    let offset = tz.to_offset(t);
    let shifted = t.checked_sub(SignedDuration::from_hours(12)).unwrap_or(t);
    shifted
        .to_zoned_datetime(TimeZone::fixed(offset))
        .strftime("%Y-%m-%d")
        .to_string()
}

/// Builds the report and the report findings (returned separately and included in
/// [`CoachReport::findings`]).
#[must_use]
#[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
pub fn build(input: &CoachReportInput) -> (CoachReport, Vec<CoachFinding>) {
    let ts = input.timestamp;

    // guided RMS: the winning trial (the current settings unless an alternative was
    // significantly better), else the best completed trial, else the guiding window before the
    // session
    let completed: Vec<&CoachTrial> = input
        .trials
        .iter()
        .filter(|t| t.state == coach_trial_states::DONE && t.rms_total_arcsec.is_some())
        .collect();
    let best_trial = completed.iter().copied().find(|t| t.is_winner).or_else(|| {
        let mut best: Option<&CoachTrial> = None;
        for t in completed.iter().copied() {
            if best.is_none_or(|b| {
                t.rms_total_arcsec.partial_cmp(&b.rms_total_arcsec) == Some(Ordering::Less)
            }) {
                best = Some(t);
            }
        }
        best
    });
    let (guided, guided_ra, guided_dec, source) = if let Some(b) = best_trial {
        (
            b.rms_total_arcsec,
            b.rms_ra_arcsec,
            b.rms_dec_arcsec,
            coach_guided_sources::TRIALS,
        )
    } else if let Some((total, ra, dec)) = input.window_rms {
        (
            Some(total),
            Some(ra),
            Some(dec),
            coach_guided_sources::WINDOW,
        )
    } else {
        (None, None, None, coach_guided_sources::NONE)
    };

    let seeing = input.drift.as_ref().and_then(|d| d.seeing_total_arcsec);
    let rec = input.camera.as_ref().and_then(|c| c.recommended.as_ref());
    let noise =
        rec.and_then(|r| camera_check::centroid_noise_arcsec(r.hfd, r.snr, input.pixel_scale));
    let mount = match guided {
        Some(g) if seeing.is_some() || noise.is_some() => {
            Some((g * g - sq(seeing) - sq(noise)).max(0.0).sqrt())
        }
        _ => None,
    };

    let mut report_findings = Vec::new();
    if let Some(gg) = guided
        && gg > 0.0
    {
        if let Some(s) = seeing
            && s * s >= 0.5 * gg * gg
        {
            report_findings.push(findings::create(
                coach_codes::REPORT_SEEING_LIMITED,
                coach_step_names::REPORT,
                coach_severities::GOOD,
                ts,
                Some(params(&[("seeingArcsec", r(s)), ("guidedArcsec", r(gg))])),
                None,
                None,
                None,
                None,
            ));
        } else if let Some(m) = mount
            && m * m >= 0.5 * gg * gg
        {
            // about half of the mount part is typically recoverable by fixing the mount findings
            let impact = 0.5 * (gg - (gg * gg - m * m).max(0.0).sqrt());
            report_findings.push(findings::create(
                coach_codes::REPORT_MOUNT_LIMITED,
                coach_step_names::REPORT,
                coach_severities::WARNING,
                ts,
                Some(params(&[("mountArcsec", r(m)), ("guidedArcsec", r(gg))])),
                Some(impact),
                None,
                None,
                None,
            ));
        }
    }

    if !input.imaging_scale.is_some_and(|s| s > 0.0) {
        report_findings.push(findings::create(
            coach_codes::REPORT_NO_IMAGING_SCALE,
            coach_step_names::REPORT,
            coach_severities::INFO,
            ts,
            None,
            None,
            None,
            None,
            None,
        ));
    }

    let all_findings: Vec<CoachFinding> = input
        .findings
        .iter()
        .map(|f| {
            if f.impact_arcsec.is_none() {
                with_estimated_impact(f, guided_ra, guided_dec)
            } else {
                f.clone()
            }
        })
        .chain(report_findings.iter().cloned())
        .collect();
    let mut ranked: Vec<&CoachFinding> = all_findings
        .iter()
        .filter(|f| {
            f.severity == coach_severities::WARNING || f.severity == coach_severities::PROBLEM
        })
        .collect();
    ranked.sort_by(|a, b| {
        let ia = a.impact_arcsec.unwrap_or(-1.0);
        let ib = b.impact_arcsec.unwrap_or(-1.0);
        ib.partial_cmp(&ia)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    let actions: Vec<String> = ranked.iter().map(|f| f.id.clone()).collect();
    let (grade, ratio) = grade(guided, input.imaging_scale);

    let report = CoachReport {
        id: input.id.clone(),
        timestamp: ts,
        night: night(input.timestamp),
        profile_name: input.profile_name.clone(),
        camera_name: input.camera_name.clone(),
        focal_length_mm: input.focal_length_mm,
        pixel_scale: input.pixel_scale,
        imaging_scale: input.imaging_scale,
        declination_deg: input.declination_deg,
        pier_side: input.pier_side.clone(),
        steps: input.steps_done.clone(),
        guided_rms_arcsec: ro(guided),
        guided_rms_ra_arcsec: ro(guided_ra),
        guided_rms_dec_arcsec: ro(guided_dec),
        guided_source: source.to_owned(),
        seeing_arcsec: ro(seeing),
        centroid_noise_arcsec: ro(noise),
        mount_arcsec: ro(mount),
        backlash_arcsec: input.response.as_ref().and_then(|x| x.backlash_arcsec),
        polar_alignment_error_arcmin: input
            .drift
            .as_ref()
            .and_then(|d| d.polar_alignment_error_arcmin),
        periodic_error_amplitude_arcsec: input.learned_periodic_error_arcsec.or_else(|| {
            input
                .drift
                .as_ref()
                .and_then(|d| d.periodic_error_amplitude_arcsec)
        }),
        grade: grade.to_owned(),
        grade_ratio: ratio,
        actions,
        findings: all_findings,
        camera: input.camera.clone(),
        drift: input.drift.clone(),
        response: input.response.clone(),
        trials: input.trials.clone(),
    };
    (report, report_findings)
}

/// Impact estimates that need the guided RMS (rate mismatch, asymmetry): the axis RMS share
/// attributable to it.
fn with_estimated_impact(
    f: &CoachFinding,
    guided_ra: Option<f64>,
    guided_dec: Option<f64>,
) -> CoachFinding {
    if f.code != coach_codes::RESPONSE_RATE_MISMATCH && f.code != coach_codes::RESPONSE_ASYMMETRY {
        return f.clone();
    }
    let Some(ParamValue::Double(ratio)) = f.parameters.get("ratio") else {
        return f.clone();
    };

    let axis_rms = if f.parameters.get("axis").and_then(ParamValue::as_str) == Some("Dec") {
        guided_dec
    } else {
        guided_ra
    };
    let Some(rms) = axis_rms else {
        return f.clone();
    };

    let factor = if f.code == coach_codes::RESPONSE_RATE_MISMATCH {
        (1.0 - ratio).abs()
    } else {
        (1.0 - ratio).abs() / 2.0
    };
    let mut g = f.clone();
    g.impact_arcsec = Some(round_digits(rms.min(rms * factor), 3));
    g
}

fn sq(v: Option<f64>) -> f64 {
    v.map_or(0.0, |d| d * d)
}

/// C# `R(double)`: rounded to 3 digits (the value is finite here).
fn r(v: f64) -> ParamValue {
    ParamValue::from(ro(Some(v)))
}

fn ro(v: Option<f64>) -> Option<f64> {
    v.filter(|d| d.is_finite()).map(|d| round_digits(d, 3))
}

fn params(p: &[(&str, ParamValue)]) -> ParamMap {
    p.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}
