// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PulseLimiterTests.cs

//! Port of `Algorithms/PulseLimiterTests.cs`.

use std::time::Duration;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::algorithms::pulse_limiter::{PulseLimitAlertKind, PulseLimiter};
use ferrosky_guide_engine::core::{GuideAxis, GuideDirection};

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().expect("valid timestamp")
}

fn at(secs: u64) -> Time {
    t0() + Duration::from_secs(secs)
}

#[test]
fn clamps_to_max_and_flags_limited() {
    let mut l = PulseLimiter::new();
    let r = l.limit(GuideDirection::West, 3000, t0(), true);
    assert_eq!(r.duration_ms, 2500);
    assert!(r.limited);
    assert!(!l.limit(GuideDirection::West, 2500, t0(), true).limited);
}

#[test]
fn alerts_on_sixth_consecutive_same_direction_clamp() {
    // PHD2: the first clamp only records the direction; the counter reaches 5 on the 6th clamp.
    let mut l = PulseLimiter::new();
    for i in 0..5 {
        assert!(
            l.limit(GuideDirection::East, 4000, at(i), true)
                .alert
                .is_none(),
            "clamp {}",
            i + 1
        );
    }
    let alert = l
        .limit(GuideDirection::East, 4000, at(5), true)
        .alert
        .expect("alert on the sixth clamp");
    assert_eq!(alert.axis, GuideAxis::Ra);
    assert_eq!(alert.kind, PulseLimitAlertKind::InsufficientCorrection);
    assert_eq!(alert.duration_ms, 2500);
}

#[test]
fn direction_change_or_unclamped_pulse_resets_counter() {
    let mut l = PulseLimiter::new();
    for _ in 0..4 {
        l.limit(GuideDirection::North, 4000, t0(), true);
    }
    assert_eq!(l.dec_limit_reached_count(), 3);
    l.limit(GuideDirection::South, 4000, t0(), true);
    assert_eq!(l.dec_limit_reached_count(), 0);
    l.limit(GuideDirection::South, 4000, t0(), true);
    assert_eq!(l.dec_limit_reached_count(), 1);
    l.limit(GuideDirection::South, 100, t0(), true);
    assert_eq!(l.dec_limit_reached_count(), 0);
}

#[test]
fn alert_is_throttled_to_30_seconds_across_axes() {
    let mut l = PulseLimiter::new();
    for _ in 0..5 {
        l.limit(GuideDirection::East, 4000, t0(), true);
        l.limit(GuideDirection::North, 4000, t0(), true);
    }

    assert!(
        l.limit(GuideDirection::East, 4000, t0(), true)
            .alert
            .is_some()
    );
    assert!(
        l.limit(GuideDirection::North, 4000, at(1), true)
            .alert
            .is_none(),
        "throttle is shared"
    );
    assert!(
        l.limit(GuideDirection::East, 4000, at(29), true)
            .alert
            .is_none()
    );
    assert!(
        l.limit(GuideDirection::North, 4000, at(30), true)
            .alert
            .is_some()
    );
}

#[test]
fn grace_period_suppresses_alerts_and_still_consumes_throttle() {
    let mut l = PulseLimiter::new();
    l.defer_alert_check(t0());
    for _ in 0..5 {
        l.limit(GuideDirection::West, 4000, t0(), true);
    }
    assert!(
        l.limit(GuideDirection::West, 4000, at(100), true)
            .alert
            .is_none(),
        "within 120 s grace"
    );
    assert!(
        l.limit(GuideDirection::West, 4000, at(121), true)
            .alert
            .is_none(),
        "throttled by the suppressed attempt at 100 s"
    );
    assert!(
        l.limit(GuideDirection::West, 4000, at(130), true)
            .alert
            .is_some()
    );
}

#[test]
fn alert_kind_depends_on_configured_maximum() {
    let mut low = PulseLimiter::new();
    assert!(!low.set_max_dec_duration(1000));
    for _ in 0..5 {
        low.limit(GuideDirection::South, 4000, t0(), true);
    }
    assert_eq!(
        low.limit(GuideDirection::South, 4000, t0(), true)
            .alert
            .map(|a| a.kind),
        Some(PulseLimitAlertKind::MaxDurationTooLow)
    );

    let mut max = PulseLimiter::new();
    max.set_max_ra_duration(8000);
    for _ in 0..5 {
        max.limit(GuideDirection::West, 9000, t0(), true);
    }
    assert_eq!(
        max.limit(GuideDirection::West, 9000, t0(), true)
            .alert
            .map(|a| a.kind),
        Some(PulseLimitAlertKind::AtAbsoluteMaximum)
    );
}

#[test]
fn setter_validation() {
    let mut l = PulseLimiter::new();
    assert!(l.set_max_ra_duration(-1));
    assert_eq!(l.max_ra_duration_ms(), 2500);
    assert!(l.set_max_ra_duration(10));
    assert_eq!(l.max_ra_duration_ms(), 50);
    assert!(l.set_max_ra_duration(9000));
    assert_eq!(l.max_ra_duration_ms(), 8000);
    assert!(!l.set_max_dec_duration(1200));
    assert_eq!(l.max_dec_duration_ms(), 1200);
}

#[test]
fn non_algorithm_moves_pass_through() {
    let mut l = PulseLimiter::new();
    let r = l.limit(GuideDirection::West, 6000, t0(), false);
    assert_eq!(r.duration_ms, 6000);
    assert!(!r.limited);
}
