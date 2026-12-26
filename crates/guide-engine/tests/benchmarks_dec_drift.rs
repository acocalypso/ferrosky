// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Benchmarks/DecDriftBenchmarks.cs

//! Dec guide mode Drift against Auto and South in the closed-loop simulator, and what it sees per
//! case: numbers, no checks. Both suites are explicit (C# `[Explicit]`), one test per case of
//! `DecDriftGuidingTests.Cases`.

mod support;

mod explicit {
    use std::time::Duration;

    use ferrosky_guide_engine::core::DecGuideMode;

    use super::support::dec_drift::{
        CASES, DecRun, GuideOptions, case, guide, predictive, resist_switch,
    };

    /// The comparison in docs/ALGORITHMS.md ("Dec guide mode Drift"): Auto, South and Drift with
    /// Resist Switch and Predictive on Dec, three skies each: the true Dec RMS after the first 5
    /// minutes (mean and per sky), the Dec reversals and when Drift picked a direction.
    #[allow(clippy::cast_precision_loss, reason = "run counts")]
    async fn compare(name: &str) {
        assert!(CASES.contains(&name));
        for dec in [resist_switch(), predictive()] {
            for mode in [DecGuideMode::Auto, DecGuideMode::South, DecGuideMode::Drift] {
                let mut runs: Vec<DecRun> = Vec::new();
                for seed in 1..=3 {
                    let (scenario, minutes, flip) = case(name, seed);
                    runs.push(
                        guide(
                            scenario,
                            mode,
                            dec.clone(),
                            Duration::from_mins(minutes),
                            GuideOptions {
                                flip_after: flip.map(Duration::from_mins),
                                ..GuideOptions::default()
                            },
                        )
                        .await,
                    );
                }

                let n = runs.len() as f64;
                let picks: Vec<f64> = runs.iter().filter_map(|r| r.first_pick_min).collect();
                let per_sky = runs
                    .iter()
                    .map(|r| format!("{:.3}", r.dec_rms))
                    .collect::<Vec<_>>()
                    .join(" / ");
                let first_pick = if picks.is_empty() {
                    "-".to_owned()
                } else {
                    format!("{:.1} min", picks.iter().sum::<f64>() / picks.len() as f64)
                };
                println!(
                    "{name:<10} {:<12} {:<5}: Dec RMS {:.3}″ ({per_sky}), reversals {:.0}/{:.0} pulses, first pick {first_pick} ({}/3), switches {:.1}, valve {}; #1 {}",
                    format!("{:?}", dec.kind),
                    format!("{mode:?}"),
                    runs.iter().map(|r| r.dec_rms).sum::<f64>() / n,
                    runs.iter().map(|r| r.reversals as f64).sum::<f64>() / n,
                    runs.iter().map(|r| r.dec_pulses as f64).sum::<f64>() / n,
                    picks.len(),
                    runs.iter().map(|r| r.switches as f64).sum::<f64>() / n,
                    runs.iter().map(|r| r.valve_openings).sum::<u32>(),
                    runs[0].timeline()
                );
            }
        }
    }

    // What Drift sees in one case, minute by minute: the true drift, the estimate, the dead band
    // and the direction.
    async fn estimates(name: &str) {
        use std::sync::{Arc, Mutex};

        use ferrosky_guide_engine::algorithms::dec_direction_policy::DecDirectionNoteKind;
        use ferrosky_guide_engine::algorithms::predictive::as_predictive;
        use ferrosky_guide_engine::guiding::GuiderEvent;

        use super::support::closed_loop::seconds_since;

        for dec in [resist_switch(), predictive()] {
            let (scenario, minutes, flip) = case(name, 1);
            println!("--- {name} {:?}", dec.kind);
            let clock = Arc::new(Mutex::new(None));
            let slot = clock.clone();
            let mount = scenario.mount.clone();
            let mut frames = 0;
            let run = guide(
                scenario,
                DecGuideMode::Drift,
                dec,
                Duration::from_mins(minutes),
                GuideOptions {
                    flip_after: flip.map(Duration::from_mins),
                    attach: Some(Box::new(move |_, c, _| {
                        *slot.lock().unwrap() = Some(c.clone());
                    })),
                    on_event: Some(Box::new(move |g, e| {
                        let GuiderEvent::GuideStep(s) = e else {
                            return;
                        };
                        if s.is_settling {
                            return;
                        }
                        frames += 1;
                        if frames % 30 != 0 {
                            return;
                        }
                        let elapsed = clock.lock().unwrap().as_ref().unwrap().elapsed().as_secs_f64();
                        let truth = mount.dec_drift_arcsec_per_min
                            + mount.dec_drift_change_per_hour * elapsed / 3600.0;
                        let scale = s.pixel_scale * 60.0;
                        let estimate = g.open_loop_dec_drift().map_or_else(
                            || "-".to_owned(),
                            |o| {
                                format!(
                                    "{:6.2} ± {:.2} ({:4.1} σ)",
                                    o.px_per_sec * scale,
                                    o.sigma_px_per_sec * scale,
                                    o.sigmas()
                                )
                            },
                        );
                        let direction = g.dec_direction();
                        let predictive = g.with_algorithms(|_, dec| {
                            as_predictive(dec).map_or_else(String::new, |p| {
                                format!(
                                    " | Predictive drift {:.2}, seeing {:.3} px",
                                    p.state().drift_px_per_sec * scale,
                                    p.state().seeing_px
                                )
                            })
                        });
                        println!(
                            "{:5.1} min truth {truth:6.2}″/min | estimate {estimate:<24} | wander {:.3}″/√min | dead band {} px | {}{}{predictive}",
                            elapsed / 60.0,
                            (g.dec_wander_rate() * 60.0).sqrt() * s.pixel_scale,
                            g.dec_backlash_px(),
                            direction.map_or_else(String::new, |d| format!("{:?}", d.direction)),
                            if direction.is_some_and(|d| d.valve_open) { " valve" } else { "" },
                        );
                    })),
                    ..GuideOptions::default()
                },
            )
            .await;
            println!("{run}");
            let first = run.steps[0].t;
            for n in run
                .notes
                .iter()
                .filter(|n| n.kind != DecDirectionNoteKind::Summary)
            {
                println!(
                    "   {:.1} min {:?}: {}",
                    seconds_since(first, n.t) / 60.0,
                    n.kind,
                    n.message
                );
            }
        }
    }

    macro_rules! cases {
        ($($compare:ident, $estimates:ident => $name:literal;)*) => {$(
            #[tokio::test]
            #[ignore = "explicit"]
            async fn $compare() {
                compare($name).await;
            }

            #[tokio::test]
            #[ignore = "explicit"]
            async fn $estimates() {
                estimates($name).await;
            }
        )*};
    }

    cases! {
        compare_backlash, estimates_backlash => "Backlash";
        compare_new_target, estimates_new_target => "NewTarget";
        compare_reversing, estimates_reversing => "Reversing";
        compare_flip, estimates_flip => "Flip";
        compare_weak_drift, estimates_weak_drift => "WeakDrift";
        compare_good_mount, estimates_good_mount => "GoodMount";
        compare_no_drift, estimates_no_drift => "NoDrift";
        compare_short_scope, estimates_short_scope => "ShortScope";
    }
}
