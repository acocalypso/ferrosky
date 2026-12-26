// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Benchmarks/PeriodicErrorBatchTests.cs

//! Periodic-error prediction on versus off over six seeds. Run by scenario name.

mod support;

use std::time::Duration;

use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;

use support::periodic_error_harness::{GuideOptions, guide, worm_default};

async fn on_versus_off_over_6_seeds(name: &str, scenario: SimulatorScenario) {
    let mut ratios = [0.0; 6];
    let (mut best, mut worst) = (f64::INFINITY, f64::NEG_INFINITY);
    for (seed, ratio) in (1..=6).zip(&mut ratios) {
        let mut config = scenario.clone();
        config.mount.seed = seed;
        config.sky.seeing_seed = 7 + seed;
        config.camera.noise_seed = 99 + seed;
        let duration = Duration::from_hours(1) + Duration::from_mins(15);
        let off = guide(config.clone(), false, duration, GuideOptions::default()).await;
        let on = guide(config, true, duration, GuideOptions::default()).await;
        let off_rms = off.ra_rms(45.0, 75.0);
        let on_rms = on.ra_rms(45.0, 75.0);
        *ratio = on_rms / off_rms;
        best = best.min(on_rms);
        worst = worst.max(on_rms);
        let predicting = 100.0 * on.predicting_fraction(45.0, 75.0);
        let final_fit = on.final_fit.as_deref().unwrap_or_default();
        println!(
            "{name} seed {seed}: off {off_rms:.3}″, on {on_rms:.3}″ ({ratio:.3}×), predicting {predicting:.0}%; {final_fit}"
        );
    }
    let mean = ratios.into_iter().sum::<f64>() / 6.0;
    let worst_ratio = ratios.into_iter().fold(f64::NEG_INFINITY, f64::max);
    println!(
        "{name}: on ÷ off mean {mean:.3}×, worst {worst_ratio:.3}×; RA RMS with it {best:.2}–{worst:.2}″"
    );
}

#[tokio::test]
#[ignore = "explicit six-seed comparison"]
async fn good_mount() {
    on_versus_off_over_6_seeds("GoodMount", SimulatorScenario::good_mount()).await;
}

#[tokio::test]
#[ignore = "explicit six-seed comparison"]
async fn high_seeing() {
    on_versus_off_over_6_seeds("HighSeeing", SimulatorScenario::high_seeing()).await;
}

#[tokio::test]
#[ignore = "explicit six-seed comparison"]
async fn backlash() {
    on_versus_off_over_6_seeds("Backlash", SimulatorScenario::backlash()).await;
}

#[tokio::test]
#[ignore = "explicit six-seed comparison"]
async fn poor_periodic_error() {
    on_versus_off_over_6_seeds(
        "PoorPeriodicError",
        SimulatorScenario::poor_periodic_error(),
    )
    .await;
}

#[tokio::test]
#[ignore = "explicit six-seed comparison"]
async fn worm_180() {
    on_versus_off_over_6_seeds("Worm180", worm_default()).await;
}
