// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/PulseRejectedTests.cs

//! A pulse the mount reports it did not carry out (`PulseError::Rejected`) counts as not sent,
//! raises a rate-limited alert and does not stop guiding the way failed output does (port of
//! `Guiding/PulseRejectedTests.cs`).

#![allow(clippy::assert_is_empty, clippy::unwrap_used, reason = "test code")]

mod support;

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ferrosky_guide_engine::core::{GuideAxis, GuideDirection, PulseError, PulseOutput};
use ferrosky_guide_engine::guiding::{
    GuideErrorCode, Guider, GuiderEvent, GuiderSettings, GuiderState, SettleParams,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulated_mount::SimulatedMount;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use futures::future::BoxFuture;
use support::wall_clock_guard;
use tokio_util::sync::CancellationToken;

const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

/// While the guider guides, every pulse on the axis is rejected without moving the mount.
struct RejectingOutput {
    inner: Arc<SimulatedMount>,
    clock: Arc<VirtualClock>,
    axis: GuideAxis,
    guider: OnceLock<Guider>,
    rejected: AtomicI32,
    // pulses on the other axis sent right after a rejection, in the same frame
    sent_after_rejection: AtomicI32,
    last_rejected_at: Mutex<Duration>,
}

impl RejectingOutput {
    fn active(&self) -> bool {
        self.guider
            .get()
            .is_some_and(|g| g.state() == GuiderState::Guiding)
    }
}

impl PulseOutput for RejectingOutput {
    fn name(&self) -> String {
        self.inner.name().to_owned()
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    fn supports_simultaneous_pulses(&self) -> bool {
        false
    }

    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        if dir.axis() == self.axis && self.active() {
            self.rejected.fetch_add(1, Ordering::SeqCst);
            *self.last_rejected_at.lock().unwrap() = self.clock.elapsed();
            return Box::pin(async move {
                Err(PulseError::Rejected(format!(
                    "the driver rejected the {duration_ms} ms pulse"
                )))
            });
        }

        if self.rejected.load(Ordering::SeqCst) > 0
            && *self.last_rejected_at.lock().unwrap() == self.clock.elapsed()
            && dir.axis() != self.axis
        {
            self.sent_after_rejection.fetch_add(1, Ordering::SeqCst);
        }

        self.inner.pulse(dir, duration_ms, ct)
    }
}

fn create(
    axis: GuideAxis,
) -> (
    Arc<Guider>,
    Arc<RejectingOutput>,
    Arc<VirtualClock>,
    GuiderSettings,
) {
    let clock = Arc::new(VirtualClock::new(None));
    let scenario = SimulatorScenario::good_mount();
    let sim = Simulator::with_virtual_clock(scenario.clone(), clock.clone());
    let output = Arc::new(RejectingOutput {
        inner: sim.mount.clone(),
        clock: clock.clone(),
        axis,
        guider: OnceLock::new(),
        rejected: AtomicI32::new(0),
        sent_after_rejection: AtomicI32::new(0),
        last_rejected_at: Mutex::new(Duration::ZERO),
    });
    let settings = GuiderSettings {
        focal_length_mm: scenario.camera.focal_length_mm,
        exposure_ms: 2000.0,
        ..GuiderSettings::default()
    };
    let guider = Arc::new(Guider::new(
        sim.camera.clone(),
        output.clone(),
        sim.mount.clone(),
        clock.clone(),
        settings.clone(),
        None,
        Some(5),
    ));
    guider.set_auto_start_loop(false);
    let _ = output.guider.set((*guider).clone());
    (guider, output, clock, settings)
}

async fn run(guider: &Guider, clock: &VirtualClock, duration: Duration) {
    let _guide = guider.start_guiding(SETTLE, false, CancellationToken::new());
    guider.start_looping(clock.cancel_at(clock.elapsed() + duration));
    wall_clock_guard::within(guider.wait_for_loop(), duration).await;
}

#[tokio::test]
async fn rejected_dec_pulses_alert_without_stopping_guiding() {
    let (guider, output, clock, settings) = create(GuideAxis::Dec);
    let events: Arc<Mutex<Vec<GuiderEvent>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let events = events.clone();
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            if matches!(e, GuiderEvent::Alert(_)) {
                events.lock().unwrap().push(e.clone());
            }
        }));
    }

    let duration = Duration::from_mins(12);
    run(&guider, &clock, duration).await;

    let seen = events.lock().unwrap().clone();
    let alerts: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            GuiderEvent::Alert(a) => Some(a.clone()),
            _ => None,
        })
        .collect();
    assert!(
        output.rejected.load(Ordering::SeqCst) > settings.max_pulse_failures,
        "more rejections than the output failures that stop guiding"
    );
    let rejected: Vec<_> = alerts
        .iter()
        .filter(|a| a.code == GuideErrorCode::PulseRejected)
        .collect();
    assert!(!rejected.is_empty());
    assert!(rejected.len() <= 3, "at most one alert per 5 minutes");
    assert!(!alerts.iter().any(|a| matches!(
        a.code,
        GuideErrorCode::PulseOutputFailed | GuideErrorCode::MountDisconnected
    )));
    assert!(
        *output.last_rejected_at.lock().unwrap()
            > duration.checked_sub(Duration::from_mins(1)).unwrap(),
        "guiding went on to the end"
    );
}

#[tokio::test]
async fn a_rejected_ra_pulse_does_not_keep_the_dec_pulse_of_the_frame_from_being_sent() {
    let (guider, output, clock, _) = create(GuideAxis::Ra);
    let measured_pair = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen_pair = measured_pair.clone();
    guider.on_event(Arc::new(move |event: &GuiderEvent| {
        if let GuiderEvent::GuideStep(step) = event
            && let [ra, dec] = step.timing.pulses.as_slice()
            && ra.elapsed_ms.is_none()
            && let Some(elapsed_ms) = dec.elapsed_ms
        {
            assert!(ra.commanded_ms > 0 && dec.commanded_ms > 0);
            assert!(elapsed_ms.is_finite() && elapsed_ms >= 0.0);
            assert!(
                step.timing
                    .frame_to_pulse_ms
                    .is_some_and(|ms| ms >= step.timing.processing_ms)
            );
            seen_pair.store(true, Ordering::SeqCst);
        }
    }));
    run(&guider, &clock, Duration::from_mins(6)).await;

    // the RA pulse comes first in a frame: before, its rejection dropped the frame's Dec pulse too
    assert!(output.rejected.load(Ordering::SeqCst) > 0);
    assert!(
        output.sent_after_rejection.load(Ordering::SeqCst) > 0,
        "the Dec pulse of a frame whose RA pulse was rejected went out"
    );
    assert!(
        measured_pair.load(Ordering::SeqCst),
        "the guide step records both the rejected and successful command"
    );
}
