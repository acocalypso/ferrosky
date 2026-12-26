// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/SimulatedMountTests.cs

//! Port of `Simulation/SimulatedMountTests.cs`.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::suboptimal_flops,
    reason = "faithful port of the C# tests: literal numeric conversions, exact comparisons, short names"
)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use ferrosky_guide_engine::core::{
    Clock, GuideDirection, MountState, PierSide, PulseError, PulseOutput, SystemClock,
};
use ferrosky_guide_engine::simulation::VirtualClock;
use ferrosky_guide_engine::simulation::config::{
    MountSimConfig, PeriodicErrorTerm, SkyOffset, WindGustConfig,
};
use ferrosky_guide_engine::simulation::simulated_mount::{
    SECONDS_PER_SIDEREAL_HOUR, SIDEREAL_ARCSEC_PER_SEC as SIDEREAL, SimulatedMount,
};
use support::sim_test_helpers::assert_approx;
use tokio_util::sync::CancellationToken;

fn create(config: MountSimConfig) -> (SimulatedMount, Arc<VirtualClock>) {
    let clock = Arc::new(VirtualClock::default());
    (SimulatedMount::new(config, clock.clone()), clock)
}

fn deg(d: f64) -> f64 {
    d * std::f64::consts::PI / 180.0
}

async fn pulse(m: &SimulatedMount, d: GuideDirection, ms: i32) {
    m.pulse(d, ms, &CancellationToken::new()).await.unwrap();
}

async fn ra_pulse_moves(dec: f64) {
    let (mount, clock) = create(MountSimConfig {
        declination_deg: dec,
        guide_rate_ra: 0.5,
        ..MountSimConfig::default()
    });

    pulse(&mount, GuideDirection::West, 1000).await;

    let expected = 0.5 * SIDEREAL * deg(dec).cos();
    assert_eq!(clock.elapsed_ms(), 1000);
    assert_approx(mount.get_pointing_error_now().ra, -expected, 1e-9);
    assert_eq!(mount.get_pointing_error_now().dec, 0.0);

    pulse(&mount, GuideDirection::East, 2000).await;
    assert_approx(mount.get_pointing_error_now().ra, expected, 1e-9);
}

#[tokio::test]
async fn ra_pulse_moves_pointing_by_rate_times_cosdec_times_duration_0() {
    ra_pulse_moves(0.0).await;
}

#[tokio::test]
async fn ra_pulse_moves_pointing_by_rate_times_cosdec_times_duration_60() {
    ra_pulse_moves(60.0).await;
}

#[tokio::test]
async fn dec_pulse_is_not_scaled_by_cosdec_and_is_linear_during_the_pulse() {
    let (mount, _) = create(MountSimConfig {
        declination_deg: 70.0,
        guide_rate_dec: 1.0,
        ..MountSimConfig::default()
    });

    pulse(&mount, GuideDirection::North, 400).await;

    assert_approx(mount.get_pointing_error(0.4).dec, 0.4 * SIDEREAL, 1e-9);
    assert_approx(mount.get_pointing_error(0.1).dec, 0.1 * SIDEREAL, 1e-9);
}

#[tokio::test]
async fn dec_backlash_takes_up_dead_band_on_reversal() {
    let (mount, _) = create(MountSimConfig {
        dec_backlash_arcsec: 10.0,
        guide_rate_dec: 0.5,
        ..MountSimConfig::default()
    });
    let step = 0.5 * SIDEREAL; // 7.52" per 1000 ms

    pulse(&mount, GuideDirection::North, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, 0.0, 1e-9); // the first 10" only take up the gear play

    pulse(&mount, GuideDirection::North, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, 2.0 * step - 10.0, 1e-9);

    pulse(&mount, GuideDirection::North, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, 3.0 * step - 10.0, 1e-9); // no backlash while continuing

    let before = mount.get_pointing_error_now().dec;
    pulse(&mount, GuideDirection::South, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, before, 1e-9); // reversal eats the dead band again
    assert_approx(mount.dec_backlash_play(), 10.0 - step, 1e-9);
}

#[tokio::test]
async fn ra_stiction_swallows_start_of_each_pulse() {
    let (mount, _) = create(MountSimConfig {
        ra_stiction_ms: 200.0,
        declination_deg: 0.0,
        ..MountSimConfig::default()
    });

    pulse(&mount, GuideDirection::East, 500).await;
    pulse(&mount, GuideDirection::East, 150).await;

    assert_approx(
        mount.get_pointing_error_now().ra,
        0.5 * SIDEREAL * 0.3,
        1e-9,
    );
}

#[tokio::test]
async fn not_responding_mount_ignores_pulses_but_time_passes() {
    let (mount, clock) = create(MountSimConfig::default());
    mount.set_not_responding(true);

    pulse(&mount, GuideDirection::North, 800).await;

    assert_eq!(clock.elapsed_ms(), 800);
    assert_eq!(mount.get_pointing_error_now(), SkyOffset::ZERO);
    assert_eq!(mount.pulse_count(), 1);
}

#[tokio::test]
async fn dec_direction_reverses_on_west_pier_and_with_invert_fault() {
    let (mount, _) = create(MountSimConfig {
        pier_side: PierSide::West,
        guide_rate_dec: 1.0,
        ..MountSimConfig::default()
    });
    pulse(&mount, GuideDirection::North, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, -SIDEREAL, 1e-9);

    mount.set_invert_dec_pulses(true);
    pulse(&mount, GuideDirection::North, 1000).await;
    assert_approx(mount.get_pointing_error_now().dec, 0.0, 1e-9);
}

#[test]
fn periodic_error_amplitude_is_recovered_from_truth() {
    let (mount, _) = create(MountSimConfig {
        declination_deg: 30.0,
        periodic_error: vec![
            PeriodicErrorTerm::new(8.0, 480.0, 0.3),
            PeriodicErrorTerm::new(2.0, 240.0, 1.1),
        ],
        ..MountSimConfig::default()
    });

    // Least-squares fit of the fundamental over two worm periods.
    let (mut sc, mut ss) = (0.0, 0.0);
    let mut n = 0;
    let mut t = 0.0;
    while t < 960.0 {
        let e = mount.get_pointing_error(t).ra;
        sc += e * (2.0 * std::f64::consts::PI * t / 480.0).cos();
        ss += e * (2.0 * std::f64::consts::PI * t / 480.0).sin();
        t += 0.5;
        n += 1;
    }

    let amplitude = 2.0 * (sc * sc + ss * ss).sqrt() / f64::from(n);
    assert_approx(amplitude, 8.0 * (std::f64::consts::PI / 6.0).cos(), 0.01);
}

#[test]
fn a_periodic_error_term_without_change_is_the_plain_sine() {
    let (mount, _) = create(MountSimConfig {
        declination_deg: 0.0,
        periodic_error: vec![PeriodicErrorTerm::new(8.0, 480.0, 0.3)],
        ..MountSimConfig::default()
    });
    let mut t = 0.0;
    while t < 2000.0 {
        assert_eq!(
            mount.periodic_error_at(t),
            8.0 * (2.0 * std::f64::consts::PI * t / 480.0 + 0.3).sin()
        );
        t += 13.7;
    }
}

fn standard_deviation(values: &[f64]) -> f64 {
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    (values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64).sqrt()
}

#[test]
fn the_amplitude_and_phase_of_a_term_change_slowly_within_their_bounds_and_repeat_with_the_seed() {
    let term = PeriodicErrorTerm {
        amplitude_change: 0.3,
        amplitude_change_sec: 2000.0,
        phase_change_rad: 0.5,
        phase_change_sec: 3000.0,
        ..PeriodicErrorTerm::new(10.0, 100.0, 0.0)
    };
    let config = MountSimConfig {
        declination_deg: 0.0,
        periodic_error: vec![term],
        seed: 3,
        ..MountSimConfig::default()
    };
    let (mount, _) = create(config.clone());
    let (same, _) = create(config.clone());
    let (other, _) = create(MountSimConfig { seed: 4, ..config });

    // amplitude and phase of each 100 s cycle by a least-squares fit
    let mut amplitudes = Vec::new();
    let mut phases = Vec::new();
    let cycles = 2000;
    for cycle in 0..cycles {
        let (mut sc, mut ss) = (0.0, 0.0);
        for i in 0..200 {
            let t = f64::from(cycle) * 100.0 + f64::from(i) * 0.5;
            let e = mount.periodic_error_at(t);
            if cycle < 100 {
                assert_eq!(e, same.periodic_error_at(t));
            }
            sc += e * (2.0 * std::f64::consts::PI * t / 100.0).cos();
            ss += e * (2.0 * std::f64::consts::PI * t / 100.0).sin();
        }
        amplitudes.push((sc * sc + ss * ss).sqrt() / 100.0 / 10.0 - 1.0);
        phases.push(sc.atan2(ss));
    }

    let differing = (0..300)
        .filter(|&c| {
            let t = f64::from(c) * 100.0 + 25.0;
            other.periodic_error_at(t) != mount.periodic_error_at(t)
        })
        .count();
    assert!(differing > 290);
    assert!(amplitudes.iter().all(|a| a.abs() <= 0.31));
    assert!(phases.iter().all(|p| p.abs() <= 0.52));

    // knots evenly within ± size joined by a smoothstep: a standard deviation of about 0.5 × size
    let sd = standard_deviation(&amplitudes);
    assert!((0.35 * 0.3..=0.65 * 0.3).contains(&sd), "{sd}");
    let sd = standard_deviation(&phases);
    assert!((0.35 * 0.5..=0.65 * 0.5).contains(&sd), "{sd}");

    // slow: neighbouring cycles differ by much less than the spread
    let avg: f64 = (1..cycles as usize)
        .map(|c| (amplitudes[c] - amplitudes[c - 1]).abs())
        .sum::<f64>()
        / f64::from(cycles - 1);
    assert!(avg < 0.1 * 0.3, "{avg}");
}

#[test]
fn a_changing_curve_on_the_axis_depends_on_the_gear_angle_not_on_the_time() {
    let term = PeriodicErrorTerm {
        amplitude_change: 0.3,
        amplitude_change_sec: 430.8,
        phase_change_rad: 0.5,
        phase_change_sec: 430.8,
        ..PeriodicErrorTerm::new(10.0, 430.8, 0.0)
    };
    let config = MountSimConfig {
        declination_deg: 0.0,
        periodic_error: vec![term],
        periodic_error_follows_axis: true,
        right_ascension_hours: 6.0,
        ..MountSimConfig::default()
    };
    let (mount, _) = create(config.clone());

    // a mount that starts 1000 s of axis angle further on the same gear: same curve, 1000 s earlier
    let (later, _) = create(MountSimConfig {
        sidereal_time_at_start_hours: Some(6.0 + 1000.0 / SECONDS_PER_SIDEREAL_HOUR),
        ..config
    });
    let mut t = 0.0;
    while t < 3000.0 {
        assert_approx(
            later.periodic_error_at(t),
            mount.periodic_error_at(t + 1000.0),
            1e-9,
        );
        t += 7.1;
    }
}

#[test]
fn drift_accumulates_linearly() {
    let (mount, _) = create(MountSimConfig {
        dec_drift_arcsec_per_min: 1.5,
        ra_drift_arcsec_per_min: -0.5,
        ..MountSimConfig::default()
    });
    let e = mount.get_pointing_error(600.0);
    assert_approx(e.dec, 15.0, 1e-9);
    assert_approx(e.ra, -5.0, 1e-9);
}

#[test]
fn random_walk_and_wind_are_deterministic_and_scaled() {
    let cfg = MountSimConfig {
        random_walk_arcsec_per_sqrt_sec: 0.1,
        wind: Some(WindGustConfig::new(2.0, 3.0, 4.0)),
        seed: 5,
        ..MountSimConfig::default()
    };
    let (a, _) = create(cfg.clone());
    let (b, _) = create(cfg.clone());

    // evaluate b out of order: results must not depend on query order
    let _ = b.get_pointing_error(3000.0);
    let mut t = 0.0;
    while t < 1000.0 {
        assert_eq!(a.get_pointing_error(t), b.get_pointing_error(t));
        t += 7.3;
    }

    let (walk_only, _) = create(MountSimConfig { wind: None, ..cfg });
    let mut sum2 = 0.0;
    let mut n = 0;
    for t in 0..3000 {
        let d = walk_only.get_pointing_error(f64::from(t + 1)).dec
            - walk_only.get_pointing_error(f64::from(t)).dec;
        sum2 += d * d;
        n += 1;
    }

    assert_approx((sum2 / f64::from(n)).sqrt(), 0.1, 0.01);
}

#[test]
fn tracking_off_drifts_at_sidereal_rate() {
    let (mount, clock) = create(MountSimConfig {
        declination_deg: 60.0,
        ..MountSimConfig::default()
    });
    mount.set_tracking(false);
    clock.advance(Duration::from_secs(2));
    assert!(!mount.snapshot().is_tracking);
    assert_approx(
        mount.get_pointing_error_now().ra,
        2.0 * SIDEREAL * 0.5,
        1e-9,
    );

    mount.set_tracking(true);
    clock.advance(Duration::from_secs(5));
    assert_approx(
        mount.get_pointing_error_now().ra,
        2.0 * SIDEREAL * 0.5,
        1e-9,
    );
}

#[tokio::test]
async fn slewing_ignores_pulses_and_moves_pointing() {
    let (mount, clock) = create(MountSimConfig::default());
    mount.start_slew(SkyOffset::new(100.0, -50.0), Duration::from_secs(10));
    assert!(mount.snapshot().is_slewing);

    pulse(&mount, GuideDirection::North, 1000).await;
    clock.advance(Duration::from_secs(10));

    assert!(!mount.snapshot().is_slewing);
    assert_approx(mount.get_pointing_error_now().ra, 100.0, 1e-9);
    assert_approx(mount.get_pointing_error_now().dec, -50.0, 1e-9);
}

#[test]
fn snapshot_reports_state_and_pier_side_override() {
    let (mount, _) = create(MountSimConfig {
        declination_deg: 12.0,
        guide_rate_ra: 0.75,
        guide_rate_dec: 0.25,
        ..MountSimConfig::default()
    });
    let s = mount.snapshot();
    assert_eq!(s.declination_deg, Some(12.0));
    assert_eq!(s.guide_rate_ra, Some(0.75));
    assert_eq!(s.guide_rate_dec, Some(0.25));
    assert_eq!(s.pier_side, PierSide::East);

    mount.meridian_flip();
    assert_eq!(mount.snapshot().pier_side, PierSide::West);
    mount.set_reported_pier_side_override(Some(PierSide::East));
    assert_eq!(mount.snapshot().pier_side, PierSide::East);
    assert_eq!(mount.pier_side(), PierSide::West);

    mount.park();
    assert!(mount.snapshot().is_parked);
    assert!(!mount.snapshot().is_tracking);
}

#[tokio::test]
async fn cancelled_pulse_on_real_clock_is_truncated() {
    let mount = SimulatedMount::new(
        MountSimConfig {
            declination_deg: 0.0,
            guide_rate_ra: 1.0,
            ..MountSimConfig::default()
        },
        Arc::new(SystemClock),
    );
    let ct = CancellationToken::new();
    let ct2 = ct.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        ct2.cancel();
    });
    let start = SystemClock.now_seconds();

    let r = mount.pulse(GuideDirection::East, 5000, &ct).await;

    assert_eq!(r, Err(PulseError::Cancelled));
    let moved = mount.get_pointing_error(start + 10.0).ra;
    assert!(moved < SIDEREAL * 2.0, "{moved}");
    assert!(moved > 0.0, "{moved}");
}
