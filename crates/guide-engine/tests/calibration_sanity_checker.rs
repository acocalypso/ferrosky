// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Calibration/CalibrationSanityCheckerTests.cs

//! Port of `Calibration/CalibrationSanityCheckerTests.cs`.

#![allow(
    clippy::assert_is_empty,
    reason = "plain assert! on is_empty reads better in ported tests"
)]

use std::collections::BTreeSet;
use std::f64::consts::PI;

use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::calibration::sanity_checker::check;
use ferrosky_guide_engine::calibration::{CalibrationData, CalibrationIssueType};

fn good() -> CalibrationData {
    CalibrationData {
        x_angle: 0.3,
        y_angle: 0.3 + PI / 2.0,
        x_rate: 0.00375 * MountTransform::radians(30.0).cos(),
        y_rate: 0.00375,
        declination: Some(MountTransform::radians(30.0)),
        ra_step_count: 10,
        dec_step_count: 9,
        guide_rate_ra: Some(0.5),
        guide_rate_dec: Some(0.5),
        pixel_scale: 2.0,
        ..CalibrationData::default()
    }
}

fn run(
    cal: &CalibrationData,
    prev: Option<&CalibrationData>,
) -> ferrosky_guide_engine::calibration::sanity_checker::CalibrationSanityResult {
    check(cal, prev, true, None)
}

#[test]
fn good_calibration_passes() {
    let r = run(&good(), None);
    assert!(r.passed());
    assert!(r.issues.is_empty());
    assert!(!r.should_alert);
    assert_eq!(r.reported_type(), CalibrationIssueType::None);
}

#[test]
fn too_few_steps() {
    let c = CalibrationData {
        ra_step_count: 3,
        ..good()
    };
    assert_eq!(run(&c, None).reported_type(), CalibrationIssueType::Steps);
    let c = CalibrationData {
        dec_step_count: 2,
        ..good()
    };
    assert_eq!(run(&c, None).reported_type(), CalibrationIssueType::Steps);

    // Dec not calibrated (0 steps) is fine
    let c = CalibrationData {
        dec_step_count: 0,
        y_rate: 0.0,
        ..good()
    };
    assert!(run(&c, None).passed());
}

#[test]
fn non_orthogonal() {
    let c = CalibrationData {
        y_angle: 0.3 + MountTransform::radians(103.0),
        ..good()
    };
    let r = run(&c, None);
    assert_eq!(r.reported_type(), CalibrationIssueType::Angle);
    assert!(
        r.reported_issue
            .as_ref()
            .expect("issue")
            .detail
            .starts_with("Non-orthogonality = 13.0")
    );

    let c = CalibrationData {
        y_angle: 0.3 + MountTransform::radians(102.0),
        ..good()
    };
    assert!(run(&c, None).passed());

    // mirrored (-90) is orthogonal
    let c = CalibrationData {
        y_angle: 0.3 - PI / 2.0,
        ..good()
    };
    assert!(run(&c, None).passed());
}

#[test]
fn rate_ratio() {
    // expected cos(30) = 0.866; actual 0.6 -> issue
    let c = CalibrationData {
        x_rate: 0.00375 * 0.6,
        ..good()
    };
    assert_eq!(run(&c, None).reported_type(), CalibrationIssueType::Rates);

    // ratio corrected by guide speeds: Dec speed half of RA speed -> Dec rate is half
    let c = CalibrationData {
        y_rate: 0.00375 / 2.0,
        guide_rate_dec: Some(0.25),
        ..good()
    };
    assert!(run(&c, None).passed());

    // skipped when dec comp disabled, dec unknown or |dec| > 60
    let c = CalibrationData {
        x_rate: 0.001,
        ..good()
    };
    assert!(check(&c, None, false, None).passed());
    let c = CalibrationData {
        x_rate: 0.001,
        declination: None,
        ..good()
    };
    assert!(run(&c, None).passed());
    let c = CalibrationData {
        x_rate: 0.001,
        declination: Some(MountTransform::radians(61.0)),
        ..good()
    };
    assert!(run(&c, None).passed());
}

#[test]
fn different_from_previous() {
    let prev = CalibrationData {
        y_rate: 0.005,
        ..good()
    };
    assert_eq!(
        run(&good(), Some(&prev)).reported_type(),
        CalibrationIssueType::Different
    );

    // ignored when scale or angle differ
    let p = CalibrationData {
        pixel_scale: 3.0,
        ..prev.clone()
    };
    assert!(run(&good(), Some(&p)).passed());
    let p = CalibrationData {
        x_angle: 0.5,
        ..prev.clone()
    };
    assert!(run(&good(), Some(&p)).passed());
    let p = CalibrationData {
        y_rate: 0.0042,
        ..prev
    };
    assert!(run(&good(), Some(&p)).passed());
}

#[test]
fn first_issue_reported_but_all_exposed() {
    let bad = CalibrationData {
        ra_step_count: 2,
        y_angle: 0.3 + MountTransform::radians(120.0),
        x_rate: 0.001,
        ..good()
    };
    let prev = CalibrationData {
        y_rate: 0.01,
        ..good()
    };
    let r = run(&bad, Some(&prev));
    assert_eq!(r.reported_type(), CalibrationIssueType::Steps);
    let types: Vec<_> = r.issues.iter().map(|i| i.issue_type).collect();
    assert_eq!(
        types,
        vec![
            CalibrationIssueType::Steps,
            CalibrationIssueType::Angle,
            CalibrationIssueType::Rates,
            CalibrationIssueType::Different
        ]
    );
    assert!(r.should_alert);
    assert!(
        r.reported_issue
            .as_ref()
            .expect("issue")
            .message
            .contains("few guide steps")
    );
}

#[test]
fn rates_reported_before_different() {
    let c = CalibrationData {
        x_rate: 0.001,
        ..good()
    };
    let prev = CalibrationData {
        y_rate: 0.01,
        ..good()
    };
    assert_eq!(
        run(&c, Some(&prev)).reported_type(),
        CalibrationIssueType::Rates
    );
}

#[test]
fn suppressed_issue_does_not_alert() {
    let c = CalibrationData {
        ra_step_count: 2,
        ..good()
    };
    let suppressed: BTreeSet<_> = [CalibrationIssueType::Steps].into_iter().collect();
    let r = check(&c, None, true, Some(&suppressed));
    assert_eq!(r.reported_type(), CalibrationIssueType::Steps);
    assert!(!r.should_alert);
}
