// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/ClosedLoopTests.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/PredictiveGuidingTests.cs (PredictiveClosedLoopTests)

//! Predictive rerun of the shared closed-loop simulator suite.

#![allow(
    clippy::assert_is_empty,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test code: literal ports of the C# assertions"
)]

mod support;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::guiding::settings::AlgorithmSettings;

/// C# `PredictiveClosedLoopTests.UsePredictive`: Predictive on both axes, applied after each
/// case's own configuration.
fn predictive_both(s: GuiderSettings) -> GuiderSettings {
    GuiderSettings {
        ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        ..s
    }
}

closed_loop_cases!(Some(predictive_both));

/// Not a C# case: Predictive on both axes (the settings v3 default of a fresh profile) is built
/// by the factory, at construction and on a settings change, without the fallback to the classic
/// algorithms.
#[tokio::test]
async fn predictive_on_both_axes_is_created_without_a_fallback() {
    use ferrosky_guide_engine::algorithms::predictive::as_predictive;

    let both_predictive = |h: &Harness| {
        h.guider.with_algorithms(|ra, dec| {
            assert!(as_predictive(ra).is_some(), "RA is {}", ra.name());
            assert!(as_predictive(dec).is_some(), "Dec is {}", dec.name());
        });
    };
    let h = Harness::new(SimulatorScenario::good_mount(), Some(&predictive_both));
    both_predictive(&h);

    let classic = Harness::new(SimulatorScenario::good_mount(), None);
    classic
        .guider
        .update_settings(predictive_both(classic.guider.settings()));
    both_predictive(&classic);
    assert!(classic.named("EngineFault").is_empty());
}
