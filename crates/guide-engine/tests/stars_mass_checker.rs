// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Stars/MassCheckerTests.cs

//! Port of `Stars/MassCheckerTests.cs`.

use ferrosky_guide_engine::stars::mass_checker::{MassChecker, MassLimits};

fn filled(mass: f64, n: i64, t0: i64, step: i64) -> MassChecker {
    let mut m = MassChecker::new();
    m.set_exposure(2000.0, false);
    for i in 0..n {
        m.append_data(mass, t0 + i * step);
    }
    m
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < f64::EPSILON
}

#[test]
fn needs_five_samples() {
    let mut m = filled(1000.0, 4, 0, 2000);
    assert!(!m.check_mass(10.0, 0.5).0);
    m.append_data(1000.0, 8000);
    assert!(m.check_mass(10.0, 0.5).0);
}

#[test]
fn rejects_drop_and_spike_accepts_moderate_change() {
    let mut m = filled(1000.0, 10, 0, 2000);
    let (rej, lim) = m.check_mass(1000.0, 0.5);
    assert!(!rej);
    assert!(close(lim.median, 1000.0));
    assert!(close(lim.high, 1500.0));
    assert!(close(lim.spike, 2000.0));
    assert!(!m.check_mass(700.0, 0.5).0);
    assert!(m.check_mass(400.0, 0.5).0, "below low water mark * 0.5");
    assert!(m.check_mass(1600.0, 0.5).0, "above high water mark * 1.5");
}

#[test]
fn old_samples_leave_the_window() {
    let mut m = filled(1000.0, 10, 0, 1000);
    assert_eq!(m.count(), 10);
    // 45 s window (2 x 22.5 s): at t = 60 s everything before 15 s is dropped
    m.append_data(1000.0, 60000);
    assert_eq!(m.count(), 1);
}

#[test]
fn exposure_change_resets_unless_auto_exposure() {
    let mut m = filled(1000.0, 10, 0, 2000);
    m.set_exposure(3000.0, false);
    assert_eq!(m.count(), 0);

    let mut a = MassChecker::new();
    a.set_exposure(1000.0, true);
    for i in 0..10 {
        a.append_data(1000.0, i * 1000);
    }
    a.set_exposure(2000.0, true);
    assert_eq!(a.count(), 10);
    // normalised by exposure: 2000 at 2 s equals 1000 at 1 s
    assert!(!a.check_mass(2000.0, 0.5).0);
    let (rej, lim) = a.check_mass(500.0, 0.5);
    assert!(rej);
    assert!(
        close(lim.median, 2000.0),
        "limits are converted back to mass units when rejecting"
    );
}

#[test]
fn low_water_mark_follows_median_upwards() {
    let mut m = filled(400.0, 10, 0, 2000);
    let _ = m.check_mass(400.0, 0.5);
    for i in 0..40 {
        m.append_data(1000.0, 20000 + i * 2000);
    }
    let mut lim = MassLimits::default();
    for _ in 0..30 {
        lim = m.check_mass(1000.0, 0.5).1;
    }
    assert!(
        lim.low > 0.5 * 400.0 * 1.5,
        "low water mark drifts 5 % per check towards the median"
    );
}
