// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use uuid::Uuid;

use super::*;

fn rules() -> GradingRules {
    GradingRules {
        enabled: true,
        ..GradingRules::default()
    }
}

fn hfr(value: f64) -> FrameMetrics {
    FrameMetrics {
        hfr_px: Some(value),
        ..FrameMetrics::default()
    }
}

fn population(values: &[f64]) -> Vec<FrameMetrics> {
    values.iter().copied().map(hfr).collect()
}

const STEADY: [f64; 9] = [2.0, 2.1, 1.9, 2.05, 1.95, 2.0, 2.1, 1.9, 2.0];

#[test]
fn disabled_accepts_everything() {
    let off = GradingRules::default();
    let bad = FrameMetrics {
        guide_rms_arcsec: Some(99.0),
        hfr_px: Some(50.0),
        ..FrameMetrics::default()
    };
    assert_eq!(grade(&off, &bad, &population(&STEADY)), Grade::Accepted);
}

#[test]
fn rms_limit_rejects() {
    let mut r = rules();
    r.max_guide_rms_arcsec = Some(1.5);
    let frame = FrameMetrics {
        guide_rms_arcsec: Some(2.0),
        ..FrameMetrics::default()
    };
    assert_eq!(
        grade(&r, &frame, &[]),
        Grade::Rejected {
            reasons: vec![GradeReason::GuideRms]
        }
    );
    let fine = FrameMetrics {
        guide_rms_arcsec: Some(1.0),
        ..FrameMetrics::default()
    };
    assert_eq!(grade(&r, &fine, &[]), Grade::Accepted);
}

#[test]
fn below_min_samples_accepts() {
    let r = rules();
    assert_eq!(
        grade(&r, &hfr(9.0), &population(&[2.0, 2.1, 1.9, 2.0])),
        Grade::Accepted
    );
}

#[test]
fn median_mad_window_uses_sigma_k() {
    let mut r = rules();
    r.sigma_k = 3.0;
    let stats = robust(STEADY.iter().copied()).unwrap();
    let edge = stats.median + 3.0 * 1.4826 * stats.mad;
    assert_eq!(
        grade(&r, &hfr(edge - 1e-6), &population(&STEADY)),
        Grade::Accepted
    );
    assert_eq!(
        grade(&r, &hfr(edge + 0.01), &population(&STEADY)),
        Grade::Rejected {
            reasons: vec![GradeReason::Hfr]
        }
    );
    // A tighter k rejects a value the wider window accepted.
    r.sigma_k = 1.0;
    assert!(matches!(
        grade(&r, &hfr(edge - 0.01), &population(&STEADY)),
        Grade::Rejected { .. }
    ));
}

#[test]
fn outlier_does_not_shift_the_median() {
    let mut values = STEADY.to_vec();
    values.push(20.0);
    let stats = robust(values.into_iter()).unwrap();
    assert!((stats.median - 2.0).abs() < 0.06);
    assert!(stats.mad < 0.1);
    let mut r = rules();
    r.accept_improvement = false;
    let mut pop = population(&STEADY);
    pop.push(hfr(20.0));
    assert!(matches!(grade(&r, &hfr(5.0), &pop), Grade::Rejected { .. }));
}

#[test]
fn improvement_is_accepted() {
    let mut r = rules();
    r.metrics.star_count = false;
    // Far below the median HFR is an improvement.
    assert_eq!(grade(&r, &hfr(0.5), &population(&STEADY)), Grade::Accepted);
    r.accept_improvement = false;
    assert!(matches!(
        grade(&r, &hfr(0.5), &population(&STEADY)),
        Grade::Rejected { .. }
    ));
    // More stars than the median is an improvement, fewer is not.
    let stars = |v: f64| FrameMetrics {
        star_count: Some(v),
        ..FrameMetrics::default()
    };
    let pop: Vec<_> = [100.0, 102.0, 98.0, 101.0, 99.0, 100.0]
        .into_iter()
        .map(stars)
        .collect();
    let mut r = rules();
    assert_eq!(grade(&r, &stars(300.0), &pop), Grade::Accepted);
    assert_eq!(
        grade(&r, &stars(10.0), &pop),
        Grade::Rejected {
            reasons: vec![GradeReason::StarCount]
        }
    );
    r.metrics.star_count = false;
    assert_eq!(grade(&r, &stars(10.0), &pop), Grade::Accepted);
}

#[test]
fn auto_accept_hfr_overrides() {
    let mut r = rules();
    r.accept_improvement = false;
    r.auto_accept_hfr_px = Some(2.5);
    assert_eq!(grade(&r, &hfr(2.4), &population(&STEADY)), Grade::Accepted);
    assert!(matches!(
        grade(&r, &hfr(2.6), &population(&STEADY)),
        Grade::Rejected { .. }
    ));
}

#[test]
fn missing_metric_is_skipped() {
    let mut r = rules();
    r.metrics.fwhm = true;
    r.metrics.eccentricity = true;
    // Frame has no HFR, star count, FWHM or eccentricity at all.
    assert_eq!(
        grade(&r, &FrameMetrics::default(), &population(&STEADY)),
        Grade::Accepted
    );
    // Population without the metric also skips it.
    assert_eq!(
        grade(&r, &hfr(9.0), &[FrameMetrics::default(); 8]),
        Grade::Accepted
    );
    // Non-finite values count as missing.
    assert_eq!(
        grade(&r, &hfr(f64::NAN), &population(&STEADY)),
        Grade::Accepted
    );
}

#[test]
fn zero_mad_accepts_equal_values() {
    let mut r = rules();
    r.accept_improvement = false;
    let flat = population(&[2.0; 8]);
    assert_eq!(robust([2.0; 8].into_iter()).unwrap().mad, 0.0);
    assert_eq!(grade(&r, &hfr(2.0), &flat), Grade::Accepted);
    assert!(matches!(
        grade(&r, &hfr(2.1), &flat),
        Grade::Rejected { .. }
    ));
}

#[test]
fn robust_handles_empty_and_even_samples() {
    assert!(robust(std::iter::empty()).is_none());
    assert!(robust([f64::NAN].into_iter()).is_none());
    let stats = robust([1.0, 2.0, 3.0, 4.0].into_iter()).unwrap();
    assert_eq!((stats.median, stats.n), (2.5, 4));
}

#[test]
fn delayed_grading_releases_at_threshold() {
    let mut r = rules();
    let mut progress = GoalProgress {
        goal_id: Uuid::new_v4(),
        wanted: 20,
        acquired: 9,
        accepted: 0,
        rejected: 0,
        pending: 9,
        complete: false,
    };
    assert!(release_delayed(&r, &progress));
    r.delay_percent = 50;
    assert!(!release_delayed(&r, &progress));
    progress.acquired = 10;
    assert!(release_delayed(&r, &progress));
}
