// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/GuideAlgorithmTests.cs

//! Port of `Algorithms/GuideAlgorithmTests.cs`.

use ferrosky_guide_engine::algorithms::factory::{self, UnsupportedAlgorithm};
use ferrosky_guide_engine::algorithms::guide_algorithm_base::GuideAlgorithmBase;
use ferrosky_guide_engine::algorithms::hysteresis::HysteresisAlgorithm;
use ferrosky_guide_engine::algorithms::identity::IdentityAlgorithm;
use ferrosky_guide_engine::algorithms::lowpass::LowpassAlgorithm;
use ferrosky_guide_engine::algorithms::lowpass2::Lowpass2Algorithm;
use ferrosky_guide_engine::algorithms::min_move;
use ferrosky_guide_engine::algorithms::resist_switch::ResistSwitchAlgorithm;
use ferrosky_guide_engine::algorithms::{GuideAlgorithm, GuideAlgorithmKind};
use ferrosky_guide_engine::core::GuideAxis;

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} != {b} (tol {tol})");
}

#[test]
fn hysteresis_blends_with_last_move_and_remembers_zeroed_output() {
    let mut h = HysteresisAlgorithm::new();
    near(h.result(1.0), 0.63, 1e-12); // (0.9*1 + 0.1*0)*0.7
    near(h.result(1.0), (0.9 + 0.1 * 0.63) * 0.7, 1e-12);
    assert_eq!(h.result(0.1), 0.0); // below min-move, lastMove becomes 0
    near(h.result(1.0), 0.63, 1e-12);
}

#[test]
fn hysteresis_lifecycle_follows_phd2_base() {
    let mut h = HysteresisAlgorithm::new();
    h.result(1.0);
    h.guiding_started(); // no-op in PHD2
    near(h.result(1.0), (0.9 + 0.063) * 0.7, 1e-12);
    h.guiding_resumed(); // resets
    near(h.result(1.0), 0.63, 1e-12);
    h.guiding_dithered(3.0);
    near(h.result(1.0), 0.63, 1e-12);
}

#[test]
fn hysteresis_param_validation_matches_phd2() {
    let mut h = HysteresisAlgorithm::new();
    assert_eq!(h.param_names(), ["minMove", "hysteresis", "aggression"]);
    assert!(!h.try_set_param("hysteresis", 1.5));
    assert_eq!(h.hysteresis(), 0.99); // clipped
    assert!(!h.try_set_param("aggression", 2.5));
    assert_eq!(h.aggression(), 0.7); // default
    assert!(h.try_set_param("aggression", 2.0));
    assert!(!h.try_set_param("minMove", -1.0));
    assert_eq!(h.min_move(), 0.2);
    assert!(!h.try_set_param("bogus", 1.0));
    assert!(h.try_get_param("bogus").is_none());
}

#[test]
fn lowpass2_uses_attenuated_input_until_four_points_then_slope() {
    let mut lp = Lowpass2Algorithm::new();
    near(lp.result(0.5), 0.4, 1e-12);
    near(lp.result(0.5), 0.4, 1e-12);
    near(lp.result(0.5), 0.4, 1e-12);

    // 4 points, flat -> slope 0 -> 0 output (no reject since |0| <= |in|)
    assert_eq!(lp.result(0.5), 0.0);
    assert_eq!(lp.history_count(), 4);
}

#[test]
fn lowpass2_outlier_dumps_history() {
    let mut lp = Lowpass2Algorithm::new();
    for _ in 0..5 {
        lp.result(0.3);
    }
    near(lp.result(0.9), 0.72, 1e-12); // |in| > 4*minMove -> in * 0.8, reset
    assert_eq!(lp.history_count(), 0);
}

#[test]
fn lowpass2_ramp_returns_slope_times_count() {
    let mut lp = Lowpass2Algorithm::new();
    assert!(lp.try_set_param("aggressiveness", 100.0));
    lp.result(0.2);
    lp.result(0.3);
    lp.result(0.4);
    near(lp.result(0.5), 0.1 * 4.0, 1e-12); // slope 0.1 per frame, n = 4
}

#[test]
fn lowpass2_negative_aggressiveness_leaves_value_unchanged() {
    let mut lp = Lowpass2Algorithm::new();
    assert!(lp.try_set_param("aggressiveness", 60.0));
    assert!(!lp.try_set_param("aggressiveness", -5.0));
    assert_eq!(lp.aggressiveness(), 60.0);
}

#[test]
fn resist_switch_fast_switch_seeds_history() {
    let mut rs = ResistSwitchAlgorithm::new();
    assert_eq!(rs.result(0.7), 0.7); // > 3*minMove -> history [0 x7, 0.7 x3] -> switch to +1
    assert_eq!(rs.current_side(), 1);
    assert_eq!(
        rs.history(),
        [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.7, 0.7, 0.7]
    );
    assert_eq!(rs.result(-0.3), 0.0); // opposite side, not compelling -> veto
    assert_eq!(rs.result(0.3), 0.3);
}

#[test]
fn resist_switch_without_fast_switch_needs_three_samples() {
    let mut rs = ResistSwitchAlgorithm::new();
    assert!(rs.try_set_param("fastSwitch", 0.0));
    assert_eq!(rs.result(0.7), 0.0);
    assert_eq!(rs.result(0.7), 0.0);
    assert_eq!(rs.result(0.7), 0.7); // decHistory = 3, newest (2.1) > oldest (0)
    assert_eq!(rs.current_side(), 1);
}

#[test]
fn resist_switch_reset_on_dither_and_settle_done_is_no_op() {
    let mut rs = ResistSwitchAlgorithm::new();
    rs.result(0.7);
    rs.guiding_dither_settle_done(true);
    assert_eq!(rs.current_side(), 1);
    rs.guiding_dithered(2.0);
    assert_eq!(rs.current_side(), 0);
    let h = rs.history();
    assert_eq!(h.len(), 10);
    assert!(h.iter().all(|&v| v == 0.0));
}

#[test]
fn resist_switch_param_validation() {
    let mut rs = ResistSwitchAlgorithm::new();
    assert_eq!(rs.param_names(), ["minMove", "fastSwitch", "aggression"]);
    assert!(!rs.try_set_param("minMove", 0.0));
    assert_eq!(rs.min_move(), 0.2);
    assert!(!rs.try_set_param("aggression", 1.5));
    assert_eq!(rs.aggression(), 1.0);
    assert!(rs.try_set_param("aggression", 0.5));
    assert_eq!(rs.result(0.8), 0.4);
}

#[test]
fn lowpass_clamps_to_input_and_zero_fills() {
    let mut lp = LowpassAlgorithm::new();

    // history of 9 zeros + 1.0: median 0, slope of [0 x9, 1] over 10 points = 0.0545..
    let slope = (10.0 * 9.0 - 45.0 * 1.0) / (10.0 * 285.0 - 45.0 * 45.0);
    near(lp.result(1.0), 5.0 * slope, 1e-12);
    assert_eq!(lp.result(0.1), 0.0);
}

#[test]
fn identity_has_no_min_move() {
    let mut id = IdentityAlgorithm::new();
    assert_eq!(id.min_move(), -1.0);
    assert!(!id.has_min_move());
    assert_eq!(id.result(1.234), 1.234);
    assert!(id.param_names().is_empty(), "no parameters");
}

#[test]
fn factory_creates_by_kind() {
    let kind_of = |k| factory::create(k, GuideAxis::Ra).map(|a| a.kind());
    assert_eq!(
        kind_of(GuideAlgorithmKind::None),
        Ok(GuideAlgorithmKind::Identity)
    );
    assert_eq!(
        kind_of(GuideAlgorithmKind::Hysteresis),
        Ok(GuideAlgorithmKind::Hysteresis)
    );
    assert_eq!(
        kind_of(GuideAlgorithmKind::Lowpass),
        Ok(GuideAlgorithmKind::Lowpass)
    );
    assert_eq!(
        kind_of(GuideAlgorithmKind::Lowpass2),
        Ok(GuideAlgorithmKind::Lowpass2)
    );
    assert_eq!(
        kind_of(GuideAlgorithmKind::ResistSwitch),
        Ok(GuideAlgorithmKind::ResistSwitch)
    );
    assert_eq!(
        kind_of(GuideAlgorithmKind::ZFilter),
        Err(UnsupportedAlgorithm(GuideAlgorithmKind::ZFilter))
    );
    let h = factory::create_with_min_move(GuideAlgorithmKind::Hysteresis, GuideAxis::Ra, 0.33);
    assert_eq!(h.map(|a| a.min_move()), Ok(0.33));
    let i = factory::create_with_min_move(GuideAlgorithmKind::Identity, GuideAxis::Ra, 0.33);
    assert_eq!(i.map(|a| a.min_move()), Ok(-1.0));
}

#[test]
fn reset_params_restores_defaults_and_applies_smart_min_move() {
    let mut h = HysteresisAlgorithm::new();
    h.try_set_param("aggression", 1.2);
    h.reset_params(0.25);
    assert_eq!(h.aggression(), 0.7);
    assert_eq!(h.min_move(), 0.25);
}

#[test]
fn smart_min_move_from_scale() {
    for (scale, expected) in [
        (1.0, 0.3063),
        (3.0, 0.2031),
        (10.0, 0.16698),
        (10000.0, 0.151_515_48),
    ] {
        near(min_move::smart_default(scale), expected, 1e-9);
    }
}

#[test]
fn smart_min_move_floor_is_015() {
    assert_eq!(min_move::smart_default(-1.0), 0.15); // max(..., 0.15)
}

#[test]
fn smart_min_move_from_optics() {
    let scale = 206.265 * 3.75 * 2.0 / 200.0;
    near(
        min_move::smart_default_from_optics(200.0, 3.75, 2),
        0.1515 + 0.1548 / scale,
        1e-12,
    );
    assert_eq!(min_move::smart_default_from_optics(0.0, 3.75, 1), 0.2);
}
