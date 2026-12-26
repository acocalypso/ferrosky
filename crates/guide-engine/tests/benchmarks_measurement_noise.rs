// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Benchmarks/MeasurementNoiseBenchmarks.cs

//! Predictive with and without the per-frame measurement uncertainty on a faint field under
//! clouds: numbers, no checks (C# `[Explicit]`).

mod support;

mod explicit {
    use std::time::Duration;

    use super::support::measurement_noise::{Clouds, Summary, faint_field, guide, summarize};

    type Pick = fn(&(Summary, Summary)) -> Summary;

    fn ratio(r: &[f64]) -> String {
        #[allow(clippy::cast_precision_loss, reason = "seed counts")]
        let n = r.len() as f64;
        let mean = r.iter().sum::<f64>() / n;
        let se = (r.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1.0) / n).sqrt();
        format!(
            "{mean:.3} ± {se:.3} (better in {}/{})",
            r.iter().filter(|&&x| x < 1.0).count(),
            r.len()
        )
    }

    // Numbers for docs/ALGORITHMS.md ("Measurement uncertainty"): paired seeds with and without
    // the frame weighting from minute 6 on (after the learning): true RMS, the seeing learned and
    // the model in use (wander/seeing ratio), under the clouds and in clear sky
    #[allow(clippy::cast_precision_loss, reason = "seed counts")]
    async fn benchmark(clouds: Clouds) {
        const SEEDS: i32 = 6;
        let mut rows: Vec<(Summary, Summary)> = Vec::new();
        for seed in 1..=SEEDS {
            let scenario = faint_field(seed, clouds);
            // C# runs both with Task.WhenAll; each run has its own clock and simulator
            let on = guide(scenario.clone(), true, Duration::from_mins(40)).await;
            let off = guide(scenario.clone(), false, Duration::from_mins(40)).await;
            let (on, off) = (summarize(&on), summarize(&off));
            rows.push((on, off));
            println!(
                "{}: with frame weighting {on}; without {off}",
                scenario.name
            );
        }

        let of = |get: fn(&Summary) -> f64| -> Vec<f64> {
            rows.iter()
                .map(|(on, off)| get(on) / get(off))
                .filter(|x| x.is_finite())
                .collect()
        };
        let dim = if clouds == Clouds::None {
            String::new()
        } else {
            format!(
                ", under clouds {}, clear {}",
                ratio(&of(|s| s.rms_dim)),
                ratio(&of(|s| s.rms_clear))
            )
        };
        println!(
            "{clouds:?}: true RMS with frame weighting ÷ without {}{dim}",
            ratio(&of(|s| s.rms))
        );
        let picks: [(&str, Pick); 2] = [("with frame weighting", |r| r.0), ("without", |r| r.1)];
        for (label, pick) in picks {
            let s: Vec<Summary> = rows.iter().map(pick).collect();
            let n = s.len() as f64;
            let average = |get: fn(&Summary) -> f64| s.iter().map(get).sum::<f64>() / n;
            println!(
                "{clouds:?} {label}: seeing σ {:.3} px clear, {:.3} px under clouds; log10 wander ratio {:.2} clear, {:.2} under clouds; {:.1} takeovers; frames trusted less {:.1}%, clear frames not usual {:.1}%",
                average(|x| x.seeing_clear),
                average(|x| x.seeing_dim),
                average(|x| x.log_wander_clear),
                average(|x| x.log_wander_dim),
                average(|x| x.takeovers),
                100.0 * average(|x| x.noisy),
                100.0 * average(|x| x.clear_not_usual)
            );
        }
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn benchmark_none() {
        benchmark(Clouds::None).await;
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn benchmark_short() {
        benchmark(Clouds::Short).await;
    }

    #[tokio::test]
    #[ignore = "explicit"]
    async fn benchmark_long() {
        benchmark(Clouds::Long).await;
    }
}
