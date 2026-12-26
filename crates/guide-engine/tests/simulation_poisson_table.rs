// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/PoissonTableTests.cs

//! Port of `Simulation/PoissonTableTests.cs`.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::suboptimal_flops,
    reason = "faithful port of the C# tests: literal numeric conversions, exact comparisons, short names"
)]

mod support;

use ferrosky_guide_engine::core::IntRect;
use ferrosky_guide_engine::simulation::SimRng;
use ferrosky_guide_engine::simulation::config::{CameraSimConfig, SkySimConfig};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::sim_random::PoissonTable;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use support::sim_test_helpers::{assert_approx, clean};

// cumulative probabilities from the closed form, for a plain inversion: the smallest k whose entry exceeds u
fn reference_cumulative(mean: f64) -> Vec<f64> {
    let mut c = vec![0.0; 200];
    let mut sum = 0.0;
    for (k, v) in c.iter_mut().enumerate() {
        sum += log_pmf(mean, k as i32).exp();
        *v = sum;
    }
    let last = c.len() - 1;
    c[last] = 1.0;
    c
}

fn log_pmf(mean: f64, k: i32) -> f64 {
    let mut log_factorial = 0.0;
    for i in 2..=k {
        log_factorial += f64::from(i).ln();
    }
    -mean + f64::from(k) * mean.ln() - log_factorial
}

fn sampling_is_the_inversion(mean: f64) {
    let table = PoissonTable::new(mean).unwrap();
    let cumulative = reference_cumulative(mean);
    let mut rng = SimRng::from_keys(&[17, (mean * 1000.0) as u64]);
    for _ in 0..200_000 {
        let bits = rng.next_u64();
        let u = (bits >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        let expected = cumulative.iter().position(|&c| c > u).unwrap();
        assert_eq!(table.sample(bits), expected as i32);
    }
}

#[test]
fn sampling_is_the_inversion_of_the_poisson_distribution_0_3() {
    sampling_is_the_inversion(0.3);
}

#[test]
fn sampling_is_the_inversion_of_the_poisson_distribution_2_0() {
    sampling_is_the_inversion(2.0);
}

#[test]
fn sampling_is_the_inversion_of_the_poisson_distribution_10_025() {
    sampling_is_the_inversion(10.025);
}

#[test]
fn sampling_is_the_inversion_of_the_poisson_distribution_19_9() {
    sampling_is_the_inversion(19.9);
}

fn frequencies_match(mean: f64) {
    const N: i32 = 1_000_000;
    let n = f64::from(N);
    let table = PoissonTable::new(mean).unwrap();
    let mut rng = SimRng::from_keys(&[23, (mean * 1000.0) as u64]);
    let mut counts = vec![0i32; table.max_value() as usize + 1];
    let (mut sum, mut sum2) = (0.0, 0.0);
    for _ in 0..N {
        let k = table.sample(rng.next_u64());
        counts[k as usize] += 1;
        sum += f64::from(k);
        sum2 += f64::from(k) * f64::from(k);
    }

    let m = sum / n;
    let v = sum2 / n - m * m;
    assert_approx(m, mean, 5.0 * (mean / n).sqrt());
    assert_approx(
        v,
        mean,
        5.0 * mean * (2.0 / n).sqrt() + 5.0 * (mean / n).sqrt(),
    );
    for (k, &count) in counts.iter().enumerate() {
        let expected = n * log_pmf(mean, k as i32).exp();
        if expected >= 20.0 {
            let tol = (5.0 * expected.sqrt() + 1.0).trunc();
            assert!(
                (f64::from(count) - expected.round_ties_even()).abs() <= tol,
                "P(K = {k})"
            );
        }
    }
}

#[test]
fn frequencies_mean_and_variance_match_the_poisson_distribution_0_3() {
    frequencies_match(0.3);
}

#[test]
fn frequencies_mean_and_variance_match_the_poisson_distribution_2_0() {
    frequencies_match(2.0);
}

#[test]
fn frequencies_mean_and_variance_match_the_poisson_distribution_10_025() {
    frequencies_match(10.025);
}

#[test]
fn frequencies_mean_and_variance_match_the_poisson_distribution_19_9() {
    frequencies_match(19.9);
}

#[test]
fn the_extreme_uniforms_stay_inside_the_table() {
    let table = PoissonTable::new(10.0).unwrap();
    assert_eq!(table.sample(0), 0);
    // 1 - 2^-53 lies far out in the tail
    assert!((35..=table.max_value()).contains(&table.sample(u64::MAX)));
    assert!(table.max_value() > 40);
}

#[test]
fn means_outside_the_range_are_refused() {
    for mean in [0.0, -1.0, f64::NAN, 700.0] {
        assert!(PoissonTable::new(mean).is_err(), "{mean}");
    }
}

#[test]
fn a_faint_background_has_the_skew_of_photon_noise() {
    // 0.5 s at 20 e-/s: 10 e- per pixel, below the 20 e- where the camera switches to a normal approximation
    let cfg = CameraSimConfig {
        hot_pixel_count: 0,
        cold_pixel_count: 0,
        sky_background_electrons_per_sec: 20.0,
        dark_current_electrons_per_sec: 0.0,
        read_noise_electrons: 3.5,
        ..CameraSimConfig::default()
    };
    let sim = Simulator::new(SimulatorScenario {
        sky: SkySimConfig {
            stars: Some(Vec::new()),
            ..SkySimConfig::default()
        },
        camera: cfg,
        ..clean(7.0)
    });

    let frame = sim
        .camera
        .render(0.0, 500.0, 1, IntRect::new(0, 0, 800, 800), 1, None, None);
    let r = frame.subframe;
    let (mut n, mut sum) = (0.0, 0.0);
    for y in r.top()..=r.bottom() {
        for x in r.left()..=r.right() {
            sum += f64::from(frame.get(x, y));
            n += 1.0;
        }
    }

    let mean = sum / n;
    let (mut m2, mut m3) = (0.0, 0.0);
    for y in r.top()..=r.bottom() {
        for x in r.left()..=r.right() {
            let d = f64::from(frame.get(x, y)) - mean;
            m2 += d * d;
            m3 += d * d * d;
        }
    }

    // Poisson(10) + N(0, 3.5^2) + rounding to whole ADU (variance 1/12): third central moment 10, a Gaussian has 0
    assert_approx(mean, 210.0, 0.05);
    assert_approx(m2 / n, 10.0 + 3.5 * 3.5 + 1.0 / 12.0, 0.25);
    assert_approx(m3 / n, 10.0, 1.6);
}
