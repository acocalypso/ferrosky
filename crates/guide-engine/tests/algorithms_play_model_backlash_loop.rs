// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PlayModelBacklashLoopTests.cs

//! Closed-loop comparison of the Dec backlash compensations on mounts like the `OnStepX` of the
//! 2026-10-12 guide log ([`DecPlayLoop`]): no compensation, PHD2's fixed 900 ms pulse (the log's
//! setting), and the play model, each with the Predictive Dec algorithm the log used.

mod support;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::backlash_compensation::BacklashCompensation;
use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashCompensation as _;
use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelBacklash;
use ferrosky_guide_engine::core::directions::GuideDirection;
use support::dec_play_loop::{Backlash, DecPlayLoop, RunResult, play_of};

const HOUR: i32 = 2770; // 1.3 s frames

type Scenario = fn(i32) -> DecPlayLoop;

fn logged_wander(seed: i32) -> DecPlayLoop {
    DecPlayLoop {
        seed,
        seeing_sigma_px: 0.06,
        wander_px_per_frame: 0.0,
        slow_wander_px: 0.2,
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }
}

/// The scenarios of the comparison table (C# `Scenarios`).
const SCENARIOS: [(&str, Scenario); 11] = [
    ("OnStepX", |seed| DecPlayLoop {
        seed,
        ..DecPlayLoop::default()
    }),
    ("OnStepX+dither", |seed| DecPlayLoop {
        seed,
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    ("OnStepX varying+dither", |seed| DecPlayLoop {
        seed,
        play_variation: 0.5,
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    ("drift 0.006+dither", |seed| DecPlayLoop {
        seed,
        drift_px_per_sec: 0.006,
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    ("hard 600+dither", |seed| DecPlayLoop {
        seed,
        stages: vec![(600.0, 1.0)],
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    ("hard 2000 drift+dither", |seed| DecPlayLoop {
        seed,
        stages: vec![(2000.0, 1.0)],
        drift_px_per_sec: 0.004,
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    ("no backlash+dither", |seed| DecPlayLoop {
        seed,
        stages: vec![(0.0, 1.0)],
        dither_every_frames: 230,
        ..DecPlayLoop::default()
    }),
    // the log's Dec: frame-to-frame noise 0.08 px and a slow wander of 0.21 px σ, correlated
    // over about 8 s
    ("logged wander+dither", logged_wander),
    ("logged wander hard 600", |seed| DecPlayLoop {
        stages: vec![(600.0, 1.0)],
        ..logged_wander(seed)
    }),
    ("logged wander no backlash", |seed| DecPlayLoop {
        stages: vec![(0.0, 1.0)],
        ..logged_wander(seed)
    }),
    // fitted to the A/B of 2026-10-18 (OnStepX20261018)
    ("OnStepX 2026-10-18", |seed| on_step_x_20261018(seed, 1.0)),
];

fn backlash_of(mode: &str, fixed_ms: i32, play_ms: f64) -> Backlash {
    match mode {
        "off" => Backlash::Off,
        "fixed" => Backlash::Fixed(BacklashCompensation::new(fixed_ms, 0, 0, true, None)),
        "play" => Backlash::Play(PlayModelBacklash::with_prior(play_ms)),
        other => panic!("{other}"),
    }
}

fn run(lp: &DecPlayLoop, mode: &str, kind: GuideAlgorithmKind) -> RunResult {
    let mut corrector = DecPlayLoop::corrector_with(backlash_of(mode, 900, 900.0), kind);
    lp.run(&mut corrector, HOUR, None)
}

#[derive(Debug, Clone, Copy)]
struct Summary {
    rms: f64,
    guiding: f64,
    settle: f64,
    reversals: f64,
    pulse_sec: f64,
}

// LINQ: Where(IsFinite).DefaultIfEmpty(NaN).Average()
fn avg<T>(items: &[T], v: impl Fn(&T) -> f64) -> f64 {
    let finite: Vec<f64> = items.iter().map(v).filter(|x| x.is_finite()).collect();
    if finite.is_empty() {
        return f64::NAN;
    }
    let mut sum = 0.0;
    for x in &finite {
        sum += x;
    }
    sum / finite.len() as f64
}

fn average_with(
    scenario: &dyn Fn(i32) -> DecPlayLoop,
    mode: &str,
    kind: GuideAlgorithmKind,
    seeds: i32,
) -> Summary {
    let results: Vec<RunResult> = (1..=seeds)
        .map(|seed| run(&scenario(seed), mode, kind))
        .collect();
    Summary {
        rms: avg(&results, |r| r.true_rms_px),
        guiding: avg(&results, |r| r.guiding_rms_px),
        settle: avg(&results, |r| r.settle_frames_mean),
        reversals: avg(&results, RunResult::reversals_per_hour),
        pulse_sec: avg(&results, RunResult::pulse_sec_per_hour),
    }
}

fn average(scenario: Scenario, mode: &str) -> Summary {
    average_with(&scenario, mode, GuideAlgorithmKind::Predictive, 3)
}

fn scenario(name: &str) -> Scenario {
    let found: Vec<Scenario> = SCENARIOS
        .iter()
        .filter(|s| s.0 == name)
        .map(|s| s.1)
        .collect();
    assert_eq!(found.len(), 1, "{name}");
    found[0]
}

#[test]
fn on_the_logged_mount_it_stops_the_ping_pong_and_guides_at_least_as_well_as_without() {
    let off = average(scenario("OnStepX+dither"), "off");
    let fixed_pulse = average(scenario("OnStepX+dither"), "fixed");
    let play = average(scenario("OnStepX+dither"), "play");

    assert!(
        play.reversals < 0.1 * fixed_pulse.reversals,
        "{play:?} {fixed_pulse:?}"
    );
    assert!(
        play.pulse_sec < 0.5 * fixed_pulse.pulse_sec,
        "{play:?} {fixed_pulse:?}"
    );
    assert!(play.rms < off.rms, "{play:?} {off:?}");
    assert!(play.rms < fixed_pulse.rms, "{play:?} {fixed_pulse:?}");
    assert!(play.guiding < 1.15 * off.guiding, "{play:?} {off:?}");
}

fn a_hard_play_is_guided_clearly_better(name: &str) {
    let off = average(scenario(name), "off");
    let fixed_pulse = average(scenario(name), "fixed");
    let play = average(scenario(name), "play");

    assert!(
        play.guiding < 0.8 * off.guiding.min(fixed_pulse.guiding),
        "{play:?} {off:?} {fixed_pulse:?}"
    );
    assert!(
        play.rms < off.rms.min(fixed_pulse.rms),
        "{play:?} {off:?} {fixed_pulse:?}"
    );
}

#[test]
fn a_hard_play_is_guided_clearly_better_hard_600_dither() {
    a_hard_play_is_guided_clearly_better("hard 600+dither");
}

#[test]
fn a_hard_play_is_guided_clearly_better_hard_2000_drift_dither() {
    a_hard_play_is_guided_clearly_better("hard 2000 drift+dither");
}

fn the_slow_dec_wander_of_the_log_is_corrected_better(name: &str) {
    let off = average(scenario(name), "off");
    let fixed_pulse = average(scenario(name), "fixed");
    let play = average(scenario(name), "play");

    assert!(
        play.rms < off.rms.min(fixed_pulse.rms),
        "{play:?} {off:?} {fixed_pulse:?}"
    );
    assert!(
        play.guiding < off.guiding.min(fixed_pulse.guiding),
        "{play:?} {off:?} {fixed_pulse:?}"
    );

    // the wander is followed, so there are reversals, but no ping-pong beyond the fixed pulse's
    assert!(
        play.reversals < fixed_pulse.reversals,
        "{play:?} {fixed_pulse:?}"
    );
}

#[test]
fn the_slow_dec_wander_of_the_log_is_corrected_better_logged_wander_dither() {
    the_slow_dec_wander_of_the_log_is_corrected_better("logged wander+dither");
}

#[test]
fn the_slow_dec_wander_of_the_log_is_corrected_better_logged_wander_hard_600() {
    the_slow_dec_wander_of_the_log_is_corrected_better("logged wander hard 600");
}

#[test]
fn a_mount_without_backlash_loses_nothing() {
    let off = average(scenario("no backlash+dither"), "off");
    let play = average(scenario("no backlash+dither"), "play");

    assert!(play.rms < 1.05 * off.rms, "{play:?} {off:?}");
    assert!(play.settle < off.settle + 0.5, "{play:?} {off:?}");
}

fn dropping_hard_150(seed: i32) -> DecPlayLoop {
    DecPlayLoop {
        stages: vec![(150.0, 1.0)],
        drop_reversals_from_ms: Some(300),
        ..logged_wander(seed)
    }
}

#[test]
fn a_reversal_the_mount_reports_not_carried_out_teaches_no_play() {
    // a hard 150 ms play; reversals of 300 ms or more are rejected, as the guider learns from
    // PulseRejectedException
    let runs: Vec<(RunResult, f64)> = (1..=3)
        .map(|seed| {
            let lp = DecPlayLoop {
                report_dropped: true,
                ..dropping_hard_150(seed)
            };
            let mut corrector = DecPlayLoop::corrector_with(
                Backlash::Play(PlayModelBacklash::with_prior(900.0)),
                GuideAlgorithmKind::Predictive,
            );
            let result = lp.run(&mut corrector, HOUR, None);
            let full = play_of(&corrector).unwrap().values().full_reversal_ms;
            (result, full)
        })
        .collect();
    let offs: Vec<f64> = (1..=3)
        .map(|seed| {
            let mut corrector =
                DecPlayLoop::corrector_with(Backlash::Off, GuideAlgorithmKind::Predictive);
            dropping_hard_150(seed)
                .run(&mut corrector, HOUR, None)
                .true_rms_px
        })
        .collect();
    let off = avg(&offs, |v| *v);

    assert!(
        runs.iter().all(|r| r.1 < 300.0),
        "the rejected reversals are not taken for play: {:?}",
        runs.iter().map(|r| r.1).collect::<Vec<_>>()
    );
    let play_rms = avg(&runs, |r| r.0.true_rms_px);
    assert!(play_rms < 1.15 * off, "{play_rms} {off}");
}

/// The `OnStepX` of 2026-10-18 after the meridian flip, fitted to an A/B of the same session
/// (21:31–22:20, Predictive, pulse model still neutral, dithers of up to 3.5 px every 3.5
/// minutes, 1.02 s frames, Dec rate 3.29 px/s): a hard play of 2.5 s with seeing 0.09 px and
/// little wander came closest.
fn on_step_x_20261018(seed: i32, corrector_rate_factor: f64) -> DecPlayLoop {
    DecPlayLoop {
        seed,
        y_rate_px_per_ms: 0.00329,
        frame_sec: 1.02,
        seeing_sigma_px: 0.09,
        wander_px_per_frame: 0.0,
        slow_wander_px: 0.02,
        stages: vec![(2500.0, 1.0)],
        dither_every_frames: 205,
        dither_px: 3.5,
        corrector_rate_factor,
        ..DecPlayLoop::default()
    }
}

#[test]
fn on_the_on_step_x_of_20261018_the_play_model_guides_better_than_no_compensation() {
    // the A/B of the night: 0.157 px with the play model, 0.207 px without (24 % less); the
    // simulation 21 %
    let off: Vec<RunResult> = (1..=3)
        .map(|seed| {
            let mut corrector =
                DecPlayLoop::corrector_with(Backlash::Off, GuideAlgorithmKind::Predictive);
            on_step_x_20261018(seed, 1.0).run(&mut corrector, HOUR, None)
        })
        .collect();
    let play: Vec<RunResult> = (1..=3)
        .map(|seed| {
            let lp = on_step_x_20261018(seed, 1.0);
            let mut model = PlayModelBacklash::with_prior(900.0);
            model.seed_from_calibration(&lp.calibration_take_up(1550, 10), lp.y_rate_px_per_ms);
            model.gear_engaged(GuideDirection::South);
            let mut corrector =
                DecPlayLoop::corrector_with(Backlash::Play(model), GuideAlgorithmKind::Predictive);
            lp.run(&mut corrector, HOUR, None)
        })
        .collect();

    let play_rms = avg(&play, |r| r.measured_guiding_rms_px);
    let off_rms = avg(&off, |r| r.measured_guiding_rms_px);
    assert!(play_rms < 0.9 * off_rms, "{play_rms} {off_rms}");
    let play_rev = avg(&play, RunResult::reversals_per_hour);
    let off_rev = avg(&off, RunResult::reversals_per_hour);
    assert!(play_rev < off_rev, "{play_rev} {off_rev}");
}

mod explicit {
    use super::*;

    #[test]
    #[ignore = "explicit"]
    fn print_sky_simulator_session() {
        // the Sky Simulator with the OnStep profile on pier West: a hard 3″ play (410 ms at
        // 7.3″/s), Dec rate 2.45 px/s, 2.13 s frames of 1 s, a random walk of 0.25″/√s (0.12 px
        // a frame), seeing about 0.06 px, drift 0.1″/min, no dithers; measured on the
        // simulator's 0.2 px grid or not
        const FRAMES: i32 = 1690;
        for quantum in [0.2, 0.0] {
            let scenario = |seed| DecPlayLoop {
                seed,
                y_rate_px_per_ms: 0.00245,
                frame_sec: 2.13,
                seeing_sigma_px: 0.06,
                wander_px_per_frame: 0.122,
                drift_px_per_sec: 0.1 / 2.99 / 60.0,
                stages: vec![(410.0, 1.0)],
                measurement_quantum_px: quantum,
                ..DecPlayLoop::default()
            };
            let algorithms: [(&str, GuideAlgorithmKind, Option<f64>); 5] = [
                ("Predictive 0.5", GuideAlgorithmKind::Predictive, Some(0.5)),
                ("Predictive 0.7", GuideAlgorithmKind::Predictive, Some(0.7)),
                ("Predictive 1.0", GuideAlgorithmKind::Predictive, Some(1.0)),
                ("Hysteresis", GuideAlgorithmKind::Hysteresis, None),
                ("ResistSwitch", GuideAlgorithmKind::ResistSwitch, None),
            ];
            for (name, kind, pace) in algorithms {
                for mode in ["off", "fixed", "play"] {
                    let runs: Vec<RunResult> = (1..=5)
                        .map(|seed| {
                            let mut corrector =
                                DecPlayLoop::corrector_with(backlash_of(mode, 410, 410.0), kind);
                            if let Some(p) = pace {
                                corrector.dec_algorithm.try_set_param("pace", p);
                            }

                            scenario(seed).run(&mut corrector, FRAMES, None)
                        })
                        .collect();
                    println!(
                        "| q {quantum:.1} | {name} | {mode} | true {:.3} | measured {:.3} | {:.0} rev/h | {:.0} s/h | held {:.0} |",
                        avg(&runs, |r| r.true_rms_px),
                        avg(&runs, |r| r.measured_rms_px),
                        avg(&runs, RunResult::reversals_per_hour),
                        avg(&runs, RunResult::pulse_sec_per_hour),
                        avg(&runs, |r| f64::from(r.held))
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "explicit"]
    fn print_dropped_reversals() {
        let scenarios: [(&str, Scenario); 5] = [
            ("wander hard 150", |seed| DecPlayLoop {
                stages: vec![(150.0, 1.0)],
                ..logged_wander(seed)
            }),
            ("wander hard 150 drop≥300", dropping_hard_150),
            ("wander hard 150 drop≥300 reported", |seed| DecPlayLoop {
                report_dropped: true,
                ..dropping_hard_150(seed)
            }),
            ("OnStepX+dither drop≥300", |seed| DecPlayLoop {
                seed,
                dither_every_frames: 230,
                drop_reversals_from_ms: Some(300),
                ..DecPlayLoop::default()
            }),
            ("OnStepX+dither drop≥300 reported", |seed| DecPlayLoop {
                seed,
                dither_every_frames: 230,
                drop_reversals_from_ms: Some(300),
                report_dropped: true,
                ..DecPlayLoop::default()
            }),
        ];
        for (name, scenario) in scenarios {
            for mode in ["off", "fixed", "play"] {
                let runs: Vec<(RunResult, Option<(f64, f64)>)> = (1..=3)
                    .map(|seed| {
                        let mut corrector = DecPlayLoop::corrector_with(
                            backlash_of(mode, 900, 900.0),
                            GuideAlgorithmKind::Predictive,
                        );
                        let r = scenario(seed).run(&mut corrector, HOUR, None);
                        let values = play_of(&corrector).map(|p| {
                            let v = p.values();
                            (v.full_reversal_ms, v.noise_sigma_px)
                        });
                        (r, values)
                    })
                    .collect();
                let learned = if runs[0].1.is_none() {
                    String::new()
                } else {
                    let fulls: Vec<String> = runs
                        .iter()
                        .map(|x| format!("{:.0}", x.1.unwrap().0))
                        .collect();
                    let sigmas: Vec<String> = runs
                        .iter()
                        .map(|x| format!("{:.3}", x.1.unwrap().1))
                        .collect();
                    format!(
                        " | learned {} ms, σ {} px",
                        fulls.join("/"),
                        sigmas.join("/")
                    )
                };
                println!(
                    "| {name} | {mode} | {:.3} | {:.3} | {:.1} | {:.0} | {:.0} | dropped {:.0}{learned}",
                    avg(&runs, |r| r.0.true_rms_px),
                    avg(&runs, |r| r.0.guiding_rms_px),
                    avg(&runs, |r| r.0.settle_frames_mean),
                    avg(&runs, |r| r.0.reversals_per_hour()),
                    avg(&runs, |r| r.0.pulse_sec_per_hour()),
                    avg(&runs, |r| f64::from(r.0.dropped))
                );
            }
        }
    }

    #[test]
    #[ignore = "explicit"]
    fn print_comparison() {
        for kind in [
            GuideAlgorithmKind::Predictive,
            GuideAlgorithmKind::Hysteresis,
            GuideAlgorithmKind::ResistSwitch,
        ] {
            for (name, scenario) in SCENARIOS {
                for mode in ["off", "fixed", "play"] {
                    let a = average_with(&scenario, mode, kind, 5);
                    println!(
                        "| {kind:?} | {name} | {mode} | {:.3} | {:.3} | {:.1} | {:.0} | {:.0} |",
                        a.rms, a.guiding, a.settle, a.reversals, a.pulse_sec
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "explicit"]
    fn print_fast_recenter() {
        fn dithers(lp: Scenario) -> bool {
            lp(1).dither_every_frames > 0
        }

        for (name, scenario) in SCENARIOS.into_iter().filter(|s| dithers(s.1)) {
            for mode in ["off", "fixed", "play"] {
                for recenter in [false, true] {
                    let a = average_with(
                        &|seed| DecPlayLoop {
                            fast_recenter: recenter,
                            ..scenario(seed)
                        },
                        mode,
                        GuideAlgorithmKind::Predictive,
                        5,
                    );
                    println!(
                        "| {name} | {mode} | {} | {:.3} | {:.3} | {:.1} | {:.0} | {:.0} |",
                        if recenter { "recenter" } else { "guided" },
                        a.rms,
                        a.guiding,
                        a.settle,
                        a.reversals,
                        a.pulse_sec
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "explicit"]
    fn print_on_step_x_20261018() {
        // play+cal: seeded by a calibration's return and engaged South, as guiding starts after
        // a calibration or the probe; pulse model: the corrector sizes Dec pulses with 0.67 ×
        // the calibrated rate, the pulse model's limit
        let variants: [(&str, &str, bool, f64); 6] = [
            ("off", "off", false, 1.0),
            ("fixed 900", "fixed", false, 1.0),
            ("play", "play", false, 1.0),
            ("play+cal", "play", true, 1.0),
            ("play+cal, pulse model 1.5", "play", true, 1.0 / 1.5),
            ("off, pulse model 1.5", "off", false, 1.0 / 1.5),
        ];
        for (name, mode, calibrated, factor) in variants {
            let runs: Vec<(RunResult, Option<f64>)> = (1..=5)
                .map(|seed| {
                    let lp = on_step_x_20261018(seed, factor);
                    let mut backlash = backlash_of(mode, 900, 900.0);
                    if calibrated && let Backlash::Play(play) = &mut backlash {
                        play.seed_from_calibration(
                            &lp.calibration_take_up(1550, 10),
                            lp.y_rate_px_per_ms,
                        );
                        play.gear_engaged(GuideDirection::South);
                    }

                    let mut corrector =
                        DecPlayLoop::corrector_with(backlash, GuideAlgorithmKind::Predictive);
                    let r = lp.run(&mut corrector, HOUR, None);
                    let full = play_of(&corrector).map(|p| p.values().full_reversal_ms);
                    (r, full)
                })
                .collect();
            let learned = if runs[0].1.is_none() {
                String::new()
            } else {
                let fulls: Vec<String> = runs
                    .iter()
                    .map(|x| format!("{:.0}", x.1.unwrap()))
                    .collect();
                format!(" | learned {} ms", fulls.join("/"))
            };
            println!(
                "| {name} | true {:.3} | guiding {:.3} | measured {:.3} | settle {:.1} | {:.0} rev/h | {:.0} s/h | at limit {:.0}/h{learned}",
                avg(&runs, |r| r.0.true_rms_px),
                avg(&runs, |r| r.0.guiding_rms_px),
                avg(&runs, |r| r.0.measured_guiding_rms_px),
                avg(&runs, |r| r.0.settle_frames_mean),
                avg(&runs, |r| r.0.reversals_per_hour()),
                avg(&runs, |r| r.0.pulse_sec_per_hour()),
                avg(&runs, |r| f64::from(r.0.limit_pulses) / r.0.hours)
            );
        }
    }
}
