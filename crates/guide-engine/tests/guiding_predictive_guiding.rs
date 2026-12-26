// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/PredictiveGuidingTests.cs

//! Predictive algorithm settings, telemetry and correction quality in the guide loop.

#![allow(
    clippy::float_cmp,
    reason = "ported assertions check exact applied settings"
)]

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::{
    GuideAlgorithm, GuideAlgorithmKind,
    axis_corrector::DEFAULT_MIN_PULSE_MS,
    periodic_error::PeriodicErrorModel,
    predictive::{
        PredictiveAlgorithm, PredictiveNoteKind, PredictivePhase, as_predictive, as_predictive_mut,
    },
};
use ferrosky_guide_engine::core::{GuideAxis, Time};
use ferrosky_guide_engine::guiding::{AlgorithmSettings, GuiderEvent, GuiderSettings};
use ferrosky_guide_engine::simulation::{scenario::SimulatorScenario, simulator::Simulator};
use tokio_util::sync::CancellationToken;

use support::closed_loop::{Harness, SETTLE, guided_run};
use support::measurement_noise::{Clouds, Frame, faint_field, guide as noise_guide, median, rms};
use support::periodic_error_harness::{
    GuideOptions, Midway, WORM_PERIOD, guide, worm, worm_default,
};

fn predictive(parameters: &[(&str, f64)]) -> AlgorithmSettings {
    AlgorithmSettings {
        kind: GuideAlgorithmKind::Predictive,
        parameters: (!parameters.is_empty()).then(|| {
            parameters
                .iter()
                .map(|&(key, value)| (key.to_owned(), value))
                .collect()
        }),
    }
}

fn predictive_harness() -> Harness {
    Harness::new(SimulatorScenario::good_mount(), Some(&both_predictive))
}

fn both_predictive(settings: GuiderSettings) -> GuiderSettings {
    GuiderSettings {
        ra_algorithm: predictive(&[]),
        dec_algorithm: predictive(&[]),
        ..settings
    }
}

async fn comparison(scenario: SimulatorScenario) {
    let hysteresis = AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis);
    let resist_switch = AlgorithmSettings::new(GuideAlgorithmKind::ResistSwitch);
    let classic = guided_run(
        scenario.clone(),
        hysteresis,
        resist_switch.clone(),
        None,
        None,
        None,
    )
    .await
    .rms;
    let predictive_ra = guided_run(
        scenario.clone(),
        predictive(&[]),
        resist_switch,
        None,
        None,
        None,
    )
    .await
    .rms;
    let both = guided_run(
        scenario.clone(),
        predictive(&[]),
        predictive(&[]),
        None,
        None,
        None,
    )
    .await
    .rms;
    println!(
        "{}: true RMS classic {classic:.3}″, predictive RA {predictive_ra:.3}″, predictive both {both:.3}″",
        scenario.name
    );
    assert!(predictive_ra < classic);
    assert!(both < classic * 0.9);
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_beats_classic_good_mount() {
    comparison(SimulatorScenario::good_mount()).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_beats_classic_high_seeing() {
    comparison(SimulatorScenario::high_seeing()).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_beats_classic_poor_periodic_error() {
    comparison(SimulatorScenario::poor_periodic_error()).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_beats_classic_backlash() {
    comparison(SimulatorScenario::backlash()).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn predictive_beats_classic_clouds() {
    comparison(SimulatorScenario::clouds()).await;
}

/// The algorithm notes of a 25 minute guided run (C# `ClosedLoopTests.GuidedRun` with an event
/// callback).
async fn notes_of(
    ra: AlgorithmSettings,
    dec: AlgorithmSettings,
) -> Vec<(GuideAxis, PredictiveNoteKind, String)> {
    let notes = Arc::new(Mutex::new(Vec::new()));
    let output = notes.clone();
    guided_run(
        SimulatorScenario::good_mount(),
        ra,
        dec,
        Some(Box::new(move |event: &GuiderEvent| {
            if let GuiderEvent::AlgorithmNote {
                axis,
                kind,
                message,
                ..
            } = event
            {
                output.lock().unwrap().push((*axis, *kind, message.clone()));
            }
        })),
        None,
        None,
    )
    .await;
    notes.lock().unwrap().clone()
}

#[tokio::test]
#[ignore = "slow"]
async fn guider_emits_the_notes_of_both_axes() {
    let notes = notes_of(predictive(&[]), predictive(&[])).await;
    for axis in [GuideAxis::Ra, GuideAxis::Dec] {
        let kinds: Vec<_> = notes
            .iter()
            .filter(|(a, _, _)| *a == axis)
            .map(|(_, kind, _)| *kind)
            .collect();
        assert_eq!(kinds[0], PredictiveNoteKind::Restart);
        for kind in [
            PredictiveNoteKind::Takeover,
            PredictiveNoteKind::Learned,
            PredictiveNoteKind::Summary,
        ] {
            assert!(kinds.contains(&kind), "{axis:?}: {kind:?}");
        }
    }
    let message = &notes
        .iter()
        .find(|(_, kind, _)| *kind == PredictiveNoteKind::Restart)
        .unwrap()
        .2;
    assert!(message.contains("guiding started"));
}

#[tokio::test]
#[ignore = "slow"]
async fn classic_algorithms_emit_no_notes() {
    let notes = notes_of(
        AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis),
        AlgorithmSettings::new(GuideAlgorithmKind::ResistSwitch),
    )
    .await;
    assert_eq!(notes.len(), 0);
}

async fn pulses(minimum: Option<i32>) -> Vec<i32> {
    let durations = Arc::new(Mutex::new(Vec::new()));
    let output = durations.clone();
    let configure = move |settings: GuiderSettings| {
        let mut settings = settings;
        if let Some(value) = minimum {
            settings.min_pulse_ms = value;
        }
        settings
    };
    guided_run(
        SimulatorScenario::good_mount(),
        predictive(&[]),
        predictive(&[]),
        Some(Box::new(move |event: &GuiderEvent| {
            // recovery moves (fast recenter) are not algorithm pulses
            if let GuiderEvent::GuideStep(step) = event
                && !step.is_recenter_move
            {
                output.lock().unwrap().extend(
                    [step.ra_duration, step.dec_duration]
                        .into_iter()
                        .filter(|&d| d > 0),
                );
            }
        })),
        minimum
            .is_some()
            .then_some(&configure as &dyn Fn(GuiderSettings) -> GuiderSettings),
        Some(Duration::from_mins(8)),
    )
    .await;
    durations.lock().unwrap().clone()
}

#[tokio::test]
async fn no_guide_pulse_is_shorter_than_the_minimum() {
    let with_minimum = pulses(None).await;
    let any_length = pulses(Some(0)).await;
    println!(
        "default minimum: {} pulses, shortest {} ms; none (PHD2): {} pulses, {} under {DEFAULT_MIN_PULSE_MS} ms",
        with_minimum.len(),
        with_minimum.iter().min().copied().unwrap_or_default(),
        any_length.len(),
        any_length
            .iter()
            .filter(|&&d| d < DEFAULT_MIN_PULSE_MS)
            .count()
    );
    assert_ne!(with_minimum.len(), 0);
    assert!(with_minimum.iter().all(|&p| p >= DEFAULT_MIN_PULSE_MS));
    assert!(
        any_length
            .into_iter()
            .filter(|&p| p < DEFAULT_MIN_PULSE_MS)
            .count()
            > 10
    );
}

#[derive(Clone, Copy)]
struct Axis {
    address: usize,
    kind: GuideAlgorithmKind,
    learned: i32,
    phase: Option<PredictivePhase>,
    pace: Option<f64>,
    min_move: f64,
}

fn axis(value: &dyn GuideAlgorithm) -> Axis {
    let predict = as_predictive(value);
    Axis {
        address: std::ptr::from_ref(value).cast::<()>() as usize,
        kind: value.kind(),
        learned: predict.map_or(0, |p| p.state().frames_learned),
        phase: predict.map(|p| p.state().phase),
        pace: predict.map(PredictiveAlgorithm::pace),
        min_move: value.min_move(),
    }
}

#[derive(Default)]
struct Observations {
    step: usize,
    changes: usize,
    snapshots: BTreeMap<usize, ([Axis; 2], i32)>,
}

async fn retune(at: Vec<(usize, GuiderSettings)>) -> Observations {
    let harness = predictive_harness();
    let observed = Arc::new(Mutex::new(Observations::default()));
    let output = observed.clone();
    let guider = Arc::downgrade(&harness.guider);
    harness.set_on_event(move |event| {
        let mut output = output.lock().unwrap();
        match event {
            GuiderEvent::SettingsChanged { .. } => output.changes += 1,
            GuiderEvent::GuideStep(step) if !step.is_settling => {
                let guider = guider.upgrade().unwrap();
                output.step += 1;
                let current = output.step;
                let algorithms = guider.with_algorithms(|ra, dec| [axis(ra), axis(dec)]);
                let frames = guider
                    .statistics()
                    .map_or(0, |stats| stats.session.included_frames);
                output.snapshots.insert(current, (algorithms, frames));
                if let Some((_, settings)) = at.iter().find(|(index, _)| *index == current) {
                    guider.update_settings(settings.clone());
                }
            }
            _ => {}
        }
    });
    drop(harness.start_guiding());
    harness.run_for(Duration::from_mins(12)).await;
    harness.clear_on_event();
    Arc::try_unwrap(observed)
        .unwrap_or_else(|_| panic!("event handler released"))
        .into_inner()
        .unwrap()
}

#[tokio::test]
async fn parameter_changes_keep_what_it_learned_per_axis() {
    let settings = predictive_harness().guider.settings();
    let tuned = GuiderSettings {
        ra_algorithm: predictive(&[("pace", 0.8)]),
        dec_algorithm: predictive(&[("minMove", 0.05)]),
        ..settings
    };
    let changed = GuiderSettings {
        ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis),
        ..tuned.clone()
    };
    let observed = retune(vec![(150, tuned), (160, changed)]).await;
    assert!(observed.snapshots.contains_key(&170));
    let [ra, dec] = observed.snapshots[&150].0;
    let [ra_tuned, dec_tuned] = observed.snapshots[&155].0;
    assert_eq!(ra.address, ra_tuned.address);
    assert_eq!(dec.address, dec_tuned.address);
    assert_eq!(ra_tuned.pace, Some(0.8));
    assert_eq!(dec_tuned.min_move, 0.05);
    assert_eq!(observed.changes, 2);
    let [ra_changed, dec_unchanged] = observed.snapshots[&165].0;
    assert_eq!(ra_changed.kind, GuideAlgorithmKind::Hysteresis);
    assert_eq!(dec_unchanged.address, dec.address);
    // C# reads both algorithm objects after the run: RA as it was when Hysteresis replaced it
    // (the last frame it guided, step 160), Dec at the end
    let ra_final = observed.snapshots[&160].0[0];
    let dec_final = observed.snapshots.values().next_back().unwrap().0[1];
    assert_eq!(ra_final.address, ra.address);
    assert_eq!(dec_final.address, dec.address);
    assert!(dec_final.learned > ra_final.learned);
    assert_ne!(dec_final.phase, Some(PredictivePhase::Learning));
    assert!(ra_final.learned >= PredictiveAlgorithm::SCORE_WINDOW_FRAMES);
}

#[tokio::test]
async fn unchanged_settings_applied_again_keep_what_it_learned() {
    let observed = retune(vec![(150, predictive_harness().guider.settings())]).await;
    let (before, before_frames) = observed.snapshots[&150];
    let (after, after_frames) = observed.snapshots[&160];
    assert_eq!(before.map(|a| a.address), after.map(|a| a.address));
    assert!(after_frames > before_frames);
}

#[derive(Default)]
struct DitherProgress {
    steps: usize,
    learned_at_dither: Option<i32>,
    learned_at_settled: Option<i32>,
    settle_frames: usize,
}

#[tokio::test]
async fn settling_after_a_dither_teaches_nothing() {
    let harness = predictive_harness();
    let progress = Arc::new(Mutex::new(DitherProgress::default()));
    let output = progress.clone();
    let weak = Arc::downgrade(&harness.guider);
    harness.set_on_event(move |event| {
        let guider = weak.upgrade().unwrap();
        let mut output = output.lock().unwrap();
        let learned =
            || guider.with_algorithms(|ra, _| as_predictive(ra).unwrap().state().frames_learned);
        match event {
            GuiderEvent::GuideStep(step) if !step.is_settling => {
                output.steps += 1;
                if output.steps == 200 {
                    output.learned_at_dither = Some(learned());
                    drop(guider.dither(4.0, false, SETTLE, CancellationToken::new()));
                }
            }
            GuiderEvent::GuideStep(_)
                if output.learned_at_dither.is_some() && output.learned_at_settled.is_none() =>
            {
                output.settle_frames += 1;
            }
            GuiderEvent::SettleDone { .. }
                if output.learned_at_dither.is_some() && output.learned_at_settled.is_none() =>
            {
                output.learned_at_settled = Some(learned());
            }
            _ => {}
        }
    });
    drop(harness.start_guiding());
    harness.run_for(Duration::from_mins(14)).await;
    let progress = progress.lock().unwrap();
    assert!(progress.settle_frames > 2);
    let started = progress.learned_at_dither.unwrap();
    let settled = progress.learned_at_settled.unwrap();
    assert!((started..=started + 1).contains(&settled));
    assert!(
        harness
            .guider
            .with_algorithms(|ra, _| as_predictive(ra).unwrap().state().frames_learned)
            > settled + 50
    );
}

#[test]
fn only_the_parameters_changing_keeps_it_other_changes_start_over() {
    let harness = predictive_harness();
    let guider = &harness.guider;
    let settings = guider.settings();
    let tuned = GuiderSettings {
        ra_algorithm: predictive(&[("pace", 0.7)]),
        ..settings.clone()
    };
    let different_min_move = GuiderSettings {
        min_move_px: Some(0.2),
        ..settings.clone()
    };
    let rebinned = GuiderSettings {
        binning: 2,
        ..settings.clone()
    };
    let classic = GuiderSettings {
        ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Hysteresis),
        ..settings.clone()
    };
    let classic_tuned = GuiderSettings {
        ra_algorithm: AlgorithmSettings {
            kind: GuideAlgorithmKind::Hysteresis,
            parameters: Some(BTreeMap::from([("aggression".to_owned(), 0.5)])),
        },
        ..classic.clone()
    };
    guider.with_algorithms_mut(|ra, _| {
        let learned = as_predictive_mut(ra).unwrap();
        *learned = PredictiveAlgorithm::new(false);
        for step in 0_u32..150 {
            let now = Time::UNIX_EPOCH + Duration::from_secs(2 * u64::from(step));
            let applied = learned.result_at(0.1 * f64::from(step).sin(), now);
            learned.correction_applied(applied);
        }
        learned.take_notes();
    });
    let read = || guider.with_algorithms(|ra, _| axis(ra));
    let take_notes = || {
        let notes = Arc::new(Mutex::new(Vec::new()));
        let output = notes.clone();
        guider.with_algorithms_mut(move |ra, _| {
            *output.lock().unwrap() = as_predictive_mut(ra).unwrap().take_notes();
        });
        Arc::try_unwrap(notes).unwrap().into_inner().unwrap()
    };
    let original = read().address;
    guider.update_settings(settings.clone());
    assert_eq!(read().address, original);
    guider.update_settings(different_min_move);
    assert_eq!(read().address, original);
    assert_eq!(take_notes(), []);

    guider.update_settings(tuned);
    assert_eq!(read().address, original);
    assert_eq!(read().pace, Some(0.7));
    assert_eq!(read().learned, 149);
    let notes = take_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].kind, PredictiveNoteKind::Parameters);
    assert!(notes[0].message.contains("149"));

    guider.update_settings(settings);
    assert_eq!(read().address, original);
    assert_eq!(read().pace, Some(PredictiveAlgorithm::DEFAULT_PACE));
    guider.update_settings(rebinned);
    assert_ne!(read().address, original);
    guider.update_settings(classic.clone());
    assert_eq!(read().kind, GuideAlgorithmKind::Hysteresis);
    let classic_address = read().address;
    guider.update_settings(classic);
    assert_eq!(read().address, classic_address);
    guider.update_settings(classic_tuned);
    assert_ne!(read().address, classic_address);
}

#[test]
fn a_corrupted_stored_curve_is_discarded_and_never_restored() {
    let harness = Harness::new(worm_default(), Some(&both_predictive));
    let corrupt = PeriodicErrorModel {
        teeth: Some(180),
        period_seconds: WORM_PERIOD,
        sin: vec![f64::NAN, 0.0, 0.0],
        cos: vec![0.0; 3],
        cycles: 5.0,
        learned_at: Time::UNIX_EPOCH,
    };
    harness.guider.restore_periodic_error(Some(corrupt));
    let events = harness.events();
    let mut discards = events.iter().filter_map(|event| match event {
        GuiderEvent::PeriodicErrorModelDiscarded { model, .. } => Some(model),
        _ => None,
    });
    assert!(discards.next().unwrap().sin[0].is_nan());
    assert!(discards.next().is_none());
    assert_eq!(events.iter().filter(|event| matches!(event,
        GuiderEvent::AlgorithmNote { message, .. } if message == "stored periodic error model discarded: not a number"
    )).count(), 1);
    assert!(!harness.guider.with_algorithms(|ra, _| {
        as_predictive(ra)
            .unwrap()
            .periodic_error()
            .unwrap()
            .is_significant()
    }));
}

#[test]
fn a_change_of_the_worm_while_guiding_starts_from_the_stored_curve() {
    let ra = |teeth: f64, period: f64| predictive(&[("wormTeeth", teeth), ("wormPeriod", period)]);
    let harness = Harness::new(
        worm_default(),
        Some(&|settings| GuiderSettings {
            ra_algorithm: ra(180.0, 0.0),
            ..settings
        }),
    );
    let original = harness.guider.settings();
    let model = PeriodicErrorModel {
        teeth: Some(180),
        period_seconds: WORM_PERIOD,
        sin: vec![0.7, 0.2, 0.05],
        cos: vec![0.3, 0.1, 0.0],
        cycles: 25.0,
        learned_at: Time::UNIX_EPOCH,
    };
    harness.guider.restore_periodic_error(Some(model));
    let read = || {
        harness.guider.with_algorithms(|ra, _| {
            let state = as_predictive(ra)
                .unwrap()
                .state()
                .periodic_error
                .as_ref()
                .unwrap();
            (
                axis(ra).address,
                state.period_seconds,
                state.teeth,
                state.stable,
            )
        })
    };
    let (address, _, _, stable) = read();
    assert!(stable);
    harness.guider.update_settings(GuiderSettings {
        ra_algorithm: ra(0.0, 478.7),
        ..original.clone()
    });
    assert_eq!(read(), (address, Some(478.7), None, true));
    harness.guider.update_settings(GuiderSettings {
        ra_algorithm: ra(135.0, 0.0),
        ..original.clone()
    });
    let (_, _, teeth, stable) = read();
    assert_eq!(teeth, Some(135));
    assert!(!stable);
    harness.guider.update_settings(original);
    let (_, _, teeth, stable) = read();
    assert_eq!(teeth, Some(180));
    assert!(stable);
}

#[tokio::test]
#[ignore = "slow"]
async fn prediction_cuts_the_periodic_error_of_a_poor_worm() {
    let off = guide(
        worm_default(),
        false,
        Duration::from_mins(75),
        GuideOptions::default(),
    )
    .await;
    let on = guide(
        worm_default(),
        true,
        Duration::from_mins(75),
        GuideOptions::default(),
    )
    .await;
    let off_rms = off.ra_rms(45.0, 75.0);
    let on_rms = on.ra_rms(45.0, 75.0);
    println!("RA RMS without prediction {off_rms:.3}″, with prediction {on_rms:.3}″");
    assert!(on_rms < 0.6 * off_rms);
    assert!(on_rms < 0.35);
    let model = on.models.last().unwrap();
    assert!((model.period_seconds - WORM_PERIOD).abs() <= 0.01 * WORM_PERIOD);
    assert!((model.amplitude_arcsec() - 15.0).abs() <= 3.0);
}

async fn detected_period(physical: bool) {
    let scenario = if physical {
        worm_default()
    } else {
        SimulatorScenario::poor_periodic_error()
    };
    let run = guide(
        scenario,
        true,
        Duration::from_mins(100),
        GuideOptions::default(),
    )
    .await;
    assert_eq!(run.models.last().unwrap().teeth, physical.then_some(180));
}

#[tokio::test]
#[ignore = "slow"]
async fn the_detected_period_snaps_to_a_tooth_count_for_a_physical_worm() {
    detected_period(true).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn the_detected_period_does_not_snap_to_a_tooth_count_without_a_physical_worm() {
    detected_period(false).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn with_the_tooth_count_it_predicts_after_two_worm_turns() {
    let run = guide(
        worm_default(),
        true,
        Duration::from_mins(28),
        GuideOptions {
            teeth: 180,
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(run.predicting_fraction(20.0, 28.0) > 0.9);
    assert_eq!(run.models[0].teeth, Some(180));
    assert!(run.ra_rms(20.0, 28.0) < 0.35);
}

fn between(minutes: u64, change: impl FnOnce(&Simulator) + Send + 'static) -> Midway {
    let mut change = Some(change);
    (
        Duration::from_mins(minutes),
        Box::new(move |guider, sim| {
            guider.stop_guiding();
            change.take().unwrap()(sim);
            drop(guider.start_guiding(SETTLE, false, CancellationToken::new()));
        }),
    )
}

async fn phase_after_flip(teeth: i32, configured: i32) {
    let (change, from, to) = if configured > 0 {
        (25, 28_u32, 45_u32)
    } else {
        (65, 68, 90)
    };
    let run = guide(
        worm(6.0, 5.0, 20.0, teeth),
        true,
        Duration::from_mins(u64::from(to)),
        GuideOptions {
            teeth: configured,
            midway: Some(between(change, |sim| sim.mount.meridian_flip())),
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(run.notes.iter().any(|note| note.contains("meridian flip")));
    let (from, to) = (f64::from(from), f64::from(to));
    if configured > 0 {
        assert!(run.predicting_fraction(from, to) > 0.9);
        assert!(run.ra_rms(from, to) < 0.35);
    } else {
        assert!(run.predicting_fraction(to - 10.0, to) > 0.8);
    }
}

#[tokio::test]
#[ignore = "slow"]
async fn a_meridian_flip_keeps_the_phase_with_135_teeth() {
    phase_after_flip(135, 135).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn a_meridian_flip_keeps_the_phase_with_180_teeth() {
    phase_after_flip(180, 180).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn a_meridian_flip_relearns_the_phase_without_a_tooth_count() {
    phase_after_flip(135, 0).await;
}

async fn caught_up_after_sync(arcminutes: f64) {
    let run = guide(
        worm_default(),
        true,
        Duration::from_mins(60),
        GuideOptions {
            teeth: 180,
            midway: Some(between(25, move |sim| {
                sim.mount.sync(arcminutes / 60.0 / 15.0);
            })),
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(run.ra_rms(35.0, 60.0) < 0.35);
}

#[tokio::test]
#[ignore = "slow"]
async fn a_plate_solve_sync_between_targets_is_caught_up_6() {
    caught_up_after_sync(6.0).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn a_plate_solve_sync_between_targets_is_caught_up_30() {
    caught_up_after_sync(30.0).await;
}

async fn learned_model() -> PeriodicErrorModel {
    guide(
        worm_default(),
        true,
        Duration::from_mins(60),
        GuideOptions::default(),
    )
    .await
    .models
    .pop()
    .unwrap()
}

#[tokio::test]
#[ignore = "slow"]
async fn a_stored_curve_predicts_right_away_after_a_slew() {
    let restore = Some(learned_model().await);
    let elsewhere = worm(2.0, 4.5, 45.0, 180);
    let fresh = guide(
        elsewhere.clone(),
        true,
        Duration::from_mins(15),
        GuideOptions::default(),
    )
    .await;
    let restored = guide(
        elsewhere,
        true,
        Duration::from_mins(15),
        GuideOptions {
            restore,
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(restored.predicting_fraction(3.0, 15.0) > 0.8);
    assert!(restored.ra_rms(3.0, 15.0) < 0.7 * fresh.ra_rms(3.0, 15.0));
}

#[tokio::test]
#[ignore = "slow"]
async fn a_wrong_stored_curve_is_not_applied() {
    let mut model = learned_model().await;
    for coefficient in model.sin.iter_mut().chain(&mut model.cos) {
        *coefficient = -*coefficient;
    }
    let fresh = guide(
        worm_default(),
        true,
        Duration::from_mins(15),
        GuideOptions::default(),
    )
    .await;
    let misled = guide(
        worm_default(),
        true,
        Duration::from_mins(15),
        GuideOptions {
            restore: Some(model),
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(misled.ra_rms(1.0, 15.0) < 1.15 * fresh.ra_rms(1.0, 15.0));
}

fn stale_model() -> PeriodicErrorModel {
    PeriodicErrorModel {
        period_seconds: 700.0,
        sin: vec![1.0, 0.0, 0.0],
        cos: vec![0.0; 3],
        cycles: 8.0,
        learned_at: Time::UNIX_EPOCH,
        teeth: None,
    }
}

#[tokio::test]
#[ignore = "slow"]
async fn a_stored_period_that_does_not_hold_is_discarded() {
    let run = guide(
        worm_default(),
        true,
        Duration::from_mins(50),
        GuideOptions {
            restore: Some(stale_model()),
            ..GuideOptions::default()
        },
    )
    .await;
    assert_eq!(run.discarded.len(), 1);
    assert_eq!(run.discarded[0].period_seconds, 700.0);
    assert!(
        run.models
            .iter()
            .all(|m| (m.period_seconds - 700.0).abs() >= 10.0)
    );
}

#[tokio::test]
#[ignore = "slow"]
async fn without_mount_information_it_learns_from_the_time_and_stores_nothing() {
    let run = guide(
        worm_default(),
        true,
        Duration::from_mins(70),
        GuideOptions {
            no_mount_info: true,
            ..GuideOptions::default()
        },
    )
    .await;
    assert!(run.predicting_fraction(50.0, 70.0) > 0.8);
    assert_eq!(run.models.len(), 0);
}

async fn only_a_stored_curve_of_the_discarded_period_is_deleted(held_seconds: f64, deleted: bool) {
    let stored = stale_model();
    let held = PeriodicErrorModel {
        period_seconds: held_seconds,
        ..stored.clone()
    };
    let run = guide(
        worm_default(),
        true,
        Duration::from_mins(50),
        GuideOptions {
            restore: Some(stored.clone()),
            prepare: Some(Box::new(move |guider| {
                guider.with_algorithms_mut(move |ra, _| {
                    assert!(as_predictive_mut(ra).unwrap().restore_periodic_error(&held));
                });
            })),
            ..GuideOptions::default()
        },
    )
    .await;
    let unstable = format!("{held_seconds:.1} s no longer stable");
    let replaced = format!("period {held_seconds:.1} s replaced by");
    assert!(
        run.notes
            .iter()
            .any(|note| note.contains(&unstable) || note.contains(&replaced))
    );
    if deleted {
        assert_eq!(run.discarded, [stored]);
    } else {
        assert_eq!(run.discarded, []);
    }
}

#[tokio::test]
#[ignore = "slow"]
async fn a_stored_curve_within_two_percent_of_the_discarded_period_is_deleted() {
    only_a_stored_curve_of_the_discarded_period_is_deleted(710.0, true).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn a_stored_curve_outside_two_percent_of_the_discarded_period_is_kept() {
    only_a_stored_curve_of_the_discarded_period_is_deleted(745.0, false).await;
}

#[allow(
    clippy::cast_precision_loss,
    reason = "small test frame counts are exact"
)]
#[tokio::test]
#[ignore = "slow"]
async fn frames_under_thin_clouds_are_trusted_less() {
    let scenario = faint_field(1, Clouds::Short);
    let on = noise_guide(scenario.clone(), true, Duration::from_mins(20)).await;
    let off = noise_guide(scenario, false, Duration::from_mins(20)).await;

    // from minute 6 on: under the thicker clouds (≤ 30 %) and in clear sky
    let thick = |run: &[Frame]| -> Vec<Frame> {
        run.iter()
            .copied()
            .filter(|f| f.seconds >= 360.0 && f.transmission <= 0.3)
            .collect()
    };
    let clear = |run: &[Frame]| -> Vec<Frame> {
        run.iter()
            .copied()
            .filter(|f| f.seconds >= 360.0 && f.transmission >= 1.0)
            .collect()
    };
    let average = |frames: &[Frame], get: fn(&Frame) -> f64| {
        frames.iter().map(get).sum::<f64>() / frames.len() as f64
    };
    let peak_seeing = |run: &[Frame]| {
        run.iter()
            .filter(|f| f.seconds >= 360.0)
            .map(|f| f.seeing_px)
            .fold(f64::NEG_INFINITY, f64::max)
    };
    let gain_on = average(&thick(&on), |f| f.gain);
    let gain_off = average(&thick(&off), |f| f.gain);
    let seeing_on = peak_seeing(&on);
    let seeing_off = peak_seeing(&off);
    let before = on.iter().rfind(|f| f.seconds < 360.0).unwrap().seeing_px;
    let clear_on = clear(&on);
    let usual = clear_on.iter().filter(|f| f.factor == 1.0).count();
    let dim = |run: &[Frame]| -> Vec<Frame> {
        run.iter()
            .copied()
            .filter(|f| f.transmission < 1.0)
            .collect()
    };
    println!(
        "under clouds: variance × {:.1} (median), gain {gain_on:.2} with frame weighting, {gain_off:.2} without;          clear: {:.0}% usual frames; seeing σ {before:.3} px before the clouds, at most {seeing_on:.3} px with frame weighting,          {seeing_off:.3} px without; true RMS {:.3} / {:.3} px, under clouds {:.3} / {:.3} px",
        median(thick(&on).iter().map(|f| f.factor)),
        100.0 * usual as f64 / clear_on.len() as f64,
        rms(&on, 360.0),
        rms(&off, 360.0),
        rms(&dim(&on), 360.0),
        rms(&dim(&off), 360.0),
    );

    assert!(median(thick(&on).iter().map(|f| f.factor)) > 2.0);
    assert!(usual > clear_on.len() * 3 / 4);
    assert!(gain_on < 0.9 * gain_off);
    assert!(seeing_on < 1.2 * before, "the clouds don't count as seeing");
    assert!(seeing_off > seeing_on);
    assert!(off.iter().all(|f| f.factor == 1.0));
}
