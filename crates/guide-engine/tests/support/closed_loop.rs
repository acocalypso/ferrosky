// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/ClosedLoopTests.cs

//! The closed-loop harness of `ClosedLoopTests` (`Harness`, `GuidedRun`): a simulator, a guider
//! and an event recorder wired together in virtual time. Guiding quality is judged against the
//! simulator's ground truth, not the guider's own measurements.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithm;
use ferrosky_guide_engine::algorithms::predictive::as_predictive;
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::guiding::{
    AlertEvent, AlgorithmSettings, GuideErrorSeverity, GuideStepEvent, Guider, GuiderEvent,
    GuiderSettings, SettleParams, SettleResult,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use tokio_util::sync::CancellationToken;

use super::wall_clock_guard;

/// `new SettleParams(1.5, 10, 120)` of the closed-loop tests.
pub const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

/// An event callback of the harness.
pub type Callback = Box<dyn FnMut(&GuiderEvent) + Send>;

/// A future started inside an event handler and looked at later (C# `Task<T>`: `IsCompleted`,
/// `await`).
pub struct Pending<T> {
    fut: Option<Pin<Box<dyn Future<Output = T> + Send>>>,
    result: Option<T>,
}

impl<T: Clone> Pending<T> {
    /// Wraps a future.
    pub fn new(f: impl Future<Output = T> + Send + 'static) -> Self {
        Self {
            fut: Some(Box::pin(f)),
            result: None,
        }
    }

    /// Polls once without waiting (C# `IsCompleted`).
    pub fn is_completed(&mut self) -> bool {
        if self.result.is_some() {
            return true;
        }
        let Some(f) = self.fut.as_mut() else {
            return false;
        };
        let mut cx = Context::from_waker(Waker::noop());
        if let Poll::Ready(r) = f.as_mut().poll(&mut cx) {
            self.result = Some(r);
            self.fut = None;
            true
        } else {
            false
        }
    }

    /// The outcome (C# `await`).
    pub async fn get(&mut self) -> T {
        if let Some(r) = &self.result {
            return r.clone();
        }
        let r = match self.fut.as_mut() {
            Some(f) => f.await,
            None => unreachable!("a pending future has a future or a result"),
        };
        self.fut = None;
        self.result = Some(r.clone());
        r
    }
}

/// A shared slot for a [`Pending`] set from an event handler.
pub type Slot<T> = Arc<Mutex<Option<Pending<T>>>>;

/// A new empty slot.
pub fn slot<T>() -> Slot<T> {
    Arc::new(Mutex::new(None))
}

/// Takes the pending future out of a slot (panics when the handler never set it).
pub fn take<T>(s: &Slot<T>) -> Pending<T> {
    s.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .expect("the handler started the operation")
}

/// Wires a simulator, a guider and an event recorder together.
pub struct Harness {
    /// The virtual clock.
    pub clock: Arc<VirtualClock>,
    /// The simulator.
    pub sim: Arc<Simulator>,
    /// The guider (a cheap handle; clone it into handlers).
    pub guider: Arc<Guider>,
    events: Arc<Mutex<Vec<GuiderEvent>>>,
    on_event: Arc<Mutex<Option<Callback>>>,
}

impl Harness {
    /// A harness on `scenario` with 2 s exposures, the scenario's focal length and dither seed 5;
    /// `configure` changes the settings.
    pub fn new(
        scenario: SimulatorScenario,
        configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
    ) -> Self {
        let clock = Arc::new(VirtualClock::new(None));
        let focal_length_mm = scenario.camera.focal_length_mm;
        let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
        let mut settings = GuiderSettings {
            focal_length_mm,
            exposure_ms: 2000.0,
            ..GuiderSettings::default()
        };
        if let Some(c) = configure {
            settings = c(settings);
        }
        let guider = Arc::new(Guider::new(
            sim.camera.clone(),
            sim.mount.clone(),
            sim.mount.clone(),
            clock.clone(),
            settings,
            None,
            Some(5),
        ));
        guider.set_auto_start_loop(false);
        let events: Arc<Mutex<Vec<GuiderEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let on_event: Arc<Mutex<Option<Callback>>> = Arc::new(Mutex::new(None));
        {
            let events = events.clone();
            let on_event = on_event.clone();
            guider.on_event(Arc::new(move |e: &GuiderEvent| {
                // a frame event carries the whole image: keeping every one would hold gigabytes
                if !matches!(e, GuiderEvent::FrameReady { .. }) {
                    events
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(e.clone());
                }
                if let Some(cb) = on_event
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut()
                {
                    cb(e);
                }
            }));
        }
        Self {
            clock,
            sim,
            guider,
            events,
            on_event,
        }
    }

    /// Sets the event callback (C# `OnEvent`).
    pub fn set_on_event(&self, f: impl FnMut(&GuiderEvent) + Send + 'static) {
        *self.on_event.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(f));
    }

    /// Removes the event callback.
    pub fn clear_on_event(&self) {
        *self.on_event.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The recorded events (all but `FrameReady`).
    pub fn events(&self) -> Vec<GuiderEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The recorded alerts.
    pub fn alert_events(&self) -> Vec<AlertEvent> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                GuiderEvent::Alert(a) => Some(a),
                _ => None,
            })
            .collect()
    }

    /// The recorded alerts of a severity.
    pub fn alerts(&self, severity: GuideErrorSeverity) -> Vec<AlertEvent> {
        self.alert_events()
            .into_iter()
            .filter(|a| a.severity == severity)
            .collect()
    }

    /// The recorded guide steps.
    pub fn steps(&self) -> Vec<GuideStepEvent> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                GuiderEvent::GuideStep(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    /// Events with the given PHD2 name.
    pub fn named(&self, name: &str) -> Vec<GuiderEvent> {
        self.events()
            .into_iter()
            .filter(|e| e.phd2_name() == name)
            .collect()
    }

    /// Seconds of `t` since the clock's epoch.
    pub fn seconds(&self, t: Time) -> f64 {
        seconds_since(self.clock.epoch(), t)
    }

    /// Runs the loop for `duration` of virtual time.
    pub async fn run_for(&self, duration: Duration) {
        let ct = self.clock.cancel_at(self.clock.elapsed() + duration);
        self.guider.start_looping(ct);
        wall_clock_guard::within(self.guider.wait_for_loop(), duration).await;
    }

    /// Starts guiding with [`SETTLE`].
    pub fn start_guiding(&self) -> Pending<SettleResult> {
        Pending::new(
            self.guider
                .start_guiding(SETTLE, false, CancellationToken::new()),
        )
    }

    /// True RMS (″, population σ per axis, combined) of the pointing error over guide frames after
    /// `from_sec` of guiding, excluding settling; and the same for the unguided error.
    pub fn true_rms(&self, from_sec: f64) -> (f64, f64) {
        let steps: Vec<GuideStepEvent> = self
            .steps()
            .into_iter()
            .filter(|s| !s.is_settling && !s.is_recenter_move && s.time >= from_sec)
            .collect();
        assert!(!steps.is_empty(), "guide steps after {from_sec} s");
        let g: Vec<_> = steps
            .iter()
            .map(|s| {
                self.sim
                    .mount
                    .get_pointing_error_breakdown(self.seconds(s.t))
            })
            .collect();
        let ra: Vec<f64> = g.iter().map(|b| b.total().ra).collect();
        let dec: Vec<f64> = g.iter().map(|b| b.total().dec).collect();
        let ura: Vec<f64> = g.iter().map(|b| b.total().ra - b.guiding.ra).collect();
        let udec: Vec<f64> = g.iter().map(|b| b.total().dec - b.guiding.dec).collect();
        (rms(&ra).hypot(rms(&dec)), rms(&ura).hypot(rms(&udec)))
    }

    /// The guided part of [`true_rms`](Self::true_rms) per axis (″).
    pub fn true_rms_axes(&self, from_sec: f64) -> (f64, f64) {
        let g: Vec<_> = self
            .steps()
            .into_iter()
            .filter(|s| !s.is_settling && !s.is_recenter_move && s.time >= from_sec)
            .map(|s| {
                self.sim
                    .mount
                    .get_pointing_error_breakdown(self.seconds(s.t))
            })
            .collect();
        let ra: Vec<f64> = g.iter().map(|b| b.total().ra).collect();
        let dec: Vec<f64> = g.iter().map(|b| b.total().dec).collect();
        (rms(&ra), rms(&dec))
    }
}

/// Population σ about the mean.
#[allow(clippy::cast_precision_loss, reason = "sample counts")]
pub fn rms(a: &[f64]) -> f64 {
    let m = a.iter().sum::<f64>() / a.len() as f64;
    (a.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / a.len() as f64).sqrt()
}

/// `(t - epoch).TotalSeconds`.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
pub fn seconds_since(epoch: Time, t: Time) -> f64 {
    let ticks = (t.as_nanosecond() - epoch.as_nanosecond()) / 100;
    ticks as f64 / 10_000_000.0
}

/// C# `GuidedRun.Describe`: what the Predictive filters learned, or the algorithm's name.
fn describe(axis: &str, a: &dyn GuideAlgorithm) -> String {
    match as_predictive(a) {
        Some(f) => format!(
            "{axis}: seeing {:.3} px, wander {:.3} px, gain {:.2}, drift {:.3} px/min, min move {:.3}, {:?} after {} frames, {} takeovers",
            f.seeing_px(),
            f.wander_px(),
            f.last_gain(),
            f.drift_px_per_sec() * 60.0,
            f.min_move(),
            f.state().phase,
            f.state().frames_learned,
            f.state().takeovers,
        ),
        None => format!("{axis}: {}", a.name()),
    }
}

/// The result of [`guided_run`].
pub struct GuidedRunResult {
    /// True RMS after 300 s, combined (″).
    pub rms: f64,
    /// RA (″).
    pub ra_rms: f64,
    /// Dec (″).
    pub dec_rms: f64,
    /// The image scale and what each algorithm learned (C# `Describe`).
    pub diagnostics: String,
}

/// C# `ClosedLoopTests.GuidedRun`: a guided run (calibration included, 25 minutes unless
/// `duration`) with the given algorithms (and further `configure`d settings): true RMS (″)
/// combined and per axis after the first 5 minutes.
pub async fn guided_run(
    scenario: SimulatorScenario,
    ra: AlgorithmSettings,
    dec: AlgorithmSettings,
    on_event: Option<Callback>,
    configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
    duration: Option<Duration>,
) -> GuidedRunResult {
    let cfg = move |s: GuiderSettings| {
        let algorithms = GuiderSettings {
            ra_algorithm: ra.clone(),
            dec_algorithm: dec.clone(),
            ..s
        };
        match configure {
            Some(c) => c(algorithms),
            None => algorithms,
        }
    };
    let h = Harness::new(scenario, Some(&cfg));
    if let Some(mut f) = on_event {
        h.set_on_event(move |e| f(e));
    }
    let mut guide = h.start_guiding();
    h.run_for(duration.unwrap_or(Duration::from_mins(25))).await;
    assert!(guide.get().await.success);
    assert_eq!(h.alerts(GuideErrorSeverity::Critical).len(), 0);
    let (ra_rms, dec_rms) = h.true_rms_axes(300.0);
    let (rms, _) = h.true_rms(300.0);
    let scale = h.guider.pixel_scale();
    let algorithms = h
        .guider
        .with_algorithms(|ra, dec| format!("{}; {}", describe("RA", ra), describe("Dec", dec)));
    GuidedRunResult {
        rms,
        ra_rms,
        dec_rms,
        diagnostics: format!("scale {scale:.2}″/px; {algorithms}"),
    }
}
