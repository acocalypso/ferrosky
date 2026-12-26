// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Frame grading: absolute limits plus robust (median and MAD) tests against a comparable
//! population. Pure functions; the daemon runs them off the hot path.

use crate::ledger::{FrameMetrics, GoalProgress, Grade, GradeReason};
use crate::model::GradingRules;

/// MAD to standard deviation factor for normally distributed data.
const MAD_TO_SIGMA: f64 = 1.4826;

/// Median and median absolute deviation of a sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RobustStats {
    /// Median.
    pub median: f64,
    /// Median absolute deviation (unscaled).
    pub mad: f64,
    /// Number of values used.
    pub n: usize,
}

fn median_of(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        f64::midpoint(sorted[n / 2 - 1], sorted[n / 2])
    }
}

/// Median and MAD of the finite values; `None` when there are none.
#[must_use]
pub fn robust(values: impl Iterator<Item = f64>) -> Option<RobustStats> {
    let mut sorted: Vec<f64> = values.filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    let median = median_of(&sorted);
    let mut deviations: Vec<f64> = sorted.iter().map(|v| (v - median).abs()).collect();
    deviations.sort_by(f64::total_cmp);
    Some(RobustStats {
        median,
        mad: median_of(&deviations),
        n: sorted.len(),
    })
}

/// Which direction of a metric is better.
#[derive(Clone, Copy)]
enum Better {
    Higher,
    Lower,
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

/// Relative test of one metric; `true` when the frame passes or the test is skipped.
fn passes(
    rules: &GradingRules,
    value: Option<f64>,
    population: impl Iterator<Item = Option<f64>>,
    better: Better,
) -> bool {
    let Some(value) = finite(value) else {
        return true;
    };
    let Some(stats) = robust(population.filter_map(finite)) else {
        return true;
    };
    if stats.n < rules.min_samples as usize {
        return true;
    }
    let improved = match better {
        Better::Higher => value > stats.median,
        Better::Lower => value < stats.median,
    };
    if rules.accept_improvement && improved {
        return true;
    }
    (value - stats.median).abs() <= rules.sigma_k * MAD_TO_SIGMA * stats.mad
}

/// Grade one frame against the comparable `population` (accepted frames, newest last).
///
/// Never returns [`Grade::Pending`]: callers keep a frame pending themselves when grading is
/// delayed or fails. Absolute limits apply whatever the population size; relative tests need at
/// least `minSamples` comparable values per metric and skip missing metrics.
#[must_use]
pub fn grade(rules: &GradingRules, frame: &FrameMetrics, population: &[FrameMetrics]) -> Grade {
    if !rules.enabled {
        return Grade::Accepted;
    }
    let mut reasons = Vec::new();
    if let (Some(limit), Some(rms)) = (rules.max_guide_rms_arcsec, finite(frame.guide_rms_arcsec))
        && rms > limit
    {
        reasons.push(GradeReason::GuideRms);
    }
    let population = &population[population
        .len()
        .saturating_sub(rules.population_size as usize)..];
    let auto_hfr = matches!(
        (rules.auto_accept_hfr_px, finite(frame.hfr_px)),
        (Some(limit), Some(hfr)) if hfr <= limit
    );
    let tests = [
        (
            rules.metrics.star_count,
            frame.star_count,
            Better::Higher,
            GradeReason::StarCount,
            0,
        ),
        (
            rules.metrics.hfr && !auto_hfr,
            frame.hfr_px,
            Better::Lower,
            GradeReason::Hfr,
            1,
        ),
        (
            rules.metrics.fwhm,
            frame.fwhm_px,
            Better::Lower,
            GradeReason::Fwhm,
            2,
        ),
        (
            rules.metrics.eccentricity,
            frame.eccentricity,
            Better::Lower,
            GradeReason::Eccentricity,
            3,
        ),
    ];
    for (enabled, value, better, reason, which) in tests {
        if !enabled {
            continue;
        }
        let pick = |m: &FrameMetrics| match which {
            0 => m.star_count,
            1 => m.hfr_px,
            2 => m.fwhm_px,
            _ => m.eccentricity,
        };
        if !passes(rules, value, population.iter().map(pick), better) {
            reasons.push(reason);
        }
    }
    if reasons.is_empty() {
        Grade::Accepted
    } else {
        Grade::Rejected { reasons }
    }
}

/// Whether delayed grading may start for a goal: always without a delay, else once
/// `acquired / wanted` reaches `delayPercent`.
#[must_use]
pub fn release_delayed(rules: &GradingRules, progress: &GoalProgress) -> bool {
    if !rules.enabled || rules.delay_percent == 0 {
        return true;
    }
    u64::from(progress.acquired) * 100
        >= u64::from(progress.wanted) * u64::from(rules.delay_percent)
}

#[cfg(test)]
mod tests;
