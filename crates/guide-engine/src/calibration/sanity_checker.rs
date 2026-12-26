// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationSanityChecker.cs (PHD2 src/scope.cpp a6c02722)

//! Port of `Calibration/CalibrationSanityChecker.cs` (PHD2 `SanityCheckCalibration`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::adjuster::DEC_COMP_LIMIT;
use super::calibration_data::CalibrationData;
use super::mount_transform::MountTransform;

/// Calibration sanity issue types (PHD2 `CalibrationIssueType`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub enum CalibrationIssueType {
    /// No issue.
    #[default]
    None,
    /// Too few RA or Dec steps (`CI_Steps`).
    Steps,
    /// RA/Dec axes not orthogonal (`CI_Angle`).
    Angle,
    /// Different from the previous calibration (`CI_Different`).
    Different,
    /// RA/Dec rate ratio inconsistent with cos(dec) (`CI_Rates`).
    Rates,
}

/// A calibration sanity issue. These are advisory warnings the user may override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalibrationIssue {
    /// Issue type.
    pub issue_type: CalibrationIssueType,
    /// Stable error code.
    pub code: String,
    /// PHD2 alert text.
    pub message: String,
    /// PHD2 detail text with the measured values.
    pub detail: String,
}

/// Result of a sanity check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationSanityResult {
    /// All detected issues, in PHD2 priority order (Steps, Angle, Rates, Different).
    pub issues: Vec<CalibrationIssue>,
    /// The single issue PHD2 would flag (first in priority order), or `None`.
    pub reported_issue: Option<CalibrationIssue>,
    /// False when there is no issue or the reported issue type is suppressed by the user.
    pub should_alert: bool,
}

impl CalibrationSanityResult {
    /// No issue was found.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.reported_issue.is_none()
    }

    /// Type of the reported issue, [`CalibrationIssueType::None`] when there is none.
    #[must_use]
    pub fn reported_type(&self) -> CalibrationIssueType {
        self.reported_issue
            .as_ref()
            .map_or(CalibrationIssueType::None, |i| i.issue_type)
    }
}

/// Fewest calibration steps without an advisory (`CAL_ALERT_MINSTEPS`).
pub const MIN_STEPS: i32 = 4;
/// Largest tolerated non-orthogonality, degrees (`CAL_ALERT_ORTHOGONALITY_TOLERANCE`).
pub const ORTHOGONALITY_TOLERANCE_DEG: f64 = 12.5;
/// Largest tolerated relative Dec rate change (`CAL_ALERT_DECRATE_DIFFERENCE`).
pub const DEC_RATE_DIFFERENCE: f64 = 0.20;
/// Largest tolerated deviation of the RA/Dec rate ratio (`CAL_ALERT_AXISRATES_TOLERANCE`).
pub const AXIS_RATES_TOLERANCE: f64 = 0.20;

/// Port of `Scope::SanityCheckCalibration`: checks a just-completed calibration.
///
/// `new_cal` carries the step counts, guide rates and pixel scale; `previous_cal` is the previous
/// calibration, if any. `dec_compensation_enabled` is PHD2 `DecCompensationEnabled` (the rate
/// ratio check is skipped when off); `suppressed` the issue types the user chose not to be
/// alerted about.
#[must_use]
pub fn check(
    new_cal: &CalibrationData,
    previous_cal: Option<&CalibrationData>,
    dec_compensation_enabled: bool,
    suppressed: Option<&BTreeSet<CalibrationIssueType>>,
) -> CalibrationSanityResult {
    let mut issues: Vec<CalibrationIssue> = Vec::new();
    let x_steps = new_cal.ra_step_count;
    let y_steps = new_cal.dec_step_count;

    // Too few steps (Dec guiding might be disabled)
    if x_steps < MIN_STEPS || (y_steps < MIN_STEPS && y_steps > 0) {
        issues.push(CalibrationIssue {
            issue_type: CalibrationIssueType::Steps,
            code: "CAL_FEW_STEPS".to_string(),
            message: "Advisory: Calibration completed but few guide steps were used, so accuracy is questionable".to_string(),
            detail: format!(
                "Actual RA calibration steps = {x_steps}, Dec calibration steps = {y_steps}"
            ),
        });
    }

    // Non-orthogonal RA/Dec axes: delta from the nearest multiple of 90 degrees
    let non_ortho = MountTransform::orthogonality_error_degrees(new_cal.x_angle, new_cal.y_angle);
    if non_ortho > ORTHOGONALITY_TOLERANCE_DEG {
        issues.push(CalibrationIssue {
            issue_type: CalibrationIssueType::Angle,
            code: "CAL_NON_ORTHOGONAL".to_string(),
            message: "Advisory: Calibration completed but RA/Dec axis angles are questionable and guiding may be impaired".to_string(),
            detail: format!("Non-orthogonality = {non_ortho:.3}"),
        });
    }

    // RA/Dec rates should be related by cos(dec) but don't check if Dec is too high or Dec
    // guiding is disabled.
    if let Some(dec) = new_cal.declination
        && new_cal.has_dec_calibration()
        && dec.abs() <= DEC_COMP_LIMIT
        && dec_compensation_enabled
    {
        let expected_ratio = dec.cos();

        // Deviation from PHD2: PHD2 only tests raGuideSpeed > 0 and would use a bogus
        // negative ratio when only the Dec rate is unknown (-1); we fall back to 1.0 in that
        // case.
        let speed_ratio = match (new_cal.guide_rate_ra, new_cal.guide_rate_dec) {
            // mounts with different RA/Dec speeds
            (Some(ra), Some(dec_speed)) if ra > 0.0 => dec_speed / ra,
            _ => 1.0,
        };

        let actual_ratio = new_cal.x_rate * speed_ratio / new_cal.y_rate;
        if (expected_ratio - actual_ratio).abs() > AXIS_RATES_TOLERANCE {
            issues.push(CalibrationIssue {
                    issue_type: CalibrationIssueType::Rates,
                    code: "CAL_RATE_RATIO".to_string(),
                    message: "Advisory: Calibration completed but RA and Dec rates vary by an unexpected amount (often caused by large Dec backlash)".to_string(),
                    detail: format!(
                        "Expected ratio at dec={:.1} is {:.3}, actual is {:.3}",
                        MountTransform::degrees(dec),
                        expected_ratio,
                        actual_ratio
                    ),
                });
        }
    }

    // Finally check for a significantly different result but ignore differences if the
    // configuration looks quite different.
    if let Some(old_cal) = previous_cal.filter(|c| c.is_valid())
        && (old_cal.pixel_scale - new_cal.pixel_scale).abs() < 0.1
        && MountTransform::degrees(old_cal.x_angle - new_cal.x_angle).abs() < 5.0
        && new_cal.has_dec_calibration()
        && old_cal.has_dec_calibration()
    {
        let new_dec_rate = new_cal.y_rate;
        if new_dec_rate != 0.0 && (1.0 - old_cal.y_rate / new_dec_rate).abs() > DEC_RATE_DIFFERENCE
        {
            issues.push(CalibrationIssue {
                    issue_type: CalibrationIssueType::Different,
                    code: "CAL_DIFFERENT".to_string(),
                    message: "Advisory: This calibration is substantially different from the previous one - have you changed configurations?".to_string(),
                    detail: format!(
                        "Current/previous Dec rate ratio is {:.3}",
                        old_cal.y_rate / new_dec_rate
                    ),
                });
        }
    }

    // PHD2 evaluates in this order and only flags the first issue: Steps (skips the rest), Angle,
    // Rates, then Different only when nothing else was found.
    let find = |t: CalibrationIssueType| issues.iter().find(|i| i.issue_type == t).cloned();
    let reported = find(CalibrationIssueType::Steps)
        .or_else(|| find(CalibrationIssueType::Angle))
        .or_else(|| find(CalibrationIssueType::Rates))
        .or_else(|| find(CalibrationIssueType::Different));

    let mut ordered = issues.clone();
    ordered.sort_by_key(|i| priority(i.issue_type)); // stable, like LINQ OrderBy
    let alert = reported
        .as_ref()
        .is_some_and(|r| suppressed.is_none_or(|s| !s.contains(&r.issue_type)));
    CalibrationSanityResult {
        issues: ordered,
        reported_issue: reported,
        should_alert: alert,
    }
}

fn priority(t: CalibrationIssueType) -> i32 {
    match t {
        CalibrationIssueType::Steps => 0,
        CalibrationIssueType::Angle => 1,
        CalibrationIssueType::Rates => 2,
        _ => 3,
    }
}
