// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! An hour of closed-loop guiding in virtual time, with Predictive and
//! with the classic PHD2 algorithms (Hysteresis RA, `ResistSwitch` Dec), 2 s exposures and a
//! dither every 10 minutes.
//!
//! The true pointing error comes from the simulator. A dither moves the pointing on purpose, so
//! the RMS is taken per stretch between dithers, each stretch about its own mean (pooled over
//! the stretches), without settling and recenter frames and after the first 300 s of guiding; the
//! unguided error (the mount's own error, without the guide corrections and dither moves) is
//! taken the same way. Run with `--nocapture` to see the numbers.

#![allow(clippy::unwrap_used, clippy::cast_precision_loss, reason = "test code")]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, GuideErrorSeverity, GuiderEvent, GuiderSettings, SettleResult,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use support::closed_loop::{Harness, Pending, SETTLE, seconds_since};
use tokio_util::sync::CancellationToken;

/// Dither amount, px.
const DITHER_PX: f64 = 3.0;

/// Time between dithers.
const DITHER_EVERY: Duration = Duration::from_mins(10);

/// What the run measured.
struct Outcome {
    guided: f64,
    unguided: f64,
    frames: usize,
    dithers: Vec<SettleResult>,
    settles: Vec<bool>,
    critical: usize,
}

/// Pooled RMS of the stretches, each about its own mean.
fn pooled_rms(stretches: &[Vec<f64>]) -> f64 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for s in stretches.iter().filter(|s| !s.is_empty()) {
        let m = s.iter().sum::<f64>() / s.len() as f64;
        sum += s.iter().map(|x| (x - m) * (x - m)).sum::<f64>();
        n += s.len();
    }
    (sum / n as f64).sqrt()
}

/// Predictive on both axes (the default).
fn predictive_both(s: GuiderSettings) -> GuiderSettings {
    GuiderSettings {
        ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        ..s
    }
}

async fn run_hour(
    scenario: SimulatorScenario,
    configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
) -> Outcome {
    let h = Harness::new(scenario, configure);
    let dithers: Arc<Mutex<Vec<Pending<SettleResult>>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let g = h.guider.clone();
        let epoch = h.clock.epoch();
        let dithers = dithers.clone();
        let mut last: Option<Time> = None;
        h.set_on_event(move |e| match e {
            GuiderEvent::StartGuiding { t } if last.is_none() => last = Some(*t),
            GuiderEvent::GuideStep(s) if !s.is_settling && !s.is_recenter_move => {
                if let Some(l) = last
                    && seconds_since(epoch, s.t) - seconds_since(epoch, l)
                        >= DITHER_EVERY.as_secs_f64()
                {
                    last = Some(s.t);
                    dithers.lock().unwrap().push(Pending::new(g.dither(
                        DITHER_PX,
                        false,
                        SETTLE,
                        CancellationToken::new(),
                    )));
                }
            }
            _ => {}
        });
    }

    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(60)).await;
    assert!(guide.get().await.success, "guiding started");

    let mut results = Vec::new();
    let mut pending = std::mem::take(&mut *dithers.lock().unwrap());
    for d in &mut pending {
        results.push(d.get().await);
    }

    // the guide steps by stretch between dithers
    let mut stretch = 0usize;
    let mut guided_ra: Vec<Vec<f64>> = vec![Vec::new()];
    let mut guided_dec: Vec<Vec<f64>> = vec![Vec::new()];
    let mut own_ra: Vec<Vec<f64>> = vec![Vec::new()];
    let mut own_dec: Vec<Vec<f64>> = vec![Vec::new()];
    let mut frames = 0;
    for e in h.events() {
        match e {
            GuiderEvent::GuidingDithered { .. } => {
                stretch += 1;
                for v in [&mut guided_ra, &mut guided_dec, &mut own_ra, &mut own_dec] {
                    v.push(Vec::new());
                }
            }
            GuiderEvent::GuideStep(s)
                if !s.is_settling && !s.is_recenter_move && s.time >= 300.0 =>
            {
                let b = h.sim.mount.get_pointing_error_breakdown(h.seconds(s.t));
                let total = b.total();
                guided_ra[stretch].push(total.ra);
                guided_dec[stretch].push(total.dec);
                own_ra[stretch].push(total.ra - b.guiding.ra);
                own_dec[stretch].push(total.dec - b.guiding.dec);
                frames += 1;
            }
            _ => {}
        }
    }

    let settles = h
        .named("SettleDone")
        .iter()
        .map(|e| e.settle_succeeded() == Some(true))
        .collect();
    Outcome {
        guided: pooled_rms(&guided_ra).hypot(pooled_rms(&guided_dec)),
        unguided: pooled_rms(&own_ra).hypot(pooled_rms(&own_dec)),
        frames,
        dithers: results,
        settles,
        critical: h.alerts(GuideErrorSeverity::Critical).len(),
    }
}

#[tokio::test]
#[ignore = "slow"]
async fn good_mount_guides_an_hour_with_dithers() {
    let started = std::time::Instant::now();
    let o = run_hour(SimulatorScenario::good_mount(), None).await;
    println!(
        "GoodMount 60 min: true RMS guided {:.3}″, unguided {:.3}″ (ratio {:.3}); {} frames; {} dithers, {} settles ({} succeeded); {} critical alerts; wall time {:.1} s",
        o.guided,
        o.unguided,
        o.guided / o.unguided,
        o.frames,
        o.dithers.len(),
        o.settles.len(),
        o.settles.iter().filter(|s| **s).count(),
        o.critical,
        started.elapsed().as_secs_f64()
    );

    assert!(o.guided < 0.8, "true RMS {} ″", o.guided);
    assert!(
        o.guided < 0.5 * o.unguided,
        "{} vs {}",
        o.guided,
        o.unguided
    );
    assert_eq!(o.critical, 0, "no critical alerts");
    assert_eq!(o.dithers.len(), 5, "a dither every 10 minutes");
    assert!(o.dithers.iter().all(|d| d.success), "{:?}", o.dithers);
    assert_eq!(o.settles.len(), 6, "the start and every dither settle");
    assert!(o.settles.iter().all(|s| *s), "every settle succeeds");
}

#[tokio::test]
#[ignore = "slow"]
async fn poor_periodic_error_is_tamed_over_an_hour() {
    let started = std::time::Instant::now();
    let o = run_hour(SimulatorScenario::poor_periodic_error(), None).await;
    println!(
        "PoorPeriodicError 60 min: true RMS guided {:.3}″, unguided {:.3}″ (ratio {:.3}); {} frames; {} dithers; {} critical alerts; wall time {:.1} s",
        o.guided,
        o.unguided,
        o.guided / o.unguided,
        o.frames,
        o.dithers.len(),
        o.critical,
        started.elapsed().as_secs_f64()
    );

    assert!(
        o.guided < 0.25 * o.unguided,
        "{} vs {}",
        o.guided,
        o.unguided
    );
    assert_eq!(o.critical, 0, "no critical alerts");
    assert!(o.settles.iter().all(|s| *s), "every settle succeeds");
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_tames_poor_periodic_error_over_an_hour() {
    let started = std::time::Instant::now();
    let o = run_hour(
        SimulatorScenario::poor_periodic_error(),
        Some(&predictive_both),
    )
    .await;
    println!(
        "PoorPeriodicError 60 min, Predictive: true RMS guided {:.3}″, unguided {:.3}″ (ratio {:.3}); {} frames; {} dithers; {} critical alerts; wall time {:.1} s",
        o.guided,
        o.unguided,
        o.guided / o.unguided,
        o.frames,
        o.dithers.len(),
        o.critical,
        started.elapsed().as_secs_f64()
    );

    assert!(
        o.guided < 0.25 * o.unguided,
        "{} vs {}",
        o.guided,
        o.unguided
    );
    assert_eq!(o.critical, 0, "no critical alerts");
    assert!(o.settles.iter().all(|s| *s), "every settle succeeds");
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_guides_a_good_mount_for_an_hour() {
    let started = std::time::Instant::now();
    let o = run_hour(SimulatorScenario::good_mount(), Some(&predictive_both)).await;
    println!(
        "GoodMount 60 min, Predictive: true RMS guided {:.3}″, unguided {:.3}″ (ratio {:.3}); {} frames; {} dithers; {} critical alerts; wall time {:.1} s",
        o.guided,
        o.unguided,
        o.guided / o.unguided,
        o.frames,
        o.dithers.len(),
        o.critical,
        started.elapsed().as_secs_f64()
    );

    assert!(o.guided < 0.8, "true RMS {} ″", o.guided);
    assert_eq!(o.critical, 0, "no critical alerts");
    assert!(o.dithers.iter().all(|d| d.success), "{:?}", o.dithers);
    assert!(o.settles.iter().all(|s| *s), "every settle succeeds");
}
