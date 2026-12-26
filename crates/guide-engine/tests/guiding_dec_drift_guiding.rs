// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/DecDriftGuidingTests.cs

//! Dec guide mode Drift in the closed-loop simulator: one Dec direction along the measured drift
//! against PHD2's Auto (both directions), judged on the simulator's true pointing error and the
//! number of Dec reversals.

#![allow(
    clippy::cast_precision_loss,
    reason = "frame counts of the ported assertions"
)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::dec_direction_policy::{
    DecDirectionNoteKind, DecDirectionState,
};
use ferrosky_guide_engine::algorithms::predictive::as_predictive;
use ferrosky_guide_engine::core::{DecGuideDirection, DecGuideMode, GuideDirection};
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, BacklashSettings, GuiderEvent, GuiderSettings, SettleResult,
};
use ferrosky_guide_engine::logging::guide_log_bridge::{GuideLogBridge, GuideLogContext};
use ferrosky_guide_engine::logging::guiding_log::GuidingLog;
use support::closed_loop::{Pending, SETTLE, seconds_since};
use support::dec_drift::{
    DecRun, GuideOptions, backlash_drift, guide, no_drift, predictive, resist_switch,
    reversing_drift,
};
use tokio_util::sync::CancellationToken;

fn print(auto: &DecRun, drift: &DecRun) {
    println!("Auto  {auto}");
    println!("Drift {drift}, directions {}", drift.timeline());
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_on_a_backlash_mount_stops_reversing_and_guides_as_well() {
    let auto = guide(
        backlash_drift(1),
        DecGuideMode::Auto,
        predictive(),
        Duration::from_mins(30),
        GuideOptions::default(),
    )
    .await;
    let state = Arc::new(Mutex::new(None::<DecDirectionState>));
    let last = state.clone();
    let drift = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        predictive(),
        Duration::from_mins(30),
        GuideOptions {
            on_event: Some(Box::new(move |g, _| {
                *last.lock().unwrap() = g.dec_direction();
            })),
            ..GuideOptions::default()
        },
    )
    .await;
    print(&auto, &drift);
    assert!(
        drift.dec_rms < auto.dec_rms * 1.1,
        "Predictive copes with the backlash in Auto too; Drift spares the gears"
    );
    assert!(drift.reversals < auto.reversals / 10);
    assert!(
        drift.first_pick_min.unwrap() < 4.0,
        "a drift of 1″/min holds after the first 2 minutes and is picked a minute later"
    );
    assert!(
        drift.timeline().starts_with("South@"),
        "the mount drifts North: South pulses counter it"
    );
    let state = state.lock().unwrap().unwrap();
    assert_eq!(state.direction, DecGuideDirection::South);
    assert!(state.drift_px_per_sec.unwrap() > 0.0);
    assert!(
        drift.calibration.as_ref().unwrap().dec_step_count > 0,
        "calibration moves Dec both ways in any mode"
    );
}

#[tokio::test]
#[ignore = "slow"]
async fn resist_switch_on_a_backlash_mount_is_not_worse() {
    let auto = guide(
        backlash_drift(1),
        DecGuideMode::Auto,
        resist_switch(),
        Duration::from_mins(30),
        GuideOptions::default(),
    )
    .await;
    let drift = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        resist_switch(),
        Duration::from_mins(30),
        GuideOptions::default(),
    )
    .await;
    print(&auto, &drift);
    assert!(drift.dec_rms < auto.dec_rms * 1.05);
    assert!(drift.reversals <= auto.reversals);
    assert!(drift.timeline().starts_with("South@"));
}

async fn without_a_drift_it_guides_like_auto(kind: GuideAlgorithmKind) {
    let dec = AlgorithmSettings::new(kind);
    let auto = guide(
        no_drift(1),
        DecGuideMode::Auto,
        dec.clone(),
        Duration::from_mins(30),
        GuideOptions::default(),
    )
    .await;
    let drift = guide(
        no_drift(1),
        DecGuideMode::Drift,
        dec,
        Duration::from_mins(30),
        GuideOptions::default(),
    )
    .await;
    print(&auto, &drift);
    assert!(drift.dec_rms < auto.dec_rms * 1.1);
}

#[tokio::test]
#[ignore = "slow"]
async fn without_a_drift_it_guides_like_auto_resist_switch() {
    without_a_drift_it_guides_like_auto(GuideAlgorithmKind::ResistSwitch).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn without_a_drift_it_guides_like_auto_predictive() {
    without_a_drift_it_guides_like_auto(GuideAlgorithmKind::Predictive).await;
}

async fn a_reversing_drift_gives_up_the_direction_and_never_guides_against_it(
    kind: GuideAlgorithmKind,
) {
    // +1″/min falling to −1″/min over the hour (through 0 after 30 minutes), on the 12″ backlash
    // mount
    let dec = AlgorithmSettings::new(kind);
    let auto = guide(
        reversing_drift(30.0, 1),
        DecGuideMode::Auto,
        dec.clone(),
        Duration::from_mins(60),
        GuideOptions::default(),
    )
    .await;
    let drift = guide(
        reversing_drift(30.0, 1),
        DecGuideMode::Drift,
        dec,
        Duration::from_mins(60),
        GuideOptions::default(),
    )
    .await;
    print(&auto, &drift);

    // South, both directions once the drift fades, and North only once the reversed drift holds
    // whatever the dead band (Predictive reverses too often for the dead band to be learned
    // within the hour: both directions to the end)
    let directions: Vec<_> = drift
        .notes
        .iter()
        .filter(|n| n.kind == DecDirectionNoteKind::Switch)
        .map(|n| n.direction)
        .collect();
    assert_eq!(
        directions.iter().take(2).copied().collect::<Vec<_>>(),
        [DecGuideDirection::South, DecGuideDirection::Both]
    );
    let rest: Vec<_> = directions.iter().skip(2).collect();
    assert!(!rest.contains(&&DecGuideDirection::South));
    assert!(rest.len() <= 2);
    assert!(drift.dec_rms < auto.dec_rms * 1.3);
}

#[tokio::test]
#[ignore = "slow"]
async fn a_reversing_drift_gives_up_the_direction_and_never_guides_against_it_resist_switch() {
    a_reversing_drift_gives_up_the_direction_and_never_guides_against_it(
        GuideAlgorithmKind::ResistSwitch,
    )
    .await;
}

#[tokio::test]
#[ignore = "slow"]
async fn a_reversing_drift_gives_up_the_direction_and_never_guides_against_it_predictive() {
    a_reversing_drift_gives_up_the_direction_and_never_guides_against_it(
        GuideAlgorithmKind::Predictive,
    )
    .await;
}

#[derive(Default)]
struct Learned {
    drifts: Vec<f64>,
    seeing: Vec<f64>,
    suppressed: usize,
    north: usize,
}

#[tokio::test]
async fn predictive_learns_only_the_dec_pulses_that_went_out() {
    // South only against the drift: Predictive keeps asking for North pulses that the direction
    // suppresses. Its own drift estimate shows what it learned; had it counted the suppressed
    // pulses as sent, it would read them as a much faster North drift
    let learned = Arc::new(Mutex::new(Learned::default()));
    let output = learned.clone();
    guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        predictive(),
        Duration::from_mins(20),
        GuideOptions {
            on_event: Some(Box::new(move |g, e| {
                if let GuiderEvent::GuideStep(s) = e
                    && !s.is_settling
                    && s.time > 480.0
                    && g.drift_dec_direction_now() == Some(GuideDirection::South)
                {
                    let mut o = output.lock().unwrap();
                    o.suppressed += usize::from(s.dec_distance_guide < 0.0);
                    o.north += usize::from(s.dec_direction == Some(GuideDirection::North));
                    let (drift, seeing) = g.with_algorithms(|_, dec| {
                        let state = as_predictive(dec).unwrap().state();
                        (state.drift_px_per_sec, state.seeing_px)
                    });
                    o.drifts.push(drift * s.pixel_scale * 60.0);
                    o.seeing.push(seeing);
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let learned = learned.lock().unwrap();
    let average = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    println!(
        "{} frames South only, {} North requests suppressed, Predictive's drift {:.2}″/min (true 1.00), seeing {:.3} px",
        learned.drifts.len(),
        learned.suppressed,
        average(&learned.drifts),
        average(&learned.seeing)
    );
    assert_eq!(learned.north, 0);
    assert!(learned.suppressed > learned.drifts.len() / 5);
    assert!((average(&learned.drifts) - 1.0).abs() <= 0.2);
}

#[derive(Default)]
struct DitherRun {
    dither: Option<Pending<SettleResult>>,
    switches_at_dither: i64,
    while_settling: Vec<Option<GuideDirection>>,
    afterwards: Vec<Option<GuideDirection>>,
}

#[tokio::test]
async fn settling_after_a_dither_guides_both_ways_and_keeps_the_drift() {
    let observed = Arc::new(Mutex::new(DitherRun {
        switches_at_dither: -1,
        ..DitherRun::default()
    }));
    let output = observed.clone();
    let run = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        resist_switch(),
        Duration::from_mins(12),
        GuideOptions {
            on_event: Some(Box::new(move |g, e| {
                let GuiderEvent::GuideStep(step) = e else {
                    return;
                };
                let mut o = output.lock().unwrap();
                if o.dither.is_none() && step.time > 360.0 && !step.is_settling {
                    o.switches_at_dither = i64::from(g.dec_direction().unwrap().switches);
                    o.dither = Some(Pending::new(g.dither(
                        5.0,
                        false,
                        SETTLE,
                        CancellationToken::new(),
                    )));
                } else if o.dither.is_some() {
                    let now = g.drift_dec_direction_now();
                    if step.is_settling {
                        o.while_settling.push(now);
                    } else {
                        o.afterwards.push(now);
                    }
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let mut dither = observed.lock().unwrap().dither.take().unwrap();
    assert!(dither.get().await.success);
    let observed = observed.lock().unwrap();
    assert!(
        !observed.while_settling.is_empty(),
        "the dither has settling frames"
    );
    assert!(
        observed.while_settling.iter().all(Option::is_none),
        "both directions while settling"
    );
    assert!(observed.afterwards.contains(&Some(GuideDirection::South)));
    let switches = run
        .notes
        .iter()
        .filter(|n| n.kind == DecDirectionNoteKind::Switch)
        .count();
    assert_eq!(
        i64::try_from(switches).unwrap(),
        observed.switches_at_dither,
        "a dither keeps the direction and the drift"
    );
    let first = run.steps[0].t;
    assert!(
        !run.notes
            .iter()
            .any(|n| n.kind == DecDirectionNoteKind::Reset && seconds_since(first, n.t) > 60.0)
    );
}

#[derive(Default)]
struct Interrupted {
    dither: Option<Pending<SettleResult>>,
    flag: bool,
    modes_after: Vec<DecGuideMode>,
}

#[tokio::test]
async fn a_settle_cut_short_by_a_stop_leaves_the_one_direction_mode() {
    // a dither lets Dec guide both ways while settling; only a settle that finished put South
    // back, so a stop in the middle left the guider in Auto for good
    let observed = Arc::new(Mutex::new(Interrupted::default()));
    let output = observed.clone();
    guide(
        backlash_drift(1),
        DecGuideMode::South,
        resist_switch(),
        Duration::from_mins(12),
        GuideOptions {
            on_event: Some(Box::new(move |g, e| {
                let GuiderEvent::GuideStep(step) = e else {
                    return;
                };
                let mut o = output.lock().unwrap();
                if o.dither.is_none() && step.time > 300.0 && !step.is_settling {
                    o.dither = Some(Pending::new(g.dither(
                        5.0,
                        false,
                        SETTLE,
                        CancellationToken::new(),
                    )));
                } else if o.dither.is_some() && !o.flag && step.is_settling {
                    o.flag = true;
                    g.stop_guiding();
                    drop(g.start_guiding(SETTLE, false, CancellationToken::new()));
                } else if o.flag && !step.is_settling {
                    o.modes_after.push(g.dec_guide_mode_now());
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let observed = observed.lock().unwrap();
    assert!(observed.flag);
    assert!(!observed.modes_after.is_empty(), "frames after");
    assert!(
        observed
            .modes_after
            .iter()
            .all(|&m| m == DecGuideMode::South)
    );
}

#[tokio::test]
async fn a_dec_mode_chosen_while_settling_holds_after_the_settle() {
    // the settle's end wrote the mode saved at the dither back over the one chosen meanwhile
    let observed = Arc::new(Mutex::new(Interrupted::default()));
    let output = observed.clone();
    guide(
        backlash_drift(1),
        DecGuideMode::South,
        resist_switch(),
        Duration::from_mins(10),
        GuideOptions {
            on_event: Some(Box::new(move |g, e| {
                let GuiderEvent::GuideStep(step) = e else {
                    return;
                };
                let mut o = output.lock().unwrap();
                if o.dither.is_none() && step.time > 300.0 && !step.is_settling {
                    o.dither = Some(Pending::new(g.dither(
                        5.0,
                        false,
                        SETTLE,
                        CancellationToken::new(),
                    )));
                } else if o.dither.is_some() && !o.flag && step.is_settling {
                    o.flag = true;
                    g.update_settings(GuiderSettings {
                        dec_guide_mode: DecGuideMode::Auto,
                        ..g.settings()
                    });
                } else if o.flag && !step.is_settling {
                    o.modes_after.push(g.dec_guide_mode_now());
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let mut dither = observed.lock().unwrap().dither.take().unwrap();
    assert!(dither.get().await.success);
    let observed = observed.lock().unwrap();
    assert!(!observed.modes_after.is_empty(), "frames after");
    assert!(
        observed
            .modes_after
            .iter()
            .all(|&m| m == DecGuideMode::Auto)
    );
}

#[tokio::test]
async fn drift_chosen_again_starts_with_both_directions() {
    // the corrector lives on across settings changes: Drift → Auto → Drift with no measured
    // frame in between (paused, star lost) kept the direction of the first Drift run for deduced
    // moves and the next frame
    let attached = Arc::new(Mutex::new(None));
    let slot = attached.clone();
    guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        resist_switch(),
        Duration::from_mins(12),
        GuideOptions {
            attach: Some(Box::new(move |g, _, _| {
                *slot.lock().unwrap() = Some(g.clone());
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let guider = attached.lock().unwrap().take().unwrap();
    assert_eq!(
        guider.drift_dec_direction_now(),
        Some(GuideDirection::South),
        "the drift run picked South"
    );
    guider.update_settings(GuiderSettings {
        dec_guide_mode: DecGuideMode::Auto,
        ..guider.settings()
    });
    guider.update_settings(GuiderSettings {
        dec_guide_mode: DecGuideMode::Drift,
        ..guider.settings()
    });
    assert_eq!(guider.drift_dec_direction_now(), None);
}

#[tokio::test]
async fn a_settings_change_keeps_the_backlash_compensation_and_the_limiter() {
    use ferrosky_guide_engine::algorithms::pulse_limiter::SharedPulseLimiter;
    use support::dec_drift::drift_without_backlash;

    // every settings change (TNS, the coach) built a new limiter and compensation: the
    // compensation forgot its last direction (the next reversal went out without it) and the
    // limiter its raised Dec maximum and grace
    type Seen = (usize, SharedPulseLimiter, Option<GuideDirection>, i32);
    let observed = Arc::new(Mutex::new((None::<Seen>, None::<Seen>)));
    let output = observed.clone();
    guide(
        drift_without_backlash(1),
        DecGuideMode::Auto,
        resist_switch(),
        Duration::from_mins(8),
        GuideOptions {
            configure: Some(Box::new(|s| GuiderSettings {
                max_dec_duration_ms: 250,
                backlash: BacklashSettings {
                    enabled: true,
                    pulse_ms: 300,
                    ..s.backlash.clone()
                },
                ..s
            })),
            on_event: Some(Box::new(move |g, e| {
                let mut o = output.lock().unwrap();
                let GuiderEvent::GuideStep(step) = e else {
                    return;
                };
                if step.is_settling || step.time < 300.0 || o.1.is_some() {
                    return;
                }
                let seen = g.with_backlash_and_limiter(|backlash, limiter| {
                    (
                        std::ptr::from_ref(backlash).cast::<()>() as usize,
                        limiter.clone(),
                        backlash.last_direction(),
                        limiter.lock().max_dec_duration_ms(),
                    )
                });
                if o.0.is_none() {
                    o.0 = Some(seen);
                    g.update_settings(g.settings());
                } else {
                    o.1 = Some(seen);
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let (before, after) = observed.lock().unwrap().clone();
    let before = before.unwrap();
    let after = after.unwrap();
    assert_eq!(after.0, before.0);
    assert!(after.1.ptr_eq(&before.1));
    assert!(before.2.is_some(), "Dec was guided before the change");
    assert!(
        after.2.is_some(),
        "the compensation keeps its last direction"
    );
    assert_eq!(
        after.3, 300,
        "the compensation's pulse stays above the configured 250 ms maximum"
    );
}

#[tokio::test]
async fn choosing_the_drift_mode_while_guiding_uses_the_drift_measured_so_far() {
    let observed = Arc::new(Mutex::new((None::<DecDirectionState>, None::<f64>)));
    let output = observed.clone();
    let run = guide(
        backlash_drift(1),
        DecGuideMode::Auto,
        resist_switch(),
        Duration::from_mins(10),
        GuideOptions {
            on_event: Some(Box::new(move |g, e| {
                let mut o = output.lock().unwrap();
                if let GuiderEvent::GuideStep(step) = e
                    && !step.is_settling
                    && o.1.is_none()
                    && step.time > 300.0
                {
                    o.0 = g.dec_direction();
                    o.1 = Some(step.time);
                    g.update_settings(GuiderSettings {
                        dec_guide_mode: DecGuideMode::Drift,
                        ..g.settings()
                    });
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let (before, changed_at) = *observed.lock().unwrap();
    assert!(before.is_none(), "no Dec direction in Auto");
    let pick = run
        .notes
        .iter()
        .find(|n| n.kind == DecDirectionNoteKind::Switch)
        .expect("a direction is picked");
    let picked_at = seconds_since(run.steps[0].t, pick.t);
    let changed_at = changed_at.unwrap();
    println!(
        "Drift chosen at {changed_at:.0} s, {:?} at {picked_at:.0} s: {}",
        pick.direction, pick.message
    );
    assert!(
        picked_at < changed_at + 10.0,
        "the drift was measured and held in Auto already: picked on the next frame"
    );
    assert_eq!(pick.direction, DecGuideDirection::South);
}

#[tokio::test]
#[ignore = "slow"]
async fn backlash_compensation_acts_only_while_both_directions_are_guided() {
    // compensation for the 12″ (1.6 s) dead band: while South is guided, a suppressed North
    // request once made the next South pulse carry it, which moved the mount far more than the
    // step reported (3.67″ Dec RMS against 0.12″). It still acts while both directions are
    // guided, which costs a little in the first minutes (0.21″ against 0.11″ here).
    let compensated = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        predictive(),
        Duration::from_mins(12),
        GuideOptions {
            configure: Some(Box::new(|s| GuiderSettings {
                backlash: BacklashSettings {
                    enabled: true,
                    pulse_ms: 1500,
                    ..BacklashSettings::default()
                },
                ..s
            })),
            ..GuideOptions::default()
        },
    )
    .await;
    let plain = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        predictive(),
        Duration::from_mins(12),
        GuideOptions::default(),
    )
    .await;
    println!(
        "with compensation {compensated}, directions {}",
        compensated.timeline()
    );
    println!("without           {plain}, directions {}", plain.timeline());
    assert!(compensated.timeline().starts_with("South@"));
    assert!(compensated.dec_rms < 2.0 * plain.dec_rms);
}

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "faithful port of the C# case")]
async fn a_lost_star_keeps_the_drift_while_a_flip_and_another_binning_start_over() {
    use ferrosky_guide_engine::algorithms::dec_drift_estimator::DriftEstimate;
    use ferrosky_guide_engine::simulation::config::TransparencyWindow;
    use ferrosky_guide_engine::simulation::simulator::Simulator;

    // one run in Drift: once South is guided, clouds hide the star for 20 s (the drift and the
    // direction stay, the open-loop position continues in a new segment); then a meridian flip
    // while paused and another binning, each of which starts over with both directions
    #[derive(Default)]
    #[allow(clippy::struct_field_names, reason = "the C# names (lost frames)")]
    struct Lost {
        sim: Option<Arc<Simulator>>,
        phase: i32,
        cloud_end: f64,
        lost: usize,
        before: Option<DriftEstimate>,
        after: Option<DriftEstimate>,
        before_state: Option<DecDirectionState>,
        after_state: Option<DecDirectionState>,
        flipped: Option<DecDirectionState>,
    }
    let observed = Arc::new(Mutex::new(Lost::default()));
    let slot = observed.clone();
    let output = observed.clone();
    let run = guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        resist_switch(),
        Duration::from_mins(11),
        GuideOptions {
            attach: Some(Box::new(move |_, _, s| {
                slot.lock().unwrap().sim = Some(s.clone());
            })),
            on_event: Some(Box::new(move |g, e| {
                let mut o = output.lock().unwrap();
                let sim = o.sim.clone().unwrap();
                match (o.phase, e) {
                    (0, GuiderEvent::GuideStep(s))
                        if !s.is_settling
                            && s.time > 240.0
                            && g.dec_direction()
                                .is_some_and(|d| d.direction == DecGuideDirection::South) =>
                    {
                        o.before = g.open_loop_dec_drift();
                        o.before_state = g.dec_direction();
                        sim.sky.add_transparency_window(TransparencyWindow::new(
                            sim.now() + 1.0,
                            sim.now() + 21.0,
                            0.0,
                            0.0,
                        ));
                        o.cloud_end = s.time + 21.0;
                        o.phase = 1;
                    }
                    (1, GuiderEvent::StarLost(_)) => o.lost += 1,
                    (1, GuiderEvent::GuideStep(s))
                        if !s.is_settling && s.time > o.cloud_end + 60.0 =>
                    {
                        o.after = g.open_loop_dec_drift();
                        o.after_state = g.dec_direction();
                        g.pause(false);
                        o.phase = 2;
                    }
                    (2, GuiderEvent::Paused { .. }) => {
                        sim.mount.meridian_flip();
                        g.resume();
                        o.phase = 3;
                    }
                    (3, GuiderEvent::Resumed { .. }) => {
                        o.flipped = g.dec_direction();
                        g.update_settings(GuiderSettings {
                            binning: 2,
                            ..g.settings()
                        });
                        o.phase = 4;
                    }
                    _ => {}
                }
            })),
            ..GuideOptions::default()
        },
    )
    .await;

    let o = observed.lock().unwrap();
    let resets: Vec<_> = run
        .notes
        .iter()
        .filter(|n| n.kind == DecDirectionNoteKind::Reset)
        .map(|n| n.message.clone())
        .collect();
    let before = o.before.unwrap();
    let after = o.after.unwrap();
    println!(
        "drift {:.3} ± {:.3} px/min before the clouds ({} frames lost), {:.3} ± {:.3} after; resets: {}",
        before.px_per_sec * 60.0,
        before.sigma_px_per_sec * 60.0,
        o.lost,
        after.px_per_sec * 60.0,
        after.sigma_px_per_sec * 60.0,
        resets.join(" | ")
    );
    assert_eq!(o.phase, 4);
    assert!(o.lost > 3);
    assert!(
        (after.px_per_sec - before.px_per_sec).abs()
            <= 3.0 * before.sigma_px_per_sec.max(after.sigma_px_per_sec)
    );
    let after_state = o.after_state.unwrap();
    assert_eq!(after_state.direction, DecGuideDirection::South);
    assert_eq!(
        after_state.switches,
        o.before_state.unwrap().switches,
        "a lost star is no reason to change the direction"
    );

    let flipped = o.flipped.unwrap();
    assert_eq!(flipped.direction, DecGuideDirection::Both);
    assert_eq!(flipped.switches, 0);
    assert_eq!(
        resets
            .iter()
            .filter(|m| m.starts_with("meridian flip:"))
            .count(),
        1
    );
    assert_eq!(
        resets
            .iter()
            .filter(|m| m.starts_with("binning changed:"))
            .count(),
        1
    );
}

/// A writer the test reads back.
#[derive(Clone, Default)]
struct Text(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Text {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_guide_log_notes_the_mode_and_every_direction_change() {
    let text = Text::default();
    let attached = Arc::new(Mutex::new(None));
    let slot = attached.clone();
    let writer = text.clone();
    guide(
        backlash_drift(1),
        DecGuideMode::Drift,
        resist_switch(),
        Duration::from_mins(6),
        GuideOptions {
            from_sec: 0.0,
            attach: Some(Box::new(move |g, clock, sim| {
                let log = Arc::new(GuidingLog::new(writer, clock.clone(), None));
                log.enable_logging();
                let bridge = Arc::new(GuideLogBridge::new(
                    log.clone(),
                    sim.mount.clone(),
                    Arc::new(GuideLogContext::default),
                ));
                bridge.attach(g);
                *slot.lock().unwrap() = Some((log, bridge));
            })),
            ..GuideOptions::default()
        },
    )
    .await;
    let (log, bridge) = attached.lock().unwrap().take().unwrap();
    bridge.dispose();
    log.close();

    let text = String::from_utf8(text.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("DEC guide mode = Drift"));
    assert!(text.contains("INFO: Dec guide direction: guiding South only: Dec drift"));
    assert!(
        !text.contains("Dec guide direction: guiding started"),
        "resets go to the debug log only"
    );
}
