// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/AxisCorrectorTests.cs

//! Port of `Algorithms/AxisCorrectorTests.cs`.

use std::any::Any;
use std::time::Duration;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::algorithms::axis_corrector::{AxisCorrector, DEFAULT_MIN_PULSE_MS};
use ferrosky_guide_engine::algorithms::backlash_compensation::BacklashCompensation;
use ferrosky_guide_engine::algorithms::hysteresis::HysteresisAlgorithm;
use ferrosky_guide_engine::algorithms::identity::IdentityAlgorithm;
use ferrosky_guide_engine::algorithms::pulse_limiter::MIN_MAX_DURATION_MS;
use ferrosky_guide_engine::algorithms::resist_switch::ResistSwitchAlgorithm;
use ferrosky_guide_engine::algorithms::{GuideAlgorithm, GuideAlgorithmKind, MoveOptions};
use ferrosky_guide_engine::core::{DecGuideMode, GuideAxis, GuideDirection, PulseCommand};

const X_RATE: f64 = 0.005; // 1 px = 200 ms
const Y_RATE: f64 = 0.004; // 1 px = 250 ms

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().expect("valid timestamp")
}

fn at(secs: u64) -> Time {
    t0() + Duration::from_secs(secs)
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} != {b} (tol {tol})");
}

fn identity() -> AxisCorrector {
    AxisCorrector::new(
        Box::new(IdentityAlgorithm::new()),
        Box::new(IdentityAlgorithm::new()),
        None,
        None,
    )
}

fn with_backlash(
    ra: Box<dyn GuideAlgorithm>,
    dec: Box<dyn GuideAlgorithm>,
    blc: BacklashCompensation,
) -> AxisCorrector {
    AxisCorrector::new(ra, dec, None, Some(Box::new(blc)))
}

fn id_boxed() -> Box<dyn GuideAlgorithm> {
    Box::new(IdentityAlgorithm::new())
}

#[test]
fn positive_offsets_are_corrected_west_and_south() {
    let c = identity().guide_step(1.0, 2.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.ra_direction, GuideDirection::West);
    assert_eq!(c.dec_direction, GuideDirection::South);
    assert_eq!(c.ra_duration, 200);
    assert_eq!(c.dec_duration, 500);
    assert_eq!(
        c.pulses,
        [
            PulseCommand::new(GuideDirection::West, 200),
            PulseCommand::new(GuideDirection::South, 500)
        ]
    );
    near(c.ra_correction_px, 1.0, 1e-12);
    near(c.dec_correction_px, 2.0, 1e-12);
}

#[test]
fn negative_offsets_are_corrected_east_and_north() {
    let c = identity().guide_step(-1.0, -2.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.ra_direction, GuideDirection::East);
    assert_eq!(c.dec_direction, GuideDirection::North);
    near(c.ra_correction_px, -1.0, 1e-12);
    near(c.dec_correction_px, -2.0, 1e-12);
}

#[test]
fn zero_offsets_report_east_north_without_pulses() {
    let c = identity().guide_step(0.0, 0.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.ra_direction, GuideDirection::East);
    assert_eq!(c.dec_direction, GuideDirection::North);
    assert!(c.pulses.is_empty(), "expected empty");
}

#[test]
fn duration_rounds_half_up() {
    assert_eq!(AxisCorrector::duration_for(0.25, 0.5), 1); // 0.5 -> 1
    assert_eq!(AxisCorrector::duration_for(0.75, 0.5), 2); // 1.5 -> 2
    assert_eq!(AxisCorrector::duration_for(-0.5, 0.005), 100);
    assert_eq!(AxisCorrector::duration_for(1.0, 0.0), 0);
    assert_eq!(AxisCorrector::duration_for(1.0, f64::NAN), 0);
    assert_eq!(AxisCorrector::duration_for(f64::NAN, 0.5), 0);
    assert_eq!(AxisCorrector::duration_for(f64::INFINITY, 0.5), 0);
    assert_eq!(AxisCorrector::duration_for(f64::NEG_INFINITY, 0.5), 0);
}

#[test]
fn algorithm_output_drives_duration() {
    let mut corr = AxisCorrector::new(
        Box::new(HysteresisAlgorithm::new()),
        Box::new(ResistSwitchAlgorithm::new()),
        None,
        None,
    );
    let c = corr.guide_step(1.0, 0.1, X_RATE, Y_RATE, t0());
    assert_eq!(c.ra_distance_raw, 1.0);
    near(c.ra_distance_guide, 0.63, 1e-12);
    assert_eq!(c.ra_duration, 126);
    assert_eq!(c.dec_distance_guide, 0.0);
    assert_eq!(c.dec_duration, 0);
}

#[test]
fn dec_mode_suppresses_disallowed_direction() {
    let mut corr = identity();
    corr.set_dec_guide_mode(DecGuideMode::North);
    let c = corr.guide_step(0.0, 1.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.dec_direction, GuideDirection::South);
    assert_eq!(c.dec_duration, 0);
    assert!(c.dec_suppressed_by_mode);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_duration,
        250
    );

    corr.set_dec_guide_mode(DecGuideMode::Off);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_duration,
        0
    );
}

#[test]
fn drift_mode_guides_the_direction_it_is_given_and_reports_what_is_sent() {
    let mut corr = identity();
    corr.set_dec_guide_mode(DecGuideMode::Drift);
    corr.set_min_pulse_ms(20);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_duration,
        250,
        "both directions until the guider picks one"
    );

    corr.set_drift_dec_direction(Some(GuideDirection::South));
    assert_eq!(corr.effective_dec_guide_mode(), DecGuideMode::South);
    let north = corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0());
    assert_eq!(north.dec_duration, 0);
    assert!(north.dec_suppressed_by_mode);
    assert!(north.pulses.is_empty(), "expected empty");
    assert_eq!(
        north.dec_correction_px, 0.0,
        "a suppressed request is no correction for the algorithm to learn"
    );

    // the minimum pulse comes first (before the backlash compensation), then the direction
    // filter: a short North request rounded up to the minimum is still suppressed, and
    // reported as not sent
    let short_north = corr.guide_step(0.0, -0.06, X_RATE, Y_RATE, t0());
    assert_eq!(short_north.dec_duration, 0);
    assert!(short_north.dec_suppressed_by_mode);
    assert_eq!(short_north.dec_correction_px, 0.0);
    let south = corr.guide_step(0.0, 0.06, X_RATE, Y_RATE, t0());
    assert_eq!(
        south.dec_duration, 20,
        "15 ms South rounds up to the minimum"
    );
    near(south.dec_correction_px, 20.0 * Y_RATE, 1e-12);
    assert_eq!(
        corr.guide_step(0.0, 0.02, X_RATE, Y_RATE, t0())
            .dec_correction_px,
        0.0,
        "5 ms rounds down to nothing"
    );

    corr.set_dec_guide_mode(DecGuideMode::Auto);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_duration,
        250,
        "the direction applies to the Drift mode only"
    );
}

#[test]
fn dec_mode_does_not_affect_recovery_moves() {
    let mut corr = identity();
    corr.set_dec_guide_mode(DecGuideMode::Off);
    let c = corr
        .move_offset(0.0, 1.0, X_RATE, Y_RATE, MoveOptions::RECOVERY_MOVE, t0())
        .expect("correction");
    assert_eq!(c.dec_duration, 250);
}

#[test]
fn clamps_and_flags_limited_axes() {
    let mut corr = identity();
    let c = corr.guide_step(20.0, -20.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.ra_duration, 2500);
    assert!(c.ra_limited);
    assert_eq!(c.dec_duration, 2500);
    assert!(c.dec_limited);
}

#[test]
fn recovery_moves_are_not_clamped_or_filtered() {
    let mut corr = identity();
    let c = corr
        .move_offset(20.0, 0.0, X_RATE, Y_RATE, MoveOptions::RECOVERY_MOVE, t0())
        .expect("correction");
    assert_eq!(c.ra_duration, 4000);
    assert!(!c.ra_limited);
}

#[test]
fn short_pulses_are_sent_without_a_minimum() {
    assert_eq!(
        identity()
            .guide_step(0.0, -0.04, X_RATE, Y_RATE, t0())
            .dec_duration,
        10
    );
}

#[test]
fn pulses_below_the_minimum_are_rounded_to_zero_or_the_minimum() {
    for (dec_px, expected_ms) in [
        (0.004, 0),  // 1 ms
        (0.036, 0),  // 9 ms: below EQMod's default minimum, the driver would drop it
        (0.04, 20),  // 10 ms: after a reversal it can leave a Sky-Watcher Dec motor running
        (0.076, 20), // 19 ms
        (0.1, 25),
    ] {
        let mut corr = identity();
        corr.set_min_pulse_ms(20);
        let c = corr.guide_step(0.0, -dec_px, X_RATE, Y_RATE, t0());
        assert_eq!(c.dec_duration, expected_ms, "{dec_px}");
        assert_eq!(c.pulses.len(), usize::from(expected_ms > 0), "{dec_px}");
        near(c.dec_correction_px, -f64::from(expected_ms) * Y_RATE, 1e-12);
    }
}

/// Deduces a fixed amount; no min-move (C# `FakeDeduce`).
struct FakeDeduce(f64);

impl GuideAlgorithm for FakeDeduce {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::None
    }
    fn min_move(&self) -> f64 {
        -1.0
    }
    fn set_min_move(&mut self, _v: f64) {}
    fn result(&mut self, input: f64) -> f64 {
        input
    }
    fn deduce_result(&mut self) -> f64 {
        self.0
    }
    fn reset(&mut self) {}
    fn param_names(&self) -> &[&'static str] {
        &[]
    }
    fn try_get_param(&self, _name: &str) -> Option<f64> {
        None
    }
    fn try_set_param(&mut self, _name: &str, _v: f64) -> bool {
        false
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[test]
fn minimum_applies_to_ra_and_deduced_moves_but_not_to_other_moves() {
    let mut corr = AxisCorrector::new(Box::new(FakeDeduce(0.03)), id_boxed(), None, None);
    corr.set_min_pulse_ms(20);
    assert_eq!(
        corr.deduced_step(X_RATE, Y_RATE, t0())
            .expect("step")
            .ra_duration,
        0
    ); // 6 ms
    assert_eq!(
        corr.guide_step(0.06, 0.0, X_RATE, Y_RATE, t0()).ra_duration,
        20
    ); // 12 ms
    let c = corr
        .move_offset(0.03, 0.0, X_RATE, Y_RATE, MoveOptions::RECOVERY_MOVE, t0())
        .expect("step");
    assert_eq!(c.ra_duration, 6);
}

#[test]
fn minimum_is_clamped_to_the_smallest_max_duration() {
    let mut corr = identity();
    assert_eq!(corr.min_pulse_ms(), 0, "PHD2 sends any length");
    corr.set_min_pulse_ms(500);
    assert_eq!(corr.min_pulse_ms(), MIN_MAX_DURATION_MS);
    corr.set_min_pulse_ms(-5);
    assert_eq!(corr.min_pulse_ms(), 0);
    // GuiderSettings default (T56 owns GuiderSettings; the constant is the shared default)
    assert_eq!(DEFAULT_MIN_PULSE_MS, 20);
}

#[test]
fn repeated_clamps_raise_alert_through_pipeline() {
    let mut corr = identity();
    for i in 0..5 {
        assert!(
            corr.guide_step(20.0, 0.0, X_RATE, Y_RATE, at(i))
                .alerts
                .is_empty(),
            "no alerts"
        );
    }
    let c = corr.guide_step(20.0, 0.0, X_RATE, Y_RATE, at(5));
    assert_eq!(c.alerts.len(), 1);
    assert_eq!(c.alerts[0].axis, GuideAxis::Ra);
}

#[test]
fn dither_starts_alert_grace_period() {
    let mut corr = identity();
    corr.guiding_dithered(3.0, 2.0, t0());
    for i in 0..10 {
        assert!(
            corr.guide_step(20.0, 0.0, X_RATE, Y_RATE, at(i))
                .alerts
                .is_empty(),
            "no alerts"
        );
    }
}

#[test]
fn backlash_comp_is_added_on_dec_reversal_and_excluded_from_correction_estimate() {
    let mut corr = with_backlash(
        id_boxed(),
        id_boxed(),
        BacklashCompensation::new(300, 20, 600, true, None),
    );
    assert_eq!(
        corr.guide_step(0.0, 1.0, X_RATE, Y_RATE, t0())
            .backlash_comp_ms,
        0
    );
    let c = corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0());
    assert_eq!(c.backlash_comp_ms, 300);
    assert_eq!(c.dec_duration, 550);
    near(c.dec_correction_px, -1.0, 1e-12);
}

#[test]
fn a_request_rounded_to_nothing_is_no_reversal_for_the_backlash_compensation() {
    // South 100 ms, then North 2 ms: with the compensation at its 20 ms floor that is 22 ms,
    // which a 50 ms minimum drops. Counted as a reversal anyway, the next North pulse would go
    // out without the compensation.
    let mut corr = with_backlash(
        id_boxed(),
        id_boxed(),
        BacklashCompensation::new(20, 20, 20, true, None),
    );
    corr.set_min_pulse_ms(50);
    assert_eq!(
        corr.guide_step(0.0, 0.4, X_RATE, Y_RATE, t0()).dec_duration,
        100
    );
    let dropped = corr.guide_step(0.0, -0.008, X_RATE, Y_RATE, t0());
    assert!(dropped.pulses.is_empty(), "expected empty");
    assert_eq!(dropped.backlash_comp_ms, 0);
    assert_eq!(
        corr.backlash().last_direction(),
        Some(GuideDirection::South),
        "nothing went North"
    );

    let north = corr.guide_step(0.0, -0.24, X_RATE, Y_RATE, t0());
    assert_eq!(
        north.backlash_comp_ms, 20,
        "the first North pulse that goes out takes up the backlash"
    );
    assert_eq!(north.dec_duration, 80);
    near(north.dec_correction_px, -60.0 * Y_RATE, 1e-12);

    // PHD2 (no minimum): the short reversal carries the compensation
    let mut phd2 = with_backlash(
        id_boxed(),
        id_boxed(),
        BacklashCompensation::new(20, 20, 20, true, None),
    );
    phd2.guide_step(0.0, 0.4, X_RATE, Y_RATE, t0());
    assert_eq!(
        phd2.guide_step(0.0, -0.008, X_RATE, Y_RATE, t0())
            .dec_duration,
        22
    );
}

#[test]
fn no_backlash_compensation_while_one_dec_direction_is_guided() {
    let mut corr = with_backlash(
        id_boxed(),
        id_boxed(),
        BacklashCompensation::new(400, 20, 600, true, None),
    );
    corr.set_dec_guide_mode(DecGuideMode::Drift);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_duration,
        250,
        "both directions until the guider picks one"
    );
    assert_eq!(
        corr.backlash().last_direction(),
        Some(GuideDirection::North)
    );

    // South only: a suppressed North request is no reversal, and the South pulses carry no
    // compensation (it would move the mount while the step reports it as slack taken up)
    corr.set_drift_dec_direction(Some(GuideDirection::South));
    assert_eq!(
        corr.backlash().last_direction(),
        None,
        "the compensation starts over with another mode"
    );
    assert_eq!(
        corr.guide_step(0.0, 1.0, X_RATE, Y_RATE, t0())
            .backlash_comp_ms,
        0
    );
    assert!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .dec_suppressed_by_mode
    );
    let south = corr.guide_step(0.0, 1.0, X_RATE, Y_RATE, t0());
    assert_eq!(south.backlash_comp_ms, 0);
    assert_eq!(south.dec_duration, 250);
    near(south.dec_correction_px, 1.0, 1e-12);

    // both directions again (the drift faded, the safety valve, settling): it starts over,
    // then works as in Auto
    corr.set_drift_dec_direction(None);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .backlash_comp_ms,
        0,
        "the first pulse only sets the direction"
    );
    assert_eq!(
        corr.guide_step(0.0, 1.0, X_RATE, Y_RATE, t0())
            .backlash_comp_ms,
        400
    );

    // PHD2's North and South modes: none either
    corr.set_dec_guide_mode(DecGuideMode::North);
    assert_eq!(
        corr.guide_step(0.0, -1.0, X_RATE, Y_RATE, t0())
            .backlash_comp_ms,
        0
    );
}

#[test]
fn guiding_disabled_produces_no_pulses_but_algorithms_run() {
    let mut corr = AxisCorrector::new(Box::new(HysteresisAlgorithm::new()), id_boxed(), None, None);
    corr.set_guiding_enabled(false, t0());
    let c = corr.guide_step(1.0, 1.0, X_RATE, Y_RATE, t0());
    assert!(c.pulses.is_empty(), "expected empty");
    near(c.ra_distance_guide, 0.63, 1e-12);

    // manual moves are still allowed
    let m = corr
        .move_offset(1.0, 0.0, X_RATE, Y_RATE, MoveOptions::MANUAL, t0())
        .expect("step");
    assert_eq!(m.ra_duration, 200);

    corr.set_guiding_enabled(true, t0()); // resets algorithms
    near(
        corr.guide_step(1.0, 0.0, X_RATE, Y_RATE, t0())
            .ra_distance_guide,
        0.63,
        1e-12,
    );
}

#[test]
fn deduced_step_with_nothing_to_do_returns_none() {
    assert!(identity().deduced_step(X_RATE, Y_RATE, t0()).is_none());
}

#[test]
fn deduced_step_uses_deduce_result() {
    let mut corr = AxisCorrector::new(Box::new(FakeDeduce(0.5)), id_boxed(), None, None);
    let c = corr.deduced_step(X_RATE, Y_RATE, t0()).expect("step");
    assert_eq!(c.options, MoveOptions::DEDUCED_MOVE);
    assert_eq!(c.ra_distance_raw, 0.5);
    assert_eq!(c.ra_duration, 100);
}

#[test]
fn stopping_resets_algorithms_and_backlash_direction() {
    let mut corr = with_backlash(
        Box::new(HysteresisAlgorithm::new()),
        id_boxed(),
        BacklashCompensation::new(300, 20, 600, true, None),
    );
    corr.guide_step(1.0, 1.0, X_RATE, Y_RATE, t0());
    corr.guiding_stopped();
    assert_eq!(corr.backlash().last_direction(), None);
    near(
        corr.guide_step(1.0, 0.0, X_RATE, Y_RATE, t0())
            .ra_distance_guide,
        0.63,
        1e-12,
    );
}

#[test]
fn create_default_uses_phd2_defaults() {
    let corr = AxisCorrector::create_default(0.25);
    assert_eq!(corr.ra_algorithm.kind(), GuideAlgorithmKind::Hysteresis);
    assert_eq!(corr.ra_algorithm.min_move(), 0.25);
    assert_eq!(corr.dec_algorithm.kind(), GuideAlgorithmKind::ResistSwitch);
    assert_eq!(corr.dec_algorithm.min_move(), 0.25);
    assert_eq!(corr.dec_guide_mode(), DecGuideMode::Auto);
    assert_eq!(corr.limiter.lock().max_ra_duration_ms(), 2500);
}
