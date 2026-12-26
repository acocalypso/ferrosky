// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/RaOnlyCalibrationTests.cs

//! A calibration made with Dec guiding off has no Dec rate, so it cannot guide Dec: as PHD2's
//! `Scope::IsCalibrated`, it does not count when Dec is guided, and guiding calibrates again
//! instead of sending 0 ms Dec pulses all night (port of `Guiding/RaOnlyCalibrationTests.cs`).

#![allow(clippy::assert_is_empty, clippy::unwrap_used, reason = "test code")]

mod support;

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::calibration::CalibrationData;
use ferrosky_guide_engine::core::DecGuideMode;
use ferrosky_guide_engine::guiding::{
    AlertEvent, GuideErrorCode, Guider, GuiderEvent, GuiderSettings, SettleParams, SettleResult,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use support::wall_clock_guard;
use tokio_util::sync::CancellationToken;

const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

type Callback = Box<dyn FnMut(&GuiderEvent) + Send>;

struct Run {
    clock: Arc<VirtualClock>,
    settings: GuiderSettings,
    guider: Guider,
    events: Arc<Mutex<Vec<GuiderEvent>>>,
    on_event: Arc<Mutex<Option<Callback>>>,
}

impl Run {
    fn new(dec_guide_mode: DecGuideMode) -> Self {
        let clock = Arc::new(VirtualClock::new(None));
        let scenario = SimulatorScenario::good_mount();
        let sim = Simulator::with_virtual_clock(scenario.clone(), clock.clone());
        let settings = GuiderSettings {
            focal_length_mm: scenario.camera.focal_length_mm,
            exposure_ms: 2000.0,
            dec_guide_mode,
            ..GuiderSettings::default()
        };
        let guider = Guider::new(
            sim.camera.clone(),
            sim.mount.clone(),
            sim.mount.clone(),
            clock.clone(),
            settings.clone(),
            None,
            Some(5),
        );
        guider.set_auto_start_loop(false);
        let events: Arc<Mutex<Vec<GuiderEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let on_event: Arc<Mutex<Option<Callback>>> = Arc::new(Mutex::new(None));
        {
            let events = events.clone();
            let on_event = on_event.clone();
            guider.on_event(Arc::new(move |e: &GuiderEvent| {
                if !matches!(e, GuiderEvent::FrameReady { .. }) {
                    events.lock().unwrap().push(e.clone());
                }
                if let Some(cb) = on_event.lock().unwrap().as_mut() {
                    cb(e);
                }
            }));
        }
        Self {
            clock,
            settings,
            guider,
            events,
            on_event,
        }
    }

    fn set_on_event(&self, f: impl FnMut(&GuiderEvent) + Send + 'static) {
        *self.on_event.lock().unwrap() = Some(Box::new(f));
    }

    fn alerts(&self) -> Vec<AlertEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                GuiderEvent::Alert(a) => Some(a.clone()),
                _ => None,
            })
            .collect()
    }

    fn clear_events(&self) {
        self.events.lock().unwrap().clear();
    }

    async fn run_for(&self, duration: Duration) {
        self.guider
            .start_looping(self.clock.cancel_at(self.clock.elapsed() + duration));
        wall_clock_guard::within(self.guider.wait_for_loop(), duration).await;
    }

    fn start(&self) -> impl Future<Output = SettleResult> + use<> {
        self.guider
            .start_guiding(SETTLE, false, CancellationToken::new())
    }

    /// Calibrates and guides with the guide mode given to the constructor.
    async fn calibrate_and_guide(&self) -> CalibrationData {
        let guide = self.start();
        self.run_for(Duration::from_mins(4)).await;
        assert!(guide.await.success);
        self.guider.calibration().unwrap()
    }

    fn with_dec(&self, mode: DecGuideMode) -> GuiderSettings {
        GuiderSettings {
            dec_guide_mode: mode,
            ..self.settings.clone()
        }
    }
}

fn has(alerts: &[AlertEvent], code: GuideErrorCode) -> bool {
    alerts.iter().any(|a| a.code == code)
}

#[tokio::test]
async fn a_calibration_made_with_dec_off_is_made_again_when_dec_is_guided() {
    let run = Run::new(DecGuideMode::Off);
    let ra_only = run.calibrate_and_guide().await;
    assert!(!ra_only.has_dec_calibration(), "Dec guiding was off");

    run.guider.stop_guiding();
    run.guider.update_settings(run.with_dec(DecGuideMode::Auto));
    run.clear_events();
    let guide = run.start();
    run.run_for(Duration::from_mins(6)).await;

    assert!(guide.await.success);
    assert!(has(&run.alerts(), GuideErrorCode::CalibrationInvalidated));
    let cal = run.guider.calibration().unwrap();
    assert_ne!(cal, ra_only);
    assert!(
        cal.has_dec_calibration(),
        "the new calibration measured Dec"
    );
}

#[tokio::test]
async fn with_dec_off_the_calibration_is_used_again() {
    let run = Run::new(DecGuideMode::Off);
    let ra_only = run.calibrate_and_guide().await;

    run.guider.stop_guiding();
    run.clear_events();
    let guide = run.start();
    run.run_for(Duration::from_mins(2)).await;

    assert!(guide.await.success);
    assert!(!has(&run.alerts(), GuideErrorCode::CalibrationInvalidated));
    // C# BeSameAs: the same calibration (no new calibration was made)
    assert_eq!(
        run.guider.calibration().unwrap().timestamp,
        ra_only.timestamp
    );
    assert!(
        !run.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, GuiderEvent::CalibrationComplete { .. }))
    );
}

#[tokio::test]
async fn switching_dec_on_while_guiding_on_a_calibration_without_dec_warns() {
    let run = Run::new(DecGuideMode::Off);
    let switched = Arc::new(AtomicBool::new(false));
    let steps_after_switch = Arc::new(AtomicI32::new(0));
    {
        let g = run.guider.clone();
        let auto = run.with_dec(DecGuideMode::Auto);
        let (sw, steps) = (switched.clone(), steps_after_switch.clone());
        let mut settled = false;
        run.set_on_event(move |e| {
            if matches!(e, GuiderEvent::SettleDone { .. }) {
                settled = true;
            } else if sw.load(Ordering::SeqCst) && matches!(e, GuiderEvent::GuideStep(_)) {
                steps.fetch_add(1, Ordering::SeqCst);
            } else if settled
                && !sw.load(Ordering::SeqCst)
                && matches!(e, GuiderEvent::GuideStep(s) if !s.is_settling)
            {
                sw.store(true, Ordering::SeqCst);
                g.update_settings(auto.clone());
            }
        });
    }

    let guide = run.start();
    run.run_for(Duration::from_mins(5)).await;

    assert!(guide.await.success);
    assert!(!run.guider.calibration().unwrap().has_dec_calibration());
    assert!(switched.load(Ordering::SeqCst));
    assert!(has(&run.alerts(), GuideErrorCode::NotCalibrated));
    assert!(
        steps_after_switch.load(Ordering::SeqCst) > 10,
        "the warning does not stop guiding"
    );
}

#[tokio::test]
async fn switching_dec_on_while_paused_on_a_calibration_without_dec_warns() {
    let run = Run::new(DecGuideMode::Off);
    let switched = Arc::new(AtomicBool::new(false));
    {
        let g = run.guider.clone();
        let auto = run.with_dec(DecGuideMode::Auto);
        let sw = switched.clone();
        let mut settled = false;
        run.set_on_event(move |e| {
            if matches!(e, GuiderEvent::SettleDone { .. }) {
                settled = true;
            } else if settled
                && !sw.load(Ordering::SeqCst)
                && matches!(e, GuiderEvent::GuideStep(s) if !s.is_settling)
            {
                // as for a meridian flip or a dither: paused, then resumed on the same
                // calibration
                sw.store(true, Ordering::SeqCst);
                g.pause(false);
                g.update_settings(auto.clone());
                g.resume();
            }
        });
    }

    let guide = run.start();
    run.run_for(Duration::from_mins(5)).await;

    assert!(guide.await.success);
    assert!(switched.load(Ordering::SeqCst));
    assert!(!run.guider.calibration().unwrap().has_dec_calibration());
    assert!(has(&run.alerts(), GuideErrorCode::NotCalibrated));
}

#[tokio::test]
async fn switching_dec_on_during_a_calibration_without_dec_warns_when_it_ends() {
    let run = Run::new(DecGuideMode::Off);
    let switched = Arc::new(AtomicBool::new(false));
    {
        let g = run.guider.clone();
        let auto = run.with_dec(DecGuideMode::Auto);
        let sw = switched.clone();
        run.set_on_event(move |e| {
            if !sw.load(Ordering::SeqCst) && matches!(e, GuiderEvent::Calibrating(_)) {
                sw.store(true, Ordering::SeqCst);
                g.update_settings(auto.clone());
            }
        });
    }

    let guide = run.start();
    run.run_for(Duration::from_mins(5)).await;

    assert!(guide.await.success);
    assert!(switched.load(Ordering::SeqCst));
    assert!(
        !run.guider.calibration().unwrap().has_dec_calibration(),
        "the calibration kept the mode it started with"
    );
    assert!(has(&run.alerts(), GuideErrorCode::NotCalibrated));
}
