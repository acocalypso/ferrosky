// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/ClosedLoopTests.cs

//! Play measurement before guiding with a reused calibration after a meridian flip.

mod support;

use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashModel;
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, BacklashSettings, GuideErrorCode, GuideErrorSeverity, GuiderEvent,
    GuiderSettings, SettleResult,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use support::closed_loop::{Harness, Pending, SETTLE, Slot, slot, take};
use tokio_util::sync::CancellationToken;

fn play_model(mut settings: GuiderSettings) -> GuiderSettings {
    settings.dec_algorithm = AlgorithmSettings::new(GuideAlgorithmKind::Predictive);
    settings.backlash = BacklashSettings {
        enabled: true,
        pulse_ms: 900,
        model: BacklashModel::PlayModel,
        ..BacklashSettings::default()
    };
    settings
}

fn mount_with_play() -> SimulatorScenario {
    let mut scenario = SimulatorScenario::good_mount();
    scenario.mount.dec_drift_arcsec_per_min = 3.0;
    scenario.mount.dec_backlash_arcsec = 3.0;
    scenario
}

fn flip_after_first_settle(harness: &Harness, unavailable: Option<Duration>) -> Slot<SettleResult> {
    let second = slot();
    let pending = second.clone();
    let guider = harness.guider.clone();
    let mount = harness.sim.mount.clone();
    harness.set_on_event(move |event| {
        let mut pending = pending.lock().unwrap();
        if matches!(event, GuiderEvent::SettleDone { .. }) && pending.is_none() {
            guider.stop_guiding();
            mount.meridian_flip();
            if let Some(duration) = unavailable {
                mount.stop_responding_for(duration);
            }
            *pending = Some(Pending::new(guider.start_guiding(
                SETTLE,
                false,
                CancellationToken::new(),
            )));
        }
    });
    second
}

fn probes(harness: &Harness) -> Vec<(bool, String)> {
    harness
        .events()
        .into_iter()
        .filter_map(|event| {
            if let GuiderEvent::DecPlayProbe {
                measured, message, ..
            } = event
            {
                Some((measured, message))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn play_probe_after_the_flip_inverts_a_wrong_dec_flip_setting() {
    let mut scenario = mount_with_play();
    scenario.mount.dec_guide_reversed_on_west_pier = false;
    let harness = Harness::new(scenario, Some(&play_model));
    let second = flip_after_first_settle(&harness, None);
    let _ = harness.start_guiding();
    harness.run_for(Duration::from_mins(15)).await;

    assert!(take(&second).get().await.success);
    let probes = probes(&harness);
    assert_eq!(probes.len(), 2, "{probes:?}");
    assert!(probes[0].1.contains("North pulses moved the star South"));
    assert!(probes[0].1.contains("Dec inverted"));
    assert!(probes[1].0, "second measurement: {probes:?}");
    assert_eq!(
        harness
            .alert_events()
            .iter()
            .filter(|alert| alert.code == GuideErrorCode::DecFlipCorrected)
            .count(),
        1
    );
    assert_eq!(harness.named("CalibrationComplete").len(), 1);
    assert!(harness.guider.settings().dec_flip_required);
    assert_eq!(harness.alerts(GuideErrorSeverity::Critical), []);
    let dec = harness.sim.true_pointing_error_now().dec;
    assert!((-5.0..=5.0).contains(&dec), "Dec error {dec} arcsec");
}

#[tokio::test]
async fn play_probe_calibrates_again_when_dec_moves_the_wrong_way_and_may_not_be_inverted() {
    let mut scenario = mount_with_play();
    scenario.mount.dec_guide_reversed_on_west_pier = false;
    let harness = Harness::new(
        scenario,
        Some(&|settings| GuiderSettings {
            verify_dec_after_flip: false,
            ..play_model(settings)
        }),
    );
    let second = flip_after_first_settle(&harness, None);
    let _ = harness.start_guiding();
    harness.run_for(Duration::from_mins(15)).await;

    assert!(take(&second).get().await.success);
    let probes = probes(&harness);
    assert_eq!(probes.len(), 1, "{probes:?}");
    assert!(probes[0].1.contains("calibrating again"));
    let alerts = harness.alert_events();
    assert!(
        alerts
            .iter()
            .any(|alert| alert.code == GuideErrorCode::CalibrationInvalidated)
    );
    assert!(
        !alerts
            .iter()
            .any(|alert| alert.code == GuideErrorCode::DecFlipCorrected)
    );
    assert_eq!(harness.named("CalibrationComplete").len(), 2);
    assert_eq!(harness.alerts(GuideErrorSeverity::Critical), []);
}

#[tokio::test]
async fn play_learned_on_the_other_pier_side_is_forgotten_when_the_probe_fails() {
    let harness = Harness::new(mount_with_play(), Some(&play_model));
    let second = flip_after_first_settle(&harness, Some(Duration::from_mins(3)));
    let _ = harness.start_guiding();
    harness.run_for(Duration::from_mins(10)).await;

    assert!(second.lock().unwrap().is_some());
    let probes = probes(&harness);
    assert_eq!(probes.len(), 1, "{probes:?}");
    assert!(!probes[0].0);
    assert!(probes[0].1.contains("did not follow"), "{probes:?}");
    assert!(probes[0].1.contains("forgotten"), "{probes:?}");
}
