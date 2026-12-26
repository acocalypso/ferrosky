// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/BacklashMemoryTests.cs

//! The learned Dec backlash pulse: kept across settings changes and, through the host, sessions
//! (port of `Guiding/BacklashMemoryTests.cs`).

#![allow(clippy::assert_is_empty, clippy::unwrap_used, reason = "test code")]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::BacklashState;
use ferrosky_guide_engine::algorithms::backlash_store::BacklashStore;
use ferrosky_guide_engine::algorithms::pulse_model_store::PulseModelKey;
use ferrosky_guide_engine::guiding::{
    BacklashSettings, Guider, GuiderEvent, GuiderSettings, SettleParams,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use support::wall_clock_guard;
use tokio_util::sync::CancellationToken;

const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

fn on(pulse_ms: i32) -> BacklashSettings {
    BacklashSettings {
        enabled: true,
        pulse_ms,
        ..BacklashSettings::default()
    }
}

fn create(
    scenario: SimulatorScenario,
    backlash: BacklashSettings,
) -> (Guider, Arc<VirtualClock>, Arc<Mutex<Vec<BacklashState>>>) {
    let clock = Arc::new(VirtualClock::new(None));
    let focal_length_mm = scenario.camera.focal_length_mm;
    let sim = Simulator::with_virtual_clock(scenario, clock.clone());
    let settings = GuiderSettings {
        focal_length_mm,
        exposure_ms: 2000.0,
        backlash,
        ..GuiderSettings::default()
    };
    let guider = Guider::new(
        sim.camera.clone(),
        sim.mount.clone(),
        sim.mount.clone(),
        clock.clone(),
        settings,
        None,
        Some(5),
    );
    guider.set_auto_start_loop(false);
    let events: Arc<Mutex<Vec<BacklashState>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let events = events.clone();
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            if let GuiderEvent::BacklashPulseLearned { state, .. } = e {
                events.lock().unwrap().push(*state);
            }
        }));
    }

    (guider, clock, events)
}

async fn run_for(guider: &Guider, clock: &VirtualClock, duration: Duration) {
    guider.start_looping(clock.cancel_at(clock.elapsed() + duration));
    wall_clock_guard::within(guider.wait_for_loop(), duration).await;
}

fn with_backlash(g: &Guider, b: BacklashSettings) -> GuiderSettings {
    GuiderSettings {
        backlash: b,
        ..g.settings()
    }
}

#[tokio::test]
async fn a_restored_pulse_is_used_while_the_setting_is_the_one_it_was_learned_from() {
    let (guider, clock, _) = create(SimulatorScenario::good_mount(), on(200));
    assert_eq!(guider.dec_backlash_pulse_ms(), Some(200));

    guider.restore_backlash(Some(BacklashState {
        set_pulse_ms: 200,
        pulse_ms: 260,
    }));
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(guider.dec_backlash_pulse_ms(), Some(260));

    // another setting rebuilds the corrector: the learned pulse stays
    guider.update_settings(GuiderSettings {
        exposure_ms: 1500.0,
        ..guider.settings()
    });
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(guider.dec_backlash_pulse_ms(), Some(260));

    // a new pulse setting starts over from itself
    guider.update_settings(with_backlash(&guider, on(150)));
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(guider.dec_backlash_pulse_ms(), Some(150));

    // back to the setting it was learned from
    guider.update_settings(with_backlash(&guider, on(200)));
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(guider.dec_backlash_pulse_ms(), Some(260));

    guider.update_settings(with_backlash(
        &guider,
        BacklashSettings {
            enabled: false,
            ..on(200)
        },
    ));
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(
        guider.dec_backlash_pulse_ms(),
        None,
        "the compensation is off"
    );
}

#[tokio::test]
async fn a_restored_pulse_stays_within_the_range_of_the_setting() {
    let (guider, clock, _) = create(SimulatorScenario::good_mount(), on(200));
    guider.restore_backlash(Some(BacklashState {
        set_pulse_ms: 200,
        pulse_ms: 900,
    }));
    run_for(&guider, &clock, Duration::from_secs(4)).await;
    assert_eq!(
        guider.dec_backlash_pulse_ms(),
        Some(300),
        "1.5 × the setting is the ceiling"
    );
}

#[tokio::test]
#[ignore = "slow"]
async fn the_adaptive_compensation_reports_the_pulse_it_learned() {
    // 12″ of Dec backlash: far more than a 300 ms pulse takes up
    let (guider, clock, events) = create(SimulatorScenario::backlash(), on(300));
    let _guide = guider.start_guiding(SETTLE, false, CancellationToken::new());
    run_for(&guider, &clock, Duration::from_mins(40)).await;

    let learned = events.lock().unwrap().clone();
    assert!(!learned.is_empty());
    assert!(
        learned
            .iter()
            .all(|s| s.set_pulse_ms == 300 && s.pulse_ms >= 20 && s.pulse_ms <= 450),
        "{learned:?}"
    );
    assert_eq!(
        guider.dec_backlash_pulse_ms(),
        Some(learned.last().unwrap().pulse_ms)
    );
}

#[test]
fn the_store_keeps_a_pulse_per_profile_and_mount() {
    let mut store = BacklashStore::new();
    store.set(
        &PulseModelKey::new("p1", "EQMod"),
        BacklashState {
            set_pulse_ms: 200,
            pulse_ms: 260,
        },
    );
    store.set(
        &PulseModelKey::new("p1", "AM5"),
        BacklashState {
            set_pulse_ms: 100,
            pulse_ms: 80,
        },
    );

    let back = BacklashStore::from_json(&store.to_json()).unwrap();
    assert_eq!(back.count(), 2);
    assert_eq!(
        back.get(&PulseModelKey::new("p1", "EQMod")),
        Some(BacklashState {
            set_pulse_ms: 200,
            pulse_ms: 260
        })
    );
    assert_eq!(back.get(&PulseModelKey::new("p2", "EQMod")), None);
}
