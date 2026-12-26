// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/UmiPresetTests.cs

//! Port of `Simulation/UmiPresetTests.cs`: the `UMi` presets against what the guide logs of those
//! mounts show (`docs/notes/UMI-STRAIN-WAVE.md`): the seeing's size and its correlation from frame
//! to frame, the main lines of the RA curve, and the guide star's SNR.
//!
//! `Guiding_the_presets` is an explicit diagnostic (`mod explicit`).
//! `The_guide_star_has_the_logged_SNR` uses the closed-loop guide run (`ClosedLoopTests.GuidedRun`,
//! `support::closed_loop::guided_run`).

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::suboptimal_flops,
    reason = "faithful port of the C# tests: literal numeric conversions, exact comparisons, short names"
)]

mod support;

use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::guiding::{AlgorithmSettings, GuiderEvent, GuiderSettings};
use support::closed_loop::guided_run;
use support::sim_test_helpers::assert_approx;

/// A preset and what was measured on its mount's nights.
struct Case {
    scenario: SimulatorScenario,
    exposure_sec: f64,
    cycle_sec: f64,
    ra_sigma: f64,
    dec_sigma: f64,
    ac1: f64,
    ac2: f64,
    ac3: f64,
    snr_min: f64,
    snr_max: f64,
    /// (period, min, max) of the RA lines a three-hour fit should find.
    lines: Vec<(f64, f64, f64)>,
}

const TURN: f64 = 86164.0905;

fn cases() -> Vec<Case> {
    vec![
        // the 200 and 202 lines are unresolved in three hours: the fit at 430.8 s sees their sum or difference
        Case {
            scenario: SimulatorScenario::umi20s(),
            exposure_sec: 0.5,
            cycle_sec: 0.87,
            ra_sigma: 0.55,
            dec_sigma: 0.46,
            ac1: 0.50,
            ac2: 0.28,
            ac3: 0.14,
            snr_min: 100.0,
            snr_max: 140.0,
            lines: vec![
                (TURN / 200.0, 3.0, 6.0),
                (TURN / 300.0, 1.6, 2.2),
                (TURN / 100.0, 1.2, 1.8),
                (106.4, 0.8, 1.2),
            ],
        },
        Case {
            scenario: SimulatorScenario::umi20s_heavy(),
            exposure_sec: 0.5,
            cycle_sec: 0.87,
            ra_sigma: 0.51,
            dec_sigma: 0.45,
            ac1: 0.50,
            ac2: 0.30,
            ac3: 0.18,
            snr_min: 60.0,
            snr_max: 85.0,
            lines: vec![
                (TURN / 200.0, 2.1, 6.1),
                (TURN / 300.0, 3.5, 4.5),
                (TURN / 100.0, 1.2, 1.8),
                (106.4, 0.55, 0.95),
            ],
        },
        Case {
            scenario: SimulatorScenario::umi17r(),
            exposure_sec: 1.0,
            cycle_sec: 1.35,
            ra_sigma: 0.41,
            dec_sigma: 0.44,
            ac1: 0.48,
            ac2: 0.27,
            ac3: 0.11,
            snr_min: 110.0,
            snr_max: 190.0,
            lines: vec![
                (856.5, 9.7, 11.7),
                (856.5 / 2.0, 5.2, 6.8),
                (TURN / 300.0, 2.0, 3.0),
                (106.8, 0.5, 1.0),
            ],
        },
    ]
}

// the open-loop position a guide camera would see, frame by frame: the mount's pointing error at mid-exposure plus the
// seeing averaged over the exposure (sky arcsec)
fn open_loop(c: &Case, hours: f64) -> (Vec<f64>, Vec<f64>) {
    let sim = Simulator::new(c.scenario.clone());
    let star = sim.brightest_star_index(0.0, 30, 1);
    let n = (hours * 3600.0 / c.cycle_sec) as usize;
    let mut ra = vec![0.0; n];
    let mut dec = vec![0.0; n];
    for i in 0..n {
        let t0 = i as f64 * c.cycle_sec;
        let t1 = t0 + c.exposure_sec;
        let p = sim.mount.get_pointing_error(f64::midpoint(t0, t1))
            + sim.sky.seeing_offset(star, t0, t1);
        ra[i] = p.ra;
        dec[i] = p.dec;
    }
    (ra, dec)
}

// the part under 20 s (the position minus its 20 s running mean), with the ends left out
fn high_pass(x: &[f64], cycle_sec: f64) -> Vec<f64> {
    let k = ((20.0 / cycle_sec).round_ties_even() as usize) | 1;
    let h = k / 2;
    let mut r = Vec::new();
    for i in h..x.len() - h {
        let mut m = 0.0;
        for v in &x[i - h..=i + h] {
            m += v;
        }
        r.push(x[i] - m / k as f64);
    }
    r
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}

fn sigma(x: &[f64]) -> f64 {
    let m = mean(x);
    (x.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / x.len() as f64).sqrt()
}

fn autocorrelation(x: &[f64], lag: usize) -> f64 {
    let m = mean(x);
    let (mut c0, mut c) = (0.0, 0.0);
    for i in 0..x.len() {
        c0 += (x[i] - m) * (x[i] - m);
        if i >= lag {
            c += (x[i] - m) * (x[i - lag] - m);
        }
    }
    c / c0
}

fn the_seeing_is_as_large_and_as_correlated_as_measured(c: &Case) {
    let (ra, dec) = open_loop(c, 2.0);
    let hr = high_pass(&ra, c.cycle_sec);
    let hd = high_pass(&dec, c.cycle_sec);
    let ac = |lag| autocorrelation(&hr, lag);
    println!(
        "{}: sigma RA {:.2} (measured {:.2}), sigma Dec {:.2} ({:.2}), lag 1/2/3 {:.2}/{:.2}/{:.2} ({:.2}/{:.2}/{:.2})",
        c.scenario,
        sigma(&hr),
        c.ra_sigma,
        sigma(&hd),
        c.dec_sigma,
        ac(1),
        ac(2),
        ac(3),
        c.ac1,
        c.ac2,
        c.ac3
    );

    // Dec carries no periodic error: its part under 20 s is the seeing alone
    assert_approx(sigma(&hd), c.dec_sigma, 0.15 * c.dec_sigma);
    assert_approx(sigma(&hr), c.ra_sigma, 0.25 * c.ra_sigma);
    // the presets share one sky, fitted to the 0.87 s nights; its cells make the correlation fall off linearly, so at
    // the 17R's 1.35 s frames it is short of the measured tail at lags 2 and 3 (0.16 / -0.04 against 0.27 / 0.11)
    assert_approx(ac(1), c.ac1, 0.1);
    assert_approx(ac(2), c.ac2, 0.15);
    assert_approx(ac(3), c.ac3, 0.16);
}

fn solve(a: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut m: Vec<Vec<f64>> = a.to_vec();
    let mut x = b.to_vec();
    for c in 0..n {
        let mut piv = c;
        for r in c + 1..n {
            if m[r][c].abs() > m[piv][c].abs() {
                piv = r;
            }
        }
        m.swap(c, piv);
        x.swap(c, piv);
        for r in c + 1..n {
            let f = m[r][c] / m[c][c];
            for k in c..n {
                let v = m[c][k];
                m[r][k] -= f * v;
            }
            let xc = x[c];
            x[r] -= f * xc;
        }
    }
    for r in (0..n).rev() {
        for k in r + 1..n {
            let (mrk, xk) = (m[r][k], x[k]);
            x[r] -= mrk * xk;
        }
        x[r] /= m[r][r];
    }
    x
}

fn fit(t: &[f64], y: &[f64], periods: &[f64]) -> Vec<f64> {
    let p = 2 + 2 * periods.len();
    let mut ata = vec![vec![0.0; p]; p];
    let mut aty = vec![0.0; p];
    let mut row = vec![0.0; p];
    for i in 0..t.len() {
        row[0] = 1.0;
        row[1] = t[i] / 1000.0;
        for (k, period) in periods.iter().enumerate() {
            row[2 + 2 * k] = (2.0 * std::f64::consts::PI * t[i] / period).cos();
            row[3 + 2 * k] = (2.0 * std::f64::consts::PI * t[i] / period).sin();
        }
        for a in 0..p {
            aty[a] += row[a] * y[i];
            for b in 0..p {
                ata[a][b] += row[a] * row[b];
            }
        }
    }

    let x = solve(&ata, &aty);
    (0..periods.len())
        .map(|k| (x[2 + 2 * k] * x[2 + 2 * k] + x[3 + 2 * k] * x[3 + 2 * k]).sqrt())
        .collect()
}

fn the_main_lines_of_the_ra_curve_are_the_measured_ones(c: &Case) {
    // the mount alone, three hours: least-squares amplitudes (RA-axis arcsec) at the lines, with level and drift
    let sim = Simulator::new(c.scenario.clone());
    let cos = (c.scenario.mount.declination_deg * std::f64::consts::PI / 180.0).cos();
    let t: Vec<f64> = (0..3 * 3600 / 2).map(|i| f64::from(i) * 2.0).collect();
    let y: Vec<f64> = t
        .iter()
        .map(|&s| sim.mount.periodic_error_at(s) / cos)
        .collect();
    let periods: Vec<f64> = c.lines.iter().map(|l| l.0).collect();
    let amplitudes = fit(&t, &y, &periods);
    println!("{}: {amplitudes:?}", c.scenario);
    for (i, l) in c.lines.iter().enumerate() {
        assert!(
            (l.1..=l.2).contains(&amplitudes[i]),
            "the line at {:.1} s: {} not in {}..{}",
            l.0,
            amplitudes[i],
            l.1,
            l.2
        );
    }
}

#[test]
fn the_seeing_is_as_large_and_as_correlated_as_measured_umi20s() {
    the_seeing_is_as_large_and_as_correlated_as_measured(&cases()[0]);
}

#[test]
fn the_seeing_is_as_large_and_as_correlated_as_measured_umi20s_heavy() {
    the_seeing_is_as_large_and_as_correlated_as_measured(&cases()[1]);
}

#[test]
fn the_seeing_is_as_large_and_as_correlated_as_measured_umi17r() {
    the_seeing_is_as_large_and_as_correlated_as_measured(&cases()[2]);
}

#[test]
fn the_main_lines_of_the_ra_curve_are_the_measured_ones_umi20s() {
    the_main_lines_of_the_ra_curve_are_the_measured_ones(&cases()[0]);
}

#[test]
fn the_main_lines_of_the_ra_curve_are_the_measured_ones_umi20s_heavy() {
    the_main_lines_of_the_ra_curve_are_the_measured_ones(&cases()[1]);
}

#[test]
fn the_main_lines_of_the_ra_curve_are_the_measured_ones_umi17r() {
    the_main_lines_of_the_ra_curve_are_the_measured_ones(&cases()[2]);
}

// `The_guide_star_has_the_logged_SNR`: a 15 minute closed-loop run (Hysteresis RA, ResistSwitch Dec,
// exposure `exposure_sec`); the median `GuideStepEvent.snr` lies within 0.8 * snr_min ..= 1.2 * snr_max.
async fn the_guide_star_has_the_logged_snr(c: &Case) {
    let snr: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
    let collected = snr.clone();
    let exposure_ms = c.exposure_sec * 1000.0;
    let configure = move |s: GuiderSettings| GuiderSettings { exposure_ms, ..s };
    guided_run(
        c.scenario.clone(),
        AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis),
        AlgorithmSettings::new(GuideAlgorithmKind::ResistSwitch),
        Some(Box::new(move |e: &GuiderEvent| {
            if let GuiderEvent::GuideStep(g) = e
                && g.snr > 0.0
            {
                collected.lock().expect("lock").push(g.snr);
            }
        })),
        Some(&configure),
        Some(Duration::from_mins(15)),
    )
    .await;
    let mut snr = snr.lock().expect("lock").clone();
    assert!(
        !snr.is_empty(),
        "guide steps with a star ({})",
        c.scenario.name
    );
    snr.sort_by(f64::total_cmp);
    let median = snr[snr.len() / 2];
    println!(
        "{}: median SNR {median:.0} (logged {:.0}–{:.0})",
        c.scenario.name, c.snr_min, c.snr_max
    );
    assert!(
        (0.8 * c.snr_min..=1.2 * c.snr_max).contains(&median),
        "median SNR {median} not in {}..={}",
        0.8 * c.snr_min,
        1.2 * c.snr_max
    );
}

#[tokio::test]
async fn the_guide_star_has_the_logged_snr_umi20s() {
    the_guide_star_has_the_logged_snr(&cases()[0]).await;
}

#[tokio::test]
async fn the_guide_star_has_the_logged_snr_umi20s_heavy() {
    the_guide_star_has_the_logged_snr(&cases()[1]).await;
}

#[tokio::test]
async fn the_guide_star_has_the_logged_snr_umi17r() {
    the_guide_star_has_the_logged_snr(&cases()[2]).await;
}

mod explicit {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
    use ferrosky_guide_engine::guiding::{AlgorithmSettings, GuiderSettings};

    use super::support::closed_loop::guided_run;
    use super::{Case, cases};

    fn settings(kind: GuideAlgorithmKind, parameters: &[(&str, f64)]) -> AlgorithmSettings {
        AlgorithmSettings {
            kind,
            parameters: Some(
                parameters
                    .iter()
                    .map(|&(key, value)| (key.to_owned(), value))
                    .collect::<BTreeMap<_, _>>(),
            ),
        }
    }

    // diagnostic: guides the presets in the simulator with the PHD2 settings of the logged nights
    // and with Predictive
    async fn guiding_the_presets(c: &Case) {
        let classic = (
            settings(
                GuideAlgorithmKind::Hysteresis,
                &[("aggression", 0.9), ("hysteresis", 0.1), ("minMove", 0.1)],
            ),
            settings(
                GuideAlgorithmKind::ResistSwitch,
                &[("aggression", 0.9), ("minMove", 0.1), ("fastSwitch", 1.0)],
            ),
        );
        let predictive = (
            settings(
                GuideAlgorithmKind::Predictive,
                &[("pace", 0.5), ("periodicError", 1.0)],
            ),
            settings(GuideAlgorithmKind::Predictive, &[("pace", 0.5)]),
        );
        let exposure_ms = c.exposure_sec * 1000.0;
        let configure = move |s: GuiderSettings| GuiderSettings { exposure_ms, ..s };
        for (name, (ra, dec)) in [
            ("PHD2 settings of the nights", classic),
            ("Predictive, pace 0.5", predictive),
        ] {
            let r = guided_run(
                c.scenario.clone(),
                ra,
                dec,
                None,
                Some(&configure),
                Some(Duration::from_mins(40)),
            )
            .await;
            println!(
                "{}, {name}: true RMS {:.2}″ (RA {:.2}″, Dec {:.2}″); {}",
                c.scenario.name, r.rms, r.ra_rms, r.dec_rms, r.diagnostics
            );
        }
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn guiding_the_presets_umi20s() {
        guiding_the_presets(&cases()[0]).await;
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn guiding_the_presets_umi20s_heavy() {
        guiding_the_presets(&cases()[1]).await;
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn guiding_the_presets_umi17r() {
        guiding_the_presets(&cases()[2]).await;
    }
}
