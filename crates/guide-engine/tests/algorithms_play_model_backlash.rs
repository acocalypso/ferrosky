// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PlayModelBacklashTests.cs

//! The Dec backlash play model: learning the size and shape of a play, compensation, the gate,
//! calibration seeding and persistence.

mod support;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashCompensation as _;
use ferrosky_guide_engine::algorithms::move_options::MoveOptions;
use ferrosky_guide_engine::algorithms::play_model_backlash::{PlayModelBacklash, PlayModelState};
use ferrosky_guide_engine::algorithms::pulse_limiter::SharedPulseLimiter;
use ferrosky_guide_engine::calibration::calibration_data::DecTakeUpPoint;
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::core::directions::{GuideAxis, GuideDirection};
use ferrosky_guide_engine::simulation::DotnetRandom;
use support::dec_play_loop::{Backlash, DecPlayLoop, add_seconds, gauss, play_of};

const RATE: f64 = 0.00309; // px/ms, the OnStepX of the 2026-10-12 guide log
const T: Time = Time::UNIX_EPOCH;

fn approx(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected} ± {tolerance}, got {actual}"
    );
}

fn in_range<V: PartialOrd + std::fmt::Debug + Copy>(actual: V, low: V, high: V) {
    assert!(
        actual >= low && actual <= high,
        "expected {actual:?} in [{low:?}, {high:?}]"
    );
}

/// Drives the model open loop with a hard play of `play_ms`: alternating runs of `run_pulses`
/// pulses of `pulse_ms`, without noise, so every take-up is measured exactly.
fn learned_with(
    play_ms: f64,
    pulse_ms: i32,
    run_pulses: i32,
    frames: i32,
    prior: f64,
) -> PlayModelBacklash {
    let mut play = PlayModelBacklash::with_prior(prior);
    learn(&mut play, play_ms, pulse_ms, run_pulses, frames);
    play
}

fn learned(play_ms: f64) -> PlayModelBacklash {
    learned_with(play_ms, 200, 6, 400, 900.0)
}

// continues driving a model, e.g. one that learned another play before
fn learn(play: &mut PlayModelBacklash, play_ms: f64, pulse_ms: i32, run_pulses: i32, frames: i32) {
    let mut gap = 0.0;
    let mut moved = 0.0;
    let mut direction = GuideDirection::South;
    for f in 0..frames {
        play.track_results(MoveOptions::GUIDE_STEP, -moved, 0.0, RATE, T);
        if f % run_pulses == 0 {
            direction = if direction == GuideDirection::South {
                GuideDirection::North
            } else {
                GuideDirection::South
            };
        }

        let motor = f64::from(if direction == GuideDirection::South {
            1
        } else {
            -1
        }) * f64::from(pulse_ms);
        let before = gap;
        gap = (gap + motor).clamp(-play_ms / 2.0, play_ms / 2.0);
        play.pulse_sent(direction, pulse_ms);
        moved += (motor - (gap - before)) * RATE; // a South motion reduces a positive offset
    }
}

fn learn_default(play: &mut PlayModelBacklash, play_ms: f64) {
    learn(play, play_ms, 200, 6, 400);
}

fn compensation(play: &mut PlayModelBacklash, direction: GuideDirection, requested_ms: i32) -> i32 {
    let mut amount = requested_ms;
    play.apply(
        MoveOptions::GUIDE_STEP,
        if direction == GuideDirection::South {
            1.0
        } else {
            -1.0
        },
        &mut amount,
        T,
    )
}

// pulses shorter than the play cross it step by step, so the shape of the take-up is seen, not
// only its total
fn learns_the_size_of_a_hard_play_from_its_take_ups(play_ms: f64, pulse_ms: i32) {
    let play = learned_with(play_ms, pulse_ms, 6, 400, 900.0);
    approx(play.values().full_reversal_ms, play_ms, 0.1 * play_ms);
    assert_eq!(play.values().shape, "Hard");
    assert!(play.learn_count() > 10);
}

#[test]
fn learns_the_size_of_a_hard_play_from_its_take_ups_300_100() {
    learns_the_size_of_a_hard_play_from_its_take_ups(300.0, 100);
}

#[test]
fn learns_the_size_of_a_hard_play_from_its_take_ups_600_200() {
    learns_the_size_of_a_hard_play_from_its_take_ups(600.0, 200);
}

#[test]
fn learns_the_size_of_a_hard_play_from_its_take_ups_1500_400() {
    learns_the_size_of_a_hard_play_from_its_take_ups(1500.0, 400);
}

#[test]
fn learns_that_there_is_no_play() {
    let play = learned(0.0);
    assert!(play.values().full_reversal_ms < PlayModelBacklash::GATE_MIN_SLACK_MS);
    assert_eq!(play.values().shape, "None");
}

// a model sure there is no play expects no slack at a reversal; it still has to measure the
// take-up, or a play that appears later (a slew, the load on the gear) is never learned
#[test]
fn a_play_that_appears_after_no_play_was_learned_is_learned() {
    let mut play = learned(0.0);
    assert!(play.values().full_reversal_ms < PlayModelBacklash::GATE_MIN_SLACK_MS);

    learn(&mut play, 400.0, 100, 6, 400);
    approx(play.values().full_reversal_ms, 400.0, 40.0);
}

#[test]
fn a_play_crossed_in_one_pulse_is_learned_by_its_total() {
    // 600 ms pulses cross a 300 ms play at once: its total is seen, not its shape
    let play = learned_with(300.0, 600, 6, 400, 900.0);
    approx(play.values().full_reversal_ms, 300.0, 60.0);
}

#[test]
fn a_play_wider_than_the_travel_is_only_known_to_be_wider() {
    // runs of 6 × 200 ms never cross a 2500 ms play: the star never moves
    let play = learned_with(2500.0, 200, 6, 400, 900.0);
    assert!(play.values().full_reversal_ms > 1200.0);
}

#[test]
fn a_gear_engaged_that_way_needs_no_compensation() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    assert_eq!(compensation(&mut play, GuideDirection::South, 100), 0);
    approx(play.effective_ms(GuideDirection::South, 100, 0), 100.0, 1.0);
}

#[test]
fn a_reversal_from_an_engaged_gear_takes_up_the_play() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);

    // cautious: a little less than the whole play rather than an overshoot
    let comp = compensation(&mut play, GuideDirection::North, 100);
    in_range(comp, 480, 620);
    in_range(
        play.effective_ms(GuideDirection::North, 100 + comp, comp),
        0.0,
        120.0,
    );
}

#[test]
fn a_gear_that_wobbled_inside_the_play_needs_less_at_the_next_reversal() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    play.pulse_sent(GuideDirection::North, 200);

    // 200 ms of the play were crossed: South has 200 ms to take up again, North the remaining
    // 400 ms
    in_range(
        compensation(&mut play, GuideDirection::South, 100),
        150,
        220,
    );
    in_range(
        compensation(&mut play, GuideDirection::North, 100),
        330,
        420,
    );
}

#[test]
fn an_unknown_gear_holds_a_noise_offset_and_gets_half_the_play_for_a_real_one() {
    let mut play = learned(600.0);
    play.reset_state();
    assert!(!play.values().state_known);

    // the 947 ms for a 0.15 px offset of the OnStepX of 2026-10-18, here after a stop or a pulse
    // not sent
    play.track_results(MoveOptions::GUIDE_STEP, -0.1, 0.0, RATE, T);
    assert!(play.hold_move(MoveOptions::GUIDE_STEP, -0.1, RATE, T));

    play.track_results(MoveOptions::GUIDE_STEP, -1.5, 0.0, RATE, T);
    assert!(!play.hold_move(MoveOptions::GUIDE_STEP, -0.9, RATE, T));
    in_range(
        compensation(&mut play, GuideDirection::North, 100),
        220,
        320,
    );
}

#[test]
fn switching_the_compensation_back_on_keeps_the_gear_it_tracked_while_off() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    play.enable(false);

    // guiding goes on without compensation: the model still sees the pulses
    play.pulse_sent(GuideDirection::North, 1000);
    play.enable(true);

    assert!(play.values().state_known);
    assert_eq!(play.values().engaged, Some(GuideDirection::North));
    assert_eq!(
        compensation(&mut play, GuideDirection::North, 100),
        0,
        "the gear is engaged North, a North pulse needs no play"
    );
}

#[test]
fn while_off_the_algorithm_is_told_the_pulse_as_sent() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    assert!(
        play.effective_ms(GuideDirection::North, 400, 0) < 100.0,
        "the reversal takes up the play"
    );

    // as with the fixed compensation switched off, not what the model expects
    play.enable(false);
    assert_eq!(play.effective_ms(GuideDirection::North, 400, 0), 400.0);
}

#[test]
fn the_compensation_never_exceeds_the_max_pulse() {
    let limiter = SharedPulseLimiter::new();
    limiter.lock().set_max_dec_duration(400);
    let mut play = learned(1500.0);
    play.set_limiter(Some(limiter));
    play.gear_engaged(GuideDirection::South);
    assert_eq!(compensation(&mut play, GuideDirection::North, 100), 300);
}

#[test]
fn noise_inside_the_play_is_held_a_real_offset_is_not() {
    let mut rng = DotnetRandom::new(2);
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    for _ in 0..50 {
        play.track_results(
            MoveOptions::GUIDE_STEP,
            0.15 * gauss(&mut rng),
            0.0,
            RATE,
            T,
        );
    }

    // a small North request is noise: it would only cross the play
    play.track_results(MoveOptions::GUIDE_STEP, -0.1, 0.0, RATE, T);
    assert!(play.hold_move(MoveOptions::GUIDE_STEP, -0.06, RATE, T));
    assert_eq!(play.held_moves(), 1);

    // South, the way the gear is engaged, is guided as usual
    assert!(!play.hold_move(MoveOptions::GUIDE_STEP, 0.06, RATE, T));

    // a large North offset reverses at once
    play.track_results(MoveOptions::GUIDE_STEP, -1.5, 0.0, RATE, T);
    assert!(!play.hold_move(MoveOptions::GUIDE_STEP, -0.9, RATE, T));
}

#[test]
fn only_guide_steps_are_held_and_only_while_enabled() {
    let mut play = learned(600.0);
    play.gear_engaged(GuideDirection::South);
    for i in 0..50 {
        play.track_results(
            MoveOptions::GUIDE_STEP,
            0.01 * f64::from(i % 3 - 1),
            0.0,
            RATE,
            T,
        );
    }

    assert!(
        !play.hold_move(MoveOptions::RECOVERY_MOVE, -0.05, RATE, T),
        "a recovery move bypasses the algorithms"
    );
    assert!(play.hold_move(MoveOptions::GUIDE_STEP, -0.05, RATE, T));
    play.enable(false);
    assert!(!play.hold_move(MoveOptions::GUIDE_STEP, -0.05, RATE, T));
    let mut amount = 100;
    assert_eq!(
        play.apply(MoveOptions::GUIDE_STEP, -0.05, &mut amount, T),
        0
    );
}

#[test]
fn a_calibration_measures_the_shape_of_a_soft_play() {
    let lp = DecPlayLoop::default();
    let mut play = PlayModelBacklash::with_prior(900.0);
    assert!(play.seed_from_calibration(&lp.calibration_take_up(800, 8), lp.y_rate_px_per_ms));

    let mut full = 0.0;
    for s in &lp.stages {
        full += s.1 * s.0;
    }
    assert!(play.shape_from_calibration());
    approx(play.prior_full_reversal_ms(), full, 0.15 * full);
    assert_eq!(play.values().shape, "Calibrated");
}

#[test]
fn forgetting_what_was_learned_goes_back_to_the_prior_and_keeps_the_measured_shape() {
    let lp = DecPlayLoop::default();
    let mut play = PlayModelBacklash::with_prior(900.0);
    assert!(play.seed_from_calibration(&lp.calibration_take_up(800, 8), lp.y_rate_px_per_ms));
    let prior = play.values().full_reversal_ms;
    learn_default(&mut play, 0.0);
    assert!(
        play.values().full_reversal_ms < PlayModelBacklash::GATE_MIN_SLACK_MS,
        "no play was learned"
    );
    let learn_count = play.learn_count();

    play.forget_learned();

    approx(play.values().full_reversal_ms, prior, 1.0);
    assert_eq!(play.values().shape, "Calibrated");
    assert_eq!(play.learned_windows(), 0.0);
    assert!(
        play.learn_count() > learn_count,
        "the host stores the forgotten state"
    );
}

fn pt(pulse_ms: f64, moved_px: f64) -> DecTakeUpPoint {
    DecTakeUpPoint { pulse_ms, moved_px }
}

#[test]
fn too_few_calibration_points_change_nothing() {
    let mut play = PlayModelBacklash::with_prior(900.0);
    assert!(!play.seed_from_calibration(&[pt(500.0, 0.5), pt(1000.0, 2.0)], RATE));
    assert!(!play.seed_from_calibration(&[pt(500.0, 0.5), pt(1000.0, 2.0), pt(1500.0, 3.5)], 0.0));
    assert!(!play.shape_from_calibration());
}

#[test]
fn what_was_learned_survives_a_store_and_restore() {
    let learned = learned(600.0);
    let state = learned.state(T);

    let mut restored = PlayModelBacklash::with_prior(2500.0);
    assert!(restored.restore(Some(&state)));
    approx(
        restored.values().full_reversal_ms,
        learned.values().full_reversal_ms,
        1.0,
    );
    assert!(
        !restored.values().state_known,
        "the gear's position is not stored"
    );
}

#[test]
fn an_invalid_stored_state_is_ignored() {
    let mut play = PlayModelBacklash::with_prior(900.0);
    let before = play.values().full_reversal_ms;
    let state = |log_posterior: Vec<f64>, calibrated_weights: Option<Vec<f64>>| PlayModelState {
        learned_at: T,
        calibrated_weights,
        log_posterior,
        learned_windows: 0.0,
    };
    assert!(!play.restore(None));
    assert!(!play.restore(Some(&state(vec![0.0, 1.0, 2.0], None))));
    let count = play.hypothesis_count();
    assert!(!play.restore(Some(&state(vec![0.0; count], Some(vec![1.0, 2.0])))));
    assert_eq!(play.values().full_reversal_ms, before);
}

// a model seeded by a calibration's return of the soft play of DecPlayLoop (about 1.6 s), the
// gear engaged South
fn calibrated() -> PlayModelBacklash {
    let lp = DecPlayLoop::default();
    let mut play = PlayModelBacklash::with_prior(900.0);
    assert!(play.seed_from_calibration(&lp.calibration_take_up(800, 8), lp.y_rate_px_per_ms));
    play.gear_engaged(GuideDirection::South);
    play
}

// runs of pulses one way after which the star stays where it was, as Dec guided on the OnStepX
// of 2026-10-18 (frames 1119-1139: 3.2 s of North pulses, 10 px expected, the offset stayed at
// -0.2 px)
fn stuck_runs(play: &mut PlayModelBacklash, runs: i32) {
    let pulses_per_run = 20;
    let pulse_ms = 160;
    let mut direction = GuideDirection::South;
    for _ in 0..runs {
        direction = if direction == GuideDirection::South {
            GuideDirection::North
        } else {
            GuideDirection::South
        };
        let offset = if direction == GuideDirection::North {
            -0.2
        } else {
            0.2
        };
        for f in 0..pulses_per_run {
            play.track_results(
                MoveOptions::GUIDE_STEP,
                offset + if f % 2 == 0 { 0.03 } else { -0.03 },
                0.0,
                RATE,
                T,
            );
            play.pulse_sent(direction, pulse_ms);
        }
    }
}

#[test]
fn runs_that_never_cross_the_play_do_not_push_the_size_far_above_the_measured_one() {
    let mut play = calibrated();
    let measured = play.prior_full_reversal_ms();

    stuck_runs(&mut play, 12);

    assert!(play.learn_count() > 10);
    // the grid size nearest to 1.2 × the measured one, at most half a grid step (2^(1/8)) off
    in_range(play.size_limit_ms(), 1.09 * measured, 1.31 * measured);
    assert!(play.values().full_reversal_ms <= play.size_limit_ms());
}

#[test]
fn without_a_measurement_the_size_is_not_limited() {
    let mut play = PlayModelBacklash::with_prior(900.0);
    assert_eq!(play.size_limit_ms(), f64::INFINITY);

    stuck_runs(&mut play, 12);

    assert!(
        play.values().full_reversal_ms > PlayModelBacklash::MAX_GROWTH_OVER_MEASURED * 900.0,
        "the same runs push an unmeasured play far up, which is what the limit stops"
    );
}

#[test]
fn a_wider_play_than_measured_is_still_learned_up_to_the_limit() {
    let mut play = calibrated();
    let measured = play.prior_full_reversal_ms();

    learn(&mut play, 1.3 * measured, 400, 8, 400);

    assert!(play.values().full_reversal_ms > 1.08 * measured);
    assert!(play.values().full_reversal_ms <= play.size_limit_ms());
}

#[test]
fn the_measured_size_and_its_limit_survive_a_store_and_restore() {
    let mut play = calibrated();
    stuck_runs(&mut play, 4);
    let state = play.state(T);

    let mut restored = PlayModelBacklash::with_prior(900.0);
    assert!(restored.restore(Some(&state)));

    approx(
        restored.prior_full_reversal_ms(),
        play.prior_full_reversal_ms(),
        1e-6,
    );
    approx(restored.size_limit_ms(), play.size_limit_ms(), 1e-6);
    approx(
        restored.values().full_reversal_ms,
        play.values().full_reversal_ms,
        1.0,
    );
}

// the OnStepX on pier East (2026-10-19): plays of 5–8 s were all measured as 4 s, the widest
// operator then
fn a_return_through_a_play_wider_than_four_seconds_measures_its_size(play_ms: f64) {
    let mut points = Vec::new();
    let mut t = 600;
    while f64::from(t) <= play_ms + 3000.0 {
        points.push(pt(f64::from(t), (f64::from(t) - play_ms).max(0.0) * RATE));
        t += 600;
    }

    let mut play = PlayModelBacklash::with_prior(900.0);
    assert!(play.seed_from_calibration(&points, RATE));

    approx(play.prior_full_reversal_ms(), play_ms, 0.1 * play_ms);
    assert!(
        play.size_limit_ms() >= play_ms,
        "8000 ms is the widest size"
    );
}

#[test]
fn a_return_through_a_play_wider_than_four_seconds_measures_its_size_5000() {
    a_return_through_a_play_wider_than_four_seconds_measures_its_size(5000.0);
}

#[test]
fn a_return_through_a_play_wider_than_four_seconds_measures_its_size_6000() {
    a_return_through_a_play_wider_than_four_seconds_measures_its_size(6000.0);
}

#[test]
fn a_return_through_a_play_wider_than_four_seconds_measures_its_size_8000() {
    a_return_through_a_play_wider_than_four_seconds_measures_its_size(8000.0);
}

#[test]
fn a_state_stored_with_the_first_ten_widths_is_restored() {
    let mut play = calibrated();
    stuck_runs(&mut play, 4);
    let state = play.state(T);
    let weights = state.calibrated_weights.clone().unwrap();
    assert!(
        weights[10..].iter().all(|&w| w == 0.0),
        "the calibration's play is narrower than 6000 ms"
    );
    let old = PlayModelState {
        calibrated_weights: Some(weights[..10].to_vec()),
        ..state
    };

    let mut restored = PlayModelBacklash::with_prior(900.0);
    assert!(restored.restore(Some(&old)));

    approx(
        restored.prior_full_reversal_ms(),
        play.prior_full_reversal_ms(),
        1e-6,
    );
    approx(
        restored.values().full_reversal_ms,
        play.values().full_reversal_ms,
        1.0,
    );
}

#[test]
fn the_corrector_holds_a_noise_reversal_and_sends_no_dec_pulse() {
    let play = learned(600.0);
    let mut corrector =
        DecPlayLoop::corrector_with(Backlash::Play(play), GuideAlgorithmKind::Hysteresis);
    corrector.backlash_mut().gear_engaged(GuideDirection::South);
    assert!(play_of(&corrector).is_some());
    let mut rng = DotnetRandom::new(4);
    let t = Time::UNIX_EPOCH;
    let mut held = None;
    for i in 0..60 {
        if held.is_some() {
            break;
        }
        let corr = corrector.guide_step(
            0.0,
            0.1 * gauss(&mut rng),
            1.0,
            RATE,
            add_seconds(t, f64::from(i)),
        );
        if corr.dec_held_by_backlash {
            held = Some(corr);
        }
    }

    let held = held.expect("a Dec move was held");
    assert!(
        !held
            .pulses
            .iter()
            .any(|p| p.direction.axis() == GuideAxis::Dec)
    );
    assert_eq!(held.dec_correction_px, 0.0);
}
