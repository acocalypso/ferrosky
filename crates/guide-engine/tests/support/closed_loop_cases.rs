// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/ClosedLoopTests.cs

//! The closed-loop cases of `ClosedLoopTests`, shared by the classic run and the Predictive
//! rerun (C# `PredictiveClosedLoopTests`): `closed_loop_cases!(override_fn)` generates every
//! case, where `override_fn` is an `Option<fn(GuiderSettings) -> GuiderSettings>` applied after
//! each case's own configuration (C# `AlgorithmOverride`).

/// Generates the closed-loop cases with the given algorithm override (`None` or
/// `Some(fn(GuiderSettings) -> GuiderSettings)`).
#[macro_export]
macro_rules! closed_loop_cases {
    ($override_fn:expr) => {
/// C# `ClosedLoopTests.AlgorithmOverride`.
const ALGORITHM_OVERRIDE: Option<fn(GuiderSettings) -> GuiderSettings> = $override_fn;

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::calibration::RotatorGuideCamera;
use ferrosky_guide_engine::calibration::mount_transform;
use ferrosky_guide_engine::core::{DecGuideMode, GuidePoint, MountState, PierSide, Time};
use ferrosky_guide_engine::guiding::cycle_timing::CycleTimer;
use ferrosky_guide_engine::guiding::{
    AlertEvent, GuideErrorCode, GuideErrorSeverity, Guider, GuiderEvent, GuiderSettings,
    GuiderState, SettleParams, SettleResult,
};
use ferrosky_guide_engine::logging::guide_log_bridge::{GuideLogBridge, GuideLogContext};
use ferrosky_guide_engine::logging::guiding_log::GuidingLog;
use ferrosky_guide_engine::multi_star::types::{StarSelectionError, StarSelectionResult};
use ferrosky_guide_engine::simulation::config::{
    MountSimConfig, SimStar, SkyOffset, SkySimConfig, StarOcclusion, TransparencyWindow,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulated_camera::CaptureFault;
use support::closed_loop::{Harness, Pending, SETTLE, Slot, seconds_since, slot, take};
use support::sim_test_helpers::assert_approx;
use tokio_util::sync::CancellationToken;

fn harness(
    scenario: SimulatorScenario,
    configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
) -> Harness {
    Harness::new(
        scenario,
        Some(&|settings| {
            let settings = match configure {
                Some(configure) => configure(settings),
                None => settings,
            };
            // C# `AlgorithmOverride`, applied after the case's own configuration
            match ALGORITHM_OVERRIDE {
                Some(algorithm_override) => algorithm_override(settings),
                None => settings,
            }
        }),
    )
}

fn sh<T>(v: T) -> Arc<Mutex<T>> {
    Arc::new(Mutex::new(v))
}

fn good_mount_with(f: impl FnOnce(&mut MountSimConfig)) -> SimulatorScenario {
    let mut s = SimulatorScenario::good_mount();
    f(&mut s.mount);
    s
}

fn good_sky_with(f: impl FnOnce(&mut SkySimConfig)) -> SimulatorScenario {
    let mut s = SimulatorScenario::good_mount();
    f(&mut s.sky);
    s
}

fn rotator_yes(s: GuiderSettings) -> GuiderSettings {
    GuiderSettings {
        rotator_turns_guide_camera: RotatorGuideCamera::Yes,
        ..s
    }
}

fn alerts_of(h: &Harness, code: GuideErrorCode) -> Vec<AlertEvent> {
    h.alert_events()
        .into_iter()
        .filter(|a| a.code == code)
        .collect()
}

fn details_of(h: &Harness, code: GuideErrorCode) -> Vec<String> {
    alerts_of(h, code)
        .into_iter()
        .map(|a| a.detail.unwrap_or_default())
        .collect()
}

/// Seconds (since the epoch) of the events with the PHD2 name.
fn times(h: &Harness, name: &str) -> Vec<f64> {
    h.named(name)
        .iter()
        .map(|e| h.seconds(e.timestamp()))
        .collect()
}

fn count(h: &Harness, name: &str) -> usize {
    h.named(name).len()
}

fn no_critical(h: &Harness) {
    let critical = h.alerts(GuideErrorSeverity::Critical);
    assert!(critical.is_empty(), "critical alerts: {critical:?}");
}

// guide frames that sent corrections after t
fn guide_steps_after(h: &Harness, t: Time) -> usize {
    h.steps()
        .iter()
        .filter(|g| g.t > t && !g.is_settling)
        .count()
}

fn start_times(h: &Harness) -> Vec<Time> {
    h.named("StartGuiding")
        .iter()
        .map(GuiderEvent::timestamp)
        .collect()
}

// how far the calibration's RA angle is from the simulated camera's (degrees): East pulses move
// the star against the camera's +RA direction, which turns by 180° on pier side West
fn calibration_error_deg(h: &Harness) -> f64 {
    let west = h.sim.mount.snapshot().pier_side == PierSide::West;
    let truth =
        mount_transform::radians(h.sim.camera.camera_angle_deg() + if west { 0.0 } else { 180.0 });
    let cal = h.guider.calibration().unwrap();
    mount_transform::degrees(mount_transform::norm_angle(cal.x_angle - truth))
}

fn in_range(v: f64, lo: f64, hi: f64, what: &str) {
    assert!((lo..=hi).contains(&v), "{what}: {v} not in {lo}..={hi}");
}

fn settle_done(e: &GuiderEvent) -> bool {
    matches!(e, GuiderEvent::SettleDone { .. })
}

fn guide(g: &Guider, settle: SettleParams, force: bool) -> Pending<SettleResult> {
    Pending::new(g.start_guiding(settle, force, CancellationToken::new()))
}

fn dither(g: &Guider, amount: f64, settle: SettleParams) -> Pending<SettleResult> {
    Pending::new(g.dither(amount, false, settle, CancellationToken::new()))
}

fn put<T>(s: &Slot<T>, p: Pending<T>) {
    *s.lock().unwrap() = Some(p);
}

fn is_set<T>(s: &Slot<T>) -> bool {
    s.lock().unwrap().is_some()
}

fn last_error_code(h: &Harness) -> GuideErrorCode {
    h.guider.last_error().unwrap().code
}

#[tokio::test]
async fn calibrates_and_guides_a_good_mount() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    assert!(guide.get().await.success);
    let complete = h.named("CalibrationComplete");
    assert_eq!(complete.len(), 1);
    let GuiderEvent::CalibrationComplete {
        calibration: cal, ..
    } = &complete[0]
    else {
        unreachable!()
    };

    // expected RA rate: 0.5 × 15.041″/s × cos(20°) / scale, in px/ms
    let scale = h.guider.pixel_scale();
    let expected_x = 0.5 * 15.041 * (20.0 * std::f64::consts::PI / 180.0).cos() / scale / 1000.0;
    let expected_y = 0.5 * 15.041 / scale / 1000.0;
    assert_approx(cal.x_rate, expected_x, expected_x * 0.1);
    assert_approx(cal.y_rate, expected_y, expected_y * 0.1);
    assert!(
        mount_transform::MountTransform::orthogonality_error_degrees(cal.x_angle, cal.y_angle)
            < 5.0
    );

    let (guided, unguided) = h.true_rms(300.0);
    println!(
        "GoodMount true RMS guided {guided:.2}″ unguided {unguided:.2}″; guider RMS {:.2}″",
        h.guider.statistics().unwrap().session.rms_total_arcsec
    );
    assert!(guided < 0.8);
    assert!(guided < unguided * 0.5);
    assert_eq!(
        h.guider.state(),
        GuiderState::Stopped,
        "the loop ended with the virtual-time cancellation"
    );
    no_critical(&h);
}

#[tokio::test]
async fn drift_mode_restricts_declination_pulses_after_a_stable_drift() {
    use ferrosky_guide_engine::{
        algorithms::dec_direction_policy::DecDirectionNoteKind,
        core::{DecGuideDirection, GuideDirection},
    };

    let scenario = good_mount_with(|mount| mount.dec_drift_arcsec_per_min = 3.0);
    let h = harness(
        scenario,
        Some(&|settings| GuiderSettings {
            dec_guide_mode: DecGuideMode::Drift,
            ..settings
        }),
    );
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;
    assert!(guide.get().await.success);

    let (picked_at, allowed) = h
        .events()
        .into_iter()
        .find_map(|event| match event {
            GuiderEvent::DecDirectionNote {
                t,
                kind: DecDirectionNoteKind::Switch,
                direction,
                ..
            } => match direction {
                DecGuideDirection::Both => None,
                DecGuideDirection::North => Some((t, GuideDirection::North)),
                DecGuideDirection::South => Some((t, GuideDirection::South)),
            },
            _ => None,
        })
        .expect("a stable drift should pick a direction");
    let steps = h.steps();
    let corrections: Vec<_> = steps
        .iter()
        .filter(|step| step.t > picked_at && !step.is_settling)
        .filter_map(|step| step.dec_direction)
        .collect();
    assert!(!corrections.is_empty());
    assert!(corrections.iter().all(|direction| *direction == allowed));

    let mut settings = h.guider.settings();
    settings.dec_guide_mode = DecGuideMode::Auto;
    h.guider.update_settings(settings.clone());
    assert_eq!(h.guider.dec_direction(), None);
    settings.dec_guide_mode = DecGuideMode::Drift;
    h.guider.update_settings(settings);
    assert_eq!(
        h.guider.dec_direction().unwrap().direction,
        DecGuideDirection::Both
    );
}

#[tokio::test]
#[ignore = "slow"]
async fn pulse_model_learns_what_the_pulses_move_calibration_off() {
    pulse_model_learns_what_the_pulses_move(true).await;
}

#[tokio::test]
#[ignore = "slow"]
async fn pulse_model_learns_what_the_pulses_move_calibration_correct() {
    pulse_model_learns_what_the_pulses_move(false).await;
}

async fn pulse_model_learns_what_the_pulses_move(calibration_off: bool) {
    let scenario = good_mount_with(|mount| {
        mount.dec_backlash_arcsec = 2.0;
        mount.dec_drift_arcsec_per_min = 1.0;
    });
    let factors = if calibration_off {
        (1.0 / 1.14, 1.0 / 0.78)
    } else {
        (1.0, 1.0)
    };
    let (off, _, _) = dithered_pulse_run(scenario.clone(), false, factors).await;
    let (on, learned, updates) = dithered_pulse_run(scenario, true, factors).await;
    let ra = learned.ra.unwrap();
    let dec = learned.dec.unwrap();
    assert_approx(
        ra.effect,
        if calibration_off { 1.14 } else { 1.0 },
        0.07_f64.max(2.5 * ra.effect_sigma),
    );
    assert_approx(
        dec.effect,
        if calibration_off { 0.78 } else { 1.0 },
        0.07_f64.max(2.5 * dec.effect_sigma),
    );
    assert!(updates > 0);
    assert!(
        on < off * 1.03,
        "combined RMS: corrected {on}, uncorrected {off}"
    );
}

async fn dithered_pulse_run(
    scenario: SimulatorScenario,
    use_pulse_model: bool,
    factors: (f64, f64),
) -> (
    f64,
    ferrosky_guide_engine::algorithms::pulse_model::PulseModelValues,
    usize,
) {
    use ferrosky_guide_engine::{
        algorithms::GuideAlgorithmKind, guiding::settings::AlgorithmSettings,
    };

    let h = harness(
        scenario,
        Some(&|settings| {
            let predictive = AlgorithmSettings {
                kind: GuideAlgorithmKind::Predictive,
                parameters: None,
            };
            GuiderSettings {
                ra_algorithm: predictive.clone(),
                dec_algorithm: predictive,
                pulse_model: use_pulse_model,
                ..settings
            }
        }),
    );
    let mut calibrate = h.start_guiding();
    h.run_for(Duration::from_mins(3)).await;
    assert!(calibrate.get().await.success);
    let mut calibration = h.guider.calibration().unwrap();
    calibration.x_rate *= factors.0;
    calibration.y_rate *= factors.1;
    h.guider.load_calibration(calibration);

    let guider = h.guider.clone();
    let mut frames = None;
    h.set_on_event(move |event| match event {
        GuiderEvent::SettleDone { .. } => frames = Some(0),
        GuiderEvent::GuideStep(_) => {
            if let Some(count) = &mut frames {
                *count += 1;
                if *count == 45 {
                    frames = None;
                    drop(guider.dither(5.0, false, SETTLE, CancellationToken::new()));
                }
            }
        }
        _ => {}
    });
    let from = h.clock.elapsed().as_secs_f64() + 30.0 * 60.0;
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(60)).await;
    assert!(guide.get().await.success);
    no_critical(&h);

    let mut stretches: Vec<Vec<(f64, f64)>> = vec![Vec::new()];
    for event in h.events() {
        match event {
            GuiderEvent::GuidingDithered { .. } => stretches.push(Vec::new()),
            GuiderEvent::GuideStep(step)
                if !step.is_settling && !step.is_recenter_move && h.seconds(step.t) >= from =>
            {
                let true_error = h
                    .sim
                    .mount
                    .get_pointing_error_breakdown(h.seconds(step.t))
                    .total();
                stretches
                    .last_mut()
                    .unwrap()
                    .push((true_error.ra, true_error.dec));
            }
            _ => {}
        }
    }
    let (mut sum_ra, mut sum_dec) = (0.0, 0.0);
    let mut count = 0;
    for errors in stretches.iter().filter(|errors| !errors.is_empty()) {
        let n = errors.len() as f64;
        let mean_ra = errors.iter().map(|e| e.0).sum::<f64>() / n;
        let mean_dec = errors.iter().map(|e| e.1).sum::<f64>() / n;
        sum_ra += errors
            .iter()
            .map(|&(ra, _)| (ra - mean_ra).powi(2))
            .sum::<f64>();
        sum_dec += errors
            .iter()
            .map(|&(_, dec)| (dec - mean_dec).powi(2))
            .sum::<f64>();
        count += errors.len();
    }
    assert!(count > 300);
    let ra = (sum_ra / count as f64).sqrt();
    let dec = (sum_dec / count as f64).sqrt();
    let combined = (ra * ra + dec * dec).sqrt();
    (
        combined,
        h.guider.pulse_model_learned(),
        h.named("PulseModelUpdated").len(),
    )
}

#[tokio::test]
async fn tames_large_periodic_error() {
    let h = harness(SimulatorScenario::poor_periodic_error(), None);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(25)).await;

    assert!(guide.get().await.success);
    let (guided, unguided) = h.true_rms(300.0);
    println!("PoorPE true RMS guided {guided:.2}″ unguided {unguided:.2}″");
    assert!(guided < unguided * 0.25);
    no_critical(&h);
}

#[tokio::test]
async fn dithers_and_settles() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let results: Arc<Mutex<Vec<Pending<SettleResult>>>> = sh(Vec::new());
    {
        let g = h.guider.clone();
        let results = results.clone();
        let dithers = AtomicI32::new(0);
        h.set_on_event(move |e| {
            if settle_done(e) && dithers.load(Ordering::SeqCst) < 3 {
                dithers.fetch_add(1, Ordering::SeqCst);
                results
                    .lock()
                    .unwrap()
                    .push(dither(&g, 5.0, SettleParams::new(1.5, 10.0, 120.0)));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    let mut results = std::mem::take(&mut *results.lock().unwrap());
    assert_eq!(results.len(), 3);
    for r in &mut results {
        assert!(r.get().await.success);
    }

    assert_eq!(count(&h, "GuidingDithered"), 3);
    let done = h.named("SettleDone");
    assert_eq!(done.len(), 4);
    assert!(done.iter().all(|e| e.settle_succeeded() == Some(true)));
    assert!(h.steps().iter().any(|s| s.is_recenter_move));
}

#[tokio::test]
async fn survives_passing_clouds() {
    let h = harness(SimulatorScenario::clouds(), None);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    assert!(guide.get().await.success);
    assert!(count(&h, "StarLost") > 0);
    assert!(!alerts_of(&h, GuideErrorCode::StarReacquired).is_empty());
    no_critical(&h);
    assert!(h.steps().last().unwrap().time > 400.0);
}

#[tokio::test]
async fn the_polar_alignment_estimate_uses_the_declination_guided_at() {
    // calibrated at the equator, guided at 60°: Barrett's estimate divides the Dec drift by cos δ
    // of the latter
    let h = harness(good_mount_with(|m| m.declination_deg = 0.0), None);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(3)).await;
    assert!(guide.get().await.success);
    h.guider.stop_guiding();

    h.sim.mount.set_declination(60.0);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(1)).await;

    assert!(guide.get().await.success);
    assert_approx(
        h.guider.statistics().unwrap().declination_deg.unwrap(),
        60.0,
        0.01,
    );
}

#[tokio::test]
async fn fails_after_reacquire_timeout() {
    let scenario =
        good_sky_with(|s| s.transparency = vec![TransparencyWindow::new(300.0, 500.0, 0.0, 2.0)]);
    let cfg = |mut s: GuiderSettings| {
        s.safety.stop_on_lost_star_timeout = true;
        s
    };
    let h = harness(scenario, Some(&cfg));
    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert_eq!(last_error_code(&h), GuideErrorCode::StarReacquireTimeout);
    let lost = h.named("StarLost")[0].timestamp();
    let failed = alerts_of(&h, GuideErrorCode::StarReacquireTimeout);
    assert_eq!(failed.len(), 1);
    in_range(
        seconds_since(lost, failed[0].t),
        60.0,
        66.0,
        "lost to failed",
    );
    assert!(
        h.steps().iter().all(|s| s.t <= lost),
        "no corrections while the star is lost"
    );
}

#[tokio::test]
async fn stops_on_runaway_when_corrections_have_the_wrong_sign() {
    let h = harness(good_mount_with(|m| m.dec_drift_arcsec_per_min = 3.0), None);
    let fault_at: Arc<Mutex<Option<Time>>> = sh(None);
    {
        let sim = h.sim.clone();
        let fault_at = fault_at.clone();
        h.set_on_event(move |e| {
            let mut f = fault_at.lock().unwrap();
            if settle_done(e) && f.is_none() {
                *f = Some(e.timestamp());
                sim.mount.set_invert_dec_pulses(true);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert_eq!(last_error_code(&h), GuideErrorCode::RunawayDetected);
    let stops = alerts_of(&h, GuideErrorCode::RunawayDetected);
    assert_eq!(stops.len(), 1);
    let fault = fault_at.lock().unwrap().unwrap();
    let after = seconds_since(fault, stops[0].t);
    println!(
        "runaway detected {after:.0} s after the fault; true error then {:.1}″",
        h.sim.true_pointing_error(h.seconds(stops[0].t)).dec
    );
    assert!(after / 60.0 < 5.0);
}

#[tokio::test]
async fn stops_when_the_mount_ignores_pulses() {
    let h = harness(good_mount_with(|m| m.ra_drift_arcsec_per_min = 20.0), None);
    let fault_at: Arc<Mutex<Option<Time>>> = sh(None);
    {
        let sim = h.sim.clone();
        let fault_at = fault_at.clone();
        h.set_on_event(move |e| {
            let mut f = fault_at.lock().unwrap();
            if settle_done(e) && f.is_none() {
                *f = Some(e.timestamp());
                sim.mount.set_not_responding(true);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert!(matches!(
        last_error_code(&h),
        GuideErrorCode::MountNotResponding | GuideErrorCode::RunawayDetected
    ));
    let stop = h
        .alert_events()
        .into_iter()
        .find(|a| a.severity == GuideErrorSeverity::Critical)
        .unwrap()
        .t;
    let fault = fault_at.lock().unwrap().unwrap();
    assert!(seconds_since(fault, stop) < 90.0);
}

#[tokio::test]
async fn retries_transient_camera_failures_and_fails_on_persistent_ones() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let steps = Arc::new(AtomicI32::new(0));
    {
        let sim = h.sim.clone();
        let steps = steps.clone();
        h.set_on_event(move |e| {
            if matches!(e, GuiderEvent::GuideStep(_)) {
                let n = steps.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 50 {
                    sim.camera.inject_faults(CaptureFault::Failure, 2);
                }
                if n == 150 {
                    sim.camera.inject_faults(CaptureFault::Failure, 100);
                }
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    assert!(alerts_of(&h, GuideErrorCode::CameraCaptureFailed).len() >= 2);
    assert!(!alerts_of(&h, GuideErrorCode::CameraReconnecting).is_empty());
    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert_eq!(last_error_code(&h), GuideErrorCode::CameraFailed);
    assert!(
        steps.load(Ordering::SeqCst) >= 150,
        "guiding continued after the transient failures"
    );
}

#[tokio::test]
async fn pauses_during_a_short_slew_and_resumes() {
    let h = harness(SimulatorScenario::good_mount(), None);
    {
        let sim = h.sim.clone();
        let slewed = AtomicBool::new(false);
        h.set_on_event(move |e| {
            if settle_done(e) && !slewed.swap(true, Ordering::SeqCst) {
                sim.mount
                    .start_slew(SkyOffset { ra: 0.0, dec: 0.0 }, Duration::from_secs(10));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let paused = h.named("Paused");
    assert_eq!(paused.len(), 1);
    assert!(matches!(&paused[0], GuiderEvent::Paused { reason, .. } if reason == "Slewing"));
    let resumed = h.named("Resumed");
    assert_eq!(resumed.len(), 1);
    let resumed = resumed[0].timestamp();
    assert!(
        h.steps()
            .iter()
            .any(|s| s.t > resumed && s.ra_duration + s.dec_duration > 0)
    );
    no_critical(&h);
}

#[tokio::test]
async fn stays_paused_after_a_large_slew_until_resumed() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let resume_requested_at: Arc<Mutex<Option<Time>>> = sh(None);
    {
        let sim = h.sim.clone();
        let g = h.guider.clone();
        let epoch = h.clock.epoch();
        let rr = resume_requested_at.clone();
        let mut slewed = false;
        let mut paused_at: Option<Time> = None;
        h.set_on_event(move |e| {
            if settle_done(e) && !slewed {
                slewed = true;
                sim.mount.start_slew(
                    SkyOffset {
                        ra: 600.0,
                        dec: 300.0,
                    },
                    Duration::from_secs(10),
                );
            }

            if let GuiderEvent::Paused { t, .. } = e
                && paused_at.is_none()
            {
                paused_at = Some(*t);
            }

            let mut rr = rr.lock().unwrap();
            if slewed
                && rr.is_none()
                && matches!(
                    e,
                    GuiderEvent::LoopingExposures { .. }
                        | GuiderEvent::GuideStep(_)
                        | GuiderEvent::StarLost(_)
                )
                && paused_at.is_some_and(|p| {
                    seconds_since(epoch, e.timestamp()) > seconds_since(epoch, p) + 60.0
                })
            {
                *rr = Some(e.timestamp());
                g.resume();
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    let paused = h.named("Paused");
    assert_eq!(paused.len(), 1);
    let paused = paused[0].timestamp();
    let resume = resume_requested_at.lock().unwrap().unwrap();
    assert!(
        !h.steps()
            .iter()
            .any(|s| s.t > paused && s.t < resume && s.ra_duration + s.dec_duration > 0),
        "no corrections while paused after a large move"
    );
    assert!(
        h.named("StarSelected")
            .iter()
            .any(|s| s.timestamp() > resume),
        "a new star is selected after resuming"
    );
    assert_eq!(count(&h, "StartGuiding"), 2);
    assert_eq!(
        count(&h, "CalibrationComplete"),
        1,
        "the calibration is reused"
    );
}

/// A run that, after the first settle, stops guiding, flips the mount (and `then`) and starts
/// again.
fn flip_after_first_settle(
    h: &Harness,
    then: impl Fn(&Guider) + Send + 'static,
) -> Slot<SettleResult> {
    let second = slot();
    let g = h.guider.clone();
    let sim = h.sim.clone();
    let s2 = second.clone();
    h.set_on_event(move |e| {
        if settle_done(e) && !is_set(&s2) {
            g.stop_guiding();
            sim.mount.meridian_flip();
            then(&g);
            put(&s2, guide(&g, SETTLE, false));
        }
    });
    second
}

#[tokio::test]
async fn post_flip_dec_self_check_fixes_wrong_dec_flip_setting() {
    // the mount really requires a Dec flip after the meridian flip, but the setting says it doesn't
    let h = harness(
        good_mount_with(|m| {
            m.dec_guide_reversed_on_west_pier = false;
            m.dec_drift_arcsec_per_min = 3.0;
        }),
        None,
    );
    let second = flip_after_first_settle(&h, |_| {});

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    for a in h.alert_events() {
        println!("{:.0}s {:?} {:?}", h.seconds(a.t), a.code, a.detail);
    }

    assert!(take(&second).get().await.success);
    assert_eq!(count(&h, "CalibrationDataFlipped"), 1);
    assert_eq!(alerts_of(&h, GuideErrorCode::DecFlipCorrected).len(), 1);
    let updated = h.named("CalibrationUpdated");
    assert!(matches!(
        updated.last().unwrap(),
        GuiderEvent::CalibrationUpdated {
            dec_flip_required: true,
            ..
        }
    ));
    no_critical(&h);
    assert!(h.guider.settings().dec_flip_required);
}

#[tokio::test]
async fn correct_dec_flip_setting_is_left_alone() {
    let h = harness(good_mount_with(|m| m.dec_drift_arcsec_per_min = 3.0), None);
    let second = flip_after_first_settle(&h, |_| {});

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(20)).await;

    assert!(take(&second).get().await.success);
    assert_eq!(count(&h, "CalibrationDataFlipped"), 1);
    assert!(alerts_of(&h, GuideErrorCode::DecFlipCorrected).is_empty());
    no_critical(&h);
}

/// C# `PlayModel`: the play-model backlash on a Predictive Dec algorithm.
fn play_model(s: GuiderSettings) -> GuiderSettings {
    use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
    use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashModel;
    use ferrosky_guide_engine::guiding::settings::{AlgorithmSettings, BacklashSettings};

    GuiderSettings {
        dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        backlash: BacklashSettings {
            enabled: true,
            pulse_ms: 900,
            model: BacklashModel::PlayModel,
            ..BacklashSettings::default()
        },
        ..s
    }
}

/// The `DecPlayProbe` events as (time, measured, message).
fn play_probes(h: &Harness) -> Vec<(Time, bool, String)> {
    h.events()
        .into_iter()
        .filter_map(|e| match e {
            GuiderEvent::DecPlayProbe {
                t,
                measured,
                message,
            } => Some((t, measured, message)),
            _ => None,
        })
        .collect()
}

/// The play model's measurement after the flip finds North pulses moving the star South (a wrong
/// Dec-flip setting): it inverts Dec, saves the setting and measures again before guiding.
#[tokio::test]
async fn play_probe_after_the_flip_inverts_a_wrong_dec_flip_setting() {
    let h = harness(
        good_mount_with(|m| {
            m.dec_guide_reversed_on_west_pier = false;
            m.dec_drift_arcsec_per_min = 3.0;
            m.dec_backlash_arcsec = 3.0;
        }),
        Some(&play_model),
    );
    let second = flip_after_first_settle(&h, |_| {});

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    for (t, _, message) in play_probes(&h) {
        println!("{:.0}s {message}", h.seconds(t));
    }

    assert!(take(&second).get().await.success);
    let probes = play_probes(&h);
    assert_eq!(probes.len(), 2);
    assert!(probes[0].2.contains("North pulses moved the star South"));
    assert!(probes[0].2.contains("Dec inverted"));
    assert!(
        probes[1].1,
        "the second measurement finds the play with the inverted Dec"
    );
    assert_eq!(alerts_of(&h, GuideErrorCode::DecFlipCorrected).len(), 1);
    assert_eq!(
        count(&h, "CalibrationComplete"),
        1,
        "the flipped calibration is kept"
    );
    assert!(h.guider.settings().dec_flip_required);
    no_critical(&h);
    in_range(
        h.sim
            .true_pointing_error(h.clock.elapsed().as_secs_f64())
            .dec,
        -5.0,
        5.0,
        "Dec is guided after the flip",
    );
}

/// Without the post-flip self-check the play model's measurement does not invert Dec on its own:
/// it calibrates again instead of guiding with a calibration that pushes Dec away.
#[tokio::test]
async fn play_probe_calibrates_again_when_dec_moves_the_wrong_way_and_may_not_be_inverted() {
    let h = harness(
        good_mount_with(|m| {
            m.dec_guide_reversed_on_west_pier = false;
            m.dec_drift_arcsec_per_min = 3.0;
            m.dec_backlash_arcsec = 3.0;
        }),
        Some(&|s| GuiderSettings {
            verify_dec_after_flip: false,
            ..play_model(s)
        }),
    );
    let second = flip_after_first_settle(&h, |_| {});

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    assert!(take(&second).get().await.success);
    assert_eq!(
        play_probes(&h)
            .iter()
            .filter(|p| p.2.contains("calibrating again"))
            .count(),
        1
    );
    assert!(!alerts_of(&h, GuideErrorCode::CalibrationInvalidated).is_empty());
    assert!(alerts_of(&h, GuideErrorCode::DecFlipCorrected).is_empty());
    assert_eq!(count(&h, "CalibrationComplete"), 2);
    no_critical(&h);
}

/// A runaway on the pulse duty alone shortly after a flip, with the right Dec-flip setting and a
/// small error, stops guiding but does not invert Dec.
#[tokio::test]
async fn pulse_duty_runaway_after_a_flip_does_not_invert_dec() {
    let h = harness(good_mount_with(|m| m.dec_drift_arcsec_per_min = 30.0), None);
    let _second = flip_after_first_settle(&h, |g| {
        let mut s = g.settings();
        s.safety.max_pulse_duty = 0.03;
        g.update_settings(s);
    });

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert_eq!(last_error_code(&h), GuideErrorCode::RunawayDetected);
    assert_eq!(
        details_of(&h, GuideErrorCode::RunawayDetected),
        vec!["Dec axis".to_owned()]
    );
    assert!(alerts_of(&h, GuideErrorCode::DecFlipCorrected).is_empty());
    assert!(
        !h.guider.settings().dec_flip_required,
        "the setting was right"
    );
}

/// The play differs by pier side. When the measurement after the flip cannot find the play, what
/// was learned on the other side is forgotten rather than kept.
#[tokio::test]
async fn play_learned_on_the_other_pier_side_is_forgotten_when_the_probe_fails() {
    let h = harness(
        good_mount_with(|m| {
            m.dec_drift_arcsec_per_min = 3.0;
            m.dec_backlash_arcsec = 3.0;
        }),
        Some(&play_model),
    );
    let sim = h.sim.clone();
    let second = flip_after_first_settle(&h, move |_| {
        // longer than the probe's North pulses up to its largest play: it gives up
        sim.mount.stop_responding_for(Duration::from_mins(3));
    });

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    for (t, _, message) in play_probes(&h) {
        println!("{:.0}s {message}", h.seconds(t));
    }

    assert!(is_set(&second));
    let probes = play_probes(&h);
    assert_eq!(probes.len(), 1);
    assert!(!probes[0].1);
    assert!(probes[0].2.contains("did not follow"));
    assert!(probes[0].2.contains("forgotten"));
}

/// An off-axis guider behind the rotator: the rotator turns the guide camera between two starts,
/// and the kept calibration is turned by the rotator's move without a new calibration.
async fn rotator_turns_the_calibration_with_the_guide_camera(
    turns: RotatorGuideCamera,
    camera_sense: f64,
) {
    let cfg = move |s: GuiderSettings| GuiderSettings {
        rotator_turns_guide_camera: turns,
        ..s
    };
    let h = harness(SimulatorScenario::good_mount(), Some(&cfg));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let second = slot();
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let s2 = second.clone();
        h.set_on_event(move |e| {
            if settle_done(e) && !is_set(&s2) {
                g.stop_guiding();
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(camera_sense * 40.0);
                put(&s2, guide(&g, SETTLE, false));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert!(take(&second).get().await.success);
    assert_eq!(
        count(&h, "CalibrationComplete"),
        1,
        "the turned calibration is kept"
    );
    let turn = if turns == RotatorGuideCamera::Yes {
        "-40.0"
    } else {
        "+40.0"
    };
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec![format!(
            "Rotator moved from 10.0° to 50.0°: new guide star selected, calibration turned by {turn}°"
        )],
        "one rotation, one message"
    );
    assert_eq!(
        count(&h, "StarSelected"),
        2,
        "a new star after the rotation"
    );
    let cal = h.guider.calibration().unwrap();
    assert_eq!(cal.rotator_angle_deg, Some(50.0));
    in_range(
        calibration_error_deg(&h),
        -2.0,
        2.0,
        "the turned calibration fits the camera",
    );
    let updated = h.named("CalibrationUpdated");
    assert!(
        matches!(updated.last().unwrap(), GuiderEvent::CalibrationUpdated { calibration, .. } if *calibration == cal),
        "the host stores the turned calibration"
    );
    no_critical(&h);
    let error = h.sim.true_pointing_error(h.clock.elapsed_seconds());
    in_range(
        error.ra,
        -5.0,
        5.0,
        "RA is guided with the turned calibration",
    );
    in_range(
        error.dec,
        -5.0,
        5.0,
        "Dec is guided with the turned calibration",
    );
}

#[tokio::test]
async fn rotator_turns_the_calibration_with_the_guide_camera_yes() {
    rotator_turns_the_calibration_with_the_guide_camera(RotatorGuideCamera::Yes, -1.0).await;
}

#[tokio::test]
async fn rotator_turns_the_calibration_with_the_guide_camera_reversed() {
    rotator_turns_the_calibration_with_the_guide_camera(RotatorGuideCamera::Reversed, 1.0).await;
}

/// A calibration made without a rotator angle takes the current angle. With Yes the user is
/// warned once, since a turn of the guide camera since that calibration is not known.
#[tokio::test]
async fn calibration_without_rotator_angle_warns_once_when_the_rotator_turns_the_guide_camera() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(None);
    let last = slot();
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let last = last.clone();
        let mut starts = 0;
        h.set_on_event(move |e| {
            if starts < 3 && settle_done(e) {
                starts += 1;
                g.stop_guiding();
                sim.mount.set_rotator_angle_deg(Some(30.0));
                put(&last, guide(&g, SETTLE, false));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    assert!(take(&last).get().await.success);
    assert_eq!(
        count(&h, "CalibrationComplete"),
        1,
        "the calibration is kept"
    );
    let unknown = details_of(&h, GuideErrorCode::CalibrationRotatorUnknown);
    assert_eq!(unknown.len(), 1);
    assert!(unknown[0].contains("Calibrate again if the guide camera was turned"));
    assert_eq!(
        h.guider.calibration().unwrap().rotator_angle_deg,
        Some(30.0)
    );
}

/// A rotator between the off-axis guider and the imaging camera turns only the imaging camera:
/// with the default setting the calibration keeps its angles and only follows the rotator's
/// angle.
#[tokio::test]
async fn rotator_that_does_not_turn_the_guide_camera_leaves_the_calibration_as_it_is() {
    let h = harness(SimulatorScenario::good_mount(), None);
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let second = slot();
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let s2 = second.clone();
        h.set_on_event(move |e| {
            if settle_done(e) && !is_set(&s2) {
                g.stop_guiding();
                sim.mount.set_rotator_angle_deg(Some(50.0));
                put(&s2, guide(&g, SETTLE, false));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert_eq!(
        h.guider.settings().rotator_turns_guide_camera,
        RotatorGuideCamera::No,
        "the default"
    );
    assert!(take(&second).get().await.success);
    assert_eq!(count(&h, "CalibrationComplete"), 1);
    assert!(alerts_of(&h, GuideErrorCode::RotatorTurnedGuideCamera).is_empty());
    assert_eq!(
        h.guider.calibration().unwrap().rotator_angle_deg,
        Some(50.0)
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
    no_critical(&h);
}

/// The rotator turns the guide camera during a pause that is resumed at once: resuming starts
/// again with a new star.
#[tokio::test]
async fn rotator_move_while_paused_turns_the_calibration_on_resume() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let moved = Arc::new(AtomicBool::new(false));
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let moved = moved.clone();
        h.set_on_event(move |e| {
            if !moved.load(Ordering::SeqCst) && settle_done(e) {
                moved.store(true, Ordering::SeqCst);
                g.pause(false);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
                g.resume();
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    assert!(moved.load(Ordering::SeqCst));
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec!["Rotator moved from 10.0° to 50.0°: new guide star selected, calibration turned by -40.0°".to_owned()]
    );
    let starts = start_times(&h);
    assert_eq!(starts.len(), 2, "resuming starts again with a new star");
    assert_eq!(count(&h, "StarSelected"), 2);
    assert!(
        guide_steps_after(&h, starts[1]) > 20,
        "guiding goes on with the new star"
    );
    assert_eq!(
        h.guider.calibration().unwrap().rotator_angle_deg,
        Some(50.0)
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
    no_critical(&h);
}

/// The rotator turns the guide camera while guiding runs: guiding stops while it turns, then
/// starts again with a new star and the turned calibration once the rotator has stopped.
#[tokio::test]
async fn rotator_turning_while_guiding_restarts_guiding_with_a_new_star_once_it_stopped() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let turned_at: Arc<Mutex<Option<f64>>> = sh(None);
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let (ta, sa) = (turned_at.clone(), stopped_at.clone());
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut ta = ta.lock().unwrap();
            let mut sa = sa.lock().unwrap();
            if ta.is_none() && settle_done(e) {
                *ta = Some(t);
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
            } else if let Some(at) = *ta
                && sa.is_none()
                && t > at + 20.0
            {
                *sa = Some(t);
                sim.mount.set_rotator_moving(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let stopped = stopped_at.lock().unwrap().unwrap();
    let turned = turned_at.lock().unwrap().unwrap();
    let starts = start_times(&h);
    assert_eq!(starts.len(), 2);
    assert!(
        h.seconds(starts[1]) > stopped,
        "guiding waits until the rotator has stopped"
    );
    assert!(
        !h.steps()
            .iter()
            .any(|g| h.seconds(g.t) > turned + 3.0 && h.seconds(g.t) < stopped),
        "no corrections while the rotator turns"
    );
    assert!(
        times(&h, "StarSelected").iter().any(|t| *t > stopped),
        "a new star after the rotation"
    );
    assert_eq!(count(&h, "CalibrationComplete"), 1);
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec![
            "Guiding stopped while the rotator turns; it starts again once the rotator has stopped".to_owned(),
            "Rotator moved from 10.0° to 50.0°: new guide star selected, calibration turned by -40.0°".to_owned(),
        ]
    );
    assert!(
        guide_steps_after(&h, starts[1]) > 20,
        "guiding goes on with the new star"
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
    no_critical(&h);
    let error = h.sim.true_pointing_error(h.clock.elapsed_seconds());
    in_range(error.ra, -5.0, 5.0, "RA error");
    in_range(error.dec, -5.0, 5.0, "Dec error");
}

/// A rotator readout that jumps by more than the tolerance for one frame and comes back does not
/// stop guiding.
#[tokio::test]
async fn rotator_readout_jumping_for_one_frame_does_not_stop_guiding() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let settled_at: Arc<Mutex<Option<Time>>> = sh(None);
    let steps = Arc::new(AtomicI32::new(0));
    {
        let sim = h.sim.clone();
        let (sa, steps) = (settled_at.clone(), steps.clone());
        h.set_on_event(move |e| {
            let mut sa = sa.lock().unwrap();
            if sa.is_none() && settle_done(e) {
                *sa = Some(e.timestamp());
            } else if sa.is_some() && matches!(e, GuiderEvent::GuideStep(_)) {
                // the next frame reads the jump, the one after it the old angle again; twice
                let n = steps.fetch_add(1, Ordering::SeqCst) + 1;
                sim.mount
                    .set_rotator_angle_deg(Some(if n == 1 || n == 10 { 10.1 } else { 10.0 }));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let steps = steps.load(Ordering::SeqCst);
    assert!(steps > 20);
    assert_eq!(
        count(&h, "StartGuiding"),
        1,
        "the jumps did not restart guiding"
    );
    assert!(alerts_of(&h, GuideErrorCode::RotatorTurnedGuideCamera).is_empty());
    assert_eq!(
        guide_steps_after(&h, settled_at.lock().unwrap().unwrap()),
        usize::try_from(steps).unwrap()
    );
}

/// A rotator whose angle keeps changing without its driver reporting moving holds the start back
/// for two minutes. Then guiding runs while the angle creeps, without a restart at every frame,
/// and once the angle holds it starts once more with a new star and the turned calibration.
#[tokio::test]
async fn rotator_that_keeps_creeping_restarts_guiding_once_after_it_holds() {
    const CREEP_DEG_PER_SEC: f64 = 0.005;
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    h.sim.mount.set_rotator_turning(true);
    let held_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let ha = held_at.clone();
        let mut last: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            if last.is_none() && matches!(e, GuiderEvent::CalibrationComplete { .. }) {
                last = Some(t);
            }

            let mut ha = ha.lock().unwrap();
            let Some(l) = last else {
                return;
            };
            if ha.is_some() || t <= l {
                return;
            }

            let turn = CREEP_DEG_PER_SEC * (t - l);
            last = Some(t);
            let angle = sim.mount.rotator_angle_deg().unwrap();
            sim.mount.set_rotator_angle_deg(Some(angle + turn));
            sim.camera.rotate_camera(-turn);
            if t > 360.0 {
                *ha = Some(t);
                sim.mount.set_rotator_turning(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    let held = held_at.lock().unwrap().unwrap();
    let wait = Guider::ROTATOR_WAIT_LIMIT.as_secs_f64();
    let start_cal = times(&h, "StartCalibration");
    assert_eq!(start_cal.len(), 1);
    in_range(start_cal[0], wait, wait + 15.0, "calibration start");
    let selected = times(&h, "StarSelected");
    assert_eq!(
        selected.iter().filter(|t| **t < held).count(),
        1,
        "no restart while it creeps"
    );
    assert_eq!(
        selected.iter().filter(|t| **t > held).count(),
        1,
        "one restart once it holds"
    );
    let details = details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera);
    assert_eq!(details.len(), 3, "{details:?}");
    assert!(details.iter().any(|d| d.contains("starts anyway")));
    assert!(
        details
            .iter()
            .any(|d| d.contains("new guide star selected, calibration turned by"))
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
    no_critical(&h);
}

/// A start while the rotator still turns waits for it, then selects a new star.
#[tokio::test]
async fn start_while_the_rotator_turns_waits_until_it_stopped() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let second = slot();
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let (s2, sa) = (second.clone(), stopped_at.clone());
        let mut requested_at: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut sa = sa.lock().unwrap();
            if !is_set(&s2) && settle_done(e) {
                g.stop_guiding();
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
                requested_at = Some(t);
                put(&s2, guide(&g, SETTLE, false));
            } else if let Some(at) = requested_at
                && sa.is_none()
                && t > at + 15.0
            {
                *sa = Some(t);
                sim.mount.set_rotator_moving(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert!(take(&second).get().await.success);
    let stopped = stopped_at.lock().unwrap().unwrap();
    assert!(*times(&h, "StartGuiding").last().unwrap() > stopped);
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec![
            "Waiting for the rotator to stop before guiding starts".to_owned(),
            "Rotator moved from 10.0° to 50.0°: new guide star selected, calibration turned by -40.0°".to_owned(),
        ]
    );
    assert_eq!(count(&h, "CalibrationComplete"), 1);
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// A rotator that never reports having stopped holds guiding back only for
/// [`Guider::ROTATOR_WAIT_LIMIT`].
#[tokio::test]
async fn rotator_that_keeps_reporting_moving_holds_the_start_back_for_two_minutes_only() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    h.sim.mount.set_rotator_moving(true);

    let mut start = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert!(start.get().await.success);
    let wait = Guider::ROTATOR_WAIT_LIMIT.as_secs_f64();
    let start_cal = times(&h, "StartCalibration");
    assert_eq!(start_cal.len(), 1);
    in_range(start_cal[0], wait, wait + 15.0, "calibration start");
    assert!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera)
            .iter()
            .any(|d| d.contains("starts anyway"))
    );
}

/// A driver stuck at moving holds back only the first start.
#[tokio::test]
async fn rotator_stuck_at_moving_holds_back_only_the_first_start() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    h.sim.mount.set_rotator_moving(true);
    let second = slot();
    let second_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let g = h.guider.clone();
        let epoch = h.clock.epoch();
        let (s2, sa) = (second.clone(), second_at.clone());
        h.set_on_event(move |e| {
            if !is_set(&s2) && settle_done(e) {
                g.stop_guiding();
                *sa.lock().unwrap() = Some(seconds_since(epoch, e.timestamp()));
                put(&s2, guide(&g, SETTLE, false));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert!(take(&second).get().await.success);
    let starts = times(&h, "StartGuiding");
    assert_eq!(starts.len(), 2);
    assert!(
        starts[1] < second_at.lock().unwrap().unwrap() + 15.0,
        "the first wait gave up on the driver's moving state"
    );
    let details = details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera);
    assert_eq!(details.len(), 2);
    assert!(
        details.iter().any(|d| d.contains("starts anyway")),
        "one wait, which gave up"
    );
}

/// With the default setting a rotator turns only the imaging camera: guiding goes on while it
/// moves.
#[tokio::test]
async fn rotator_that_does_not_turn_the_guide_camera_does_not_interrupt_guiding() {
    let h = harness(SimulatorScenario::good_mount(), None);
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let turned_at: Arc<Mutex<Option<Time>>> = sh(None);
    {
        let sim = h.sim.clone();
        let ta = turned_at.clone();
        h.set_on_event(move |e| {
            let mut ta = ta.lock().unwrap();
            if ta.is_none() && settle_done(e) {
                *ta = Some(e.timestamp());
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(5)).await;

    let turned = turned_at.lock().unwrap().unwrap();
    assert_eq!(count(&h, "StartGuiding"), 1);
    assert!(alerts_of(&h, GuideErrorCode::RotatorTurnedGuideCamera).is_empty());
    assert!(
        guide_steps_after(&h, turned) > 20,
        "guiding goes on while the rotator moves"
    );
}

/// A user pause with frames coming in: a rotation during it changes nothing until Resume, which
/// then starts again with a new star.
#[tokio::test]
async fn rotator_move_during_a_user_pause_waits_for_resume() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let resumed_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let ra = resumed_at.clone();
        let mut paused_at: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut ra = ra.lock().unwrap();
            if paused_at.is_none() && settle_done(e) {
                paused_at = Some(t);
                g.pause(false);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
            } else if let Some(at) = paused_at
                && ra.is_none()
                && t > at + 30.0
            {
                *ra = Some(t);
                g.resume();
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let resumed = resumed_at.lock().unwrap().unwrap();
    let starts = times(&h, "StartGuiding");
    assert_eq!(starts.len(), 2);
    assert!(starts[1] > resumed, "nothing happens while paused");
    assert_eq!(
        alerts_of(&h, GuideErrorCode::RotatorTurnedGuideCamera).len(),
        1
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// NINA's slew and rotate: the rotator turns while guiding is paused for a short slew; when the
/// slew ends, guiding starts again with a new star instead of resuming on the old one.
#[tokio::test]
async fn rotator_move_during_a_slew_pause_starts_again_when_the_slew_ends() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    {
        let sim = h.sim.clone();
        let slewed = AtomicBool::new(false);
        h.set_on_event(move |e| {
            if settle_done(e) && !slewed.swap(true, Ordering::SeqCst) {
                sim.mount.start_slew(
                    SkyOffset {
                        ra: 30.0,
                        dec: 20.0,
                    },
                    Duration::from_secs(10),
                );
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    assert!(count(&h, "Paused") > 0);
    let starts = start_times(&h);
    assert_eq!(starts.len(), 2);
    let details = details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera);
    assert_eq!(details.len(), 1);
    assert!(details[0].contains("new guide star selected, calibration turned by -40.0°"));
    assert!(guide_steps_after(&h, starts[1]) > 20);
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// The common part of the two tests of a dither interrupted by the rotator.
/// A callback of a guide step: the event and whether the dither completed.
type OnStep = Box<dyn FnMut(&GuiderEvent, bool) + Send>;

fn dither_then_rotate(
    h: &Harness,
    on_step: Option<OnStep>,
) -> (Slot<SettleResult>, Arc<Mutex<Option<f64>>>, Arc<AtomicI32>) {
    let dither_slot = slot();
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    let starts = Arc::new(AtomicI32::new(0));
    let g = h.guider.clone();
    let sim = h.sim.clone();
    let epoch = h.clock.epoch();
    let (ds, sa, st) = (dither_slot.clone(), stopped_at.clone(), starts.clone());
    let mut turned_at: Option<f64> = None;
    let mut on_step = on_step;
    h.set_on_event(move |e| {
        let t = seconds_since(epoch, e.timestamp());
        if matches!(e, GuiderEvent::StartGuiding { .. }) {
            st.fetch_add(1, Ordering::SeqCst);
        } else if !is_set(&ds) && settle_done(e) {
            put(&ds, dither(&g, 3.0, SETTLE));
            turned_at = Some(t);
            sim.mount.set_rotator_moving(true);
            sim.mount.set_rotator_angle_deg(Some(50.0));
            sim.camera.rotate_camera(-40.0);
        } else if let Some(at) = turned_at
            && sim.mount.rotator_moving()
            && t > at + 15.0
        {
            let mut sa = sa.lock().unwrap();
            if sa.is_none() {
                *sa = Some(t);
            }
            sim.mount.set_rotator_moving(false);
        } else if let Some(f) = on_step.as_mut()
            && st.load(Ordering::SeqCst) == 2
            && matches!(e, GuiderEvent::GuideStep(_))
        {
            let done = ds
                .lock()
                .unwrap()
                .as_mut()
                .is_some_and(Pending::is_completed);
            f(e, done);
        }
    });
    (dither_slot, stopped_at, starts)
}

/// A dither whose settle the rotator interrupts completes once guiding has settled on the new
/// star.
#[tokio::test]
async fn dither_interrupted_by_the_rotator_settles_on_the_new_star() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let (dither_slot, stopped_at, _) = dither_then_rotate(&h, None);

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let mut d = take(&dither_slot);
    assert!(
        d.is_completed(),
        "the dither waits for the settle on the new star, not forever"
    );
    assert!(d.get().await.success);
    let stopped = stopped_at.lock().unwrap().unwrap();
    assert!(*times(&h, "SettleDone").last().unwrap() > stopped);
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// A dither whose settle the rotator interrupts settles again on the new star, still with both
/// Dec directions.
#[tokio::test]
async fn dither_interrupted_by_the_rotator_guides_dec_both_ways_while_settling_again() {
    let cfg = |s: GuiderSettings| GuiderSettings {
        rotator_turns_guide_camera: RotatorGuideCamera::Yes,
        dec_guide_mode: DecGuideMode::South,
        ..s
    };
    let h = harness(SimulatorScenario::good_mount(), Some(&cfg));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let settling_modes: Arc<Mutex<Vec<DecGuideMode>>> = sh(Vec::new());
    let modes_after: Arc<Mutex<Vec<DecGuideMode>>> = sh(Vec::new());
    let g = h.guider.clone();
    let (sm, ma) = (settling_modes.clone(), modes_after.clone());
    let (dither_slot, _, starts) = dither_then_rotate(
        &h,
        Some(Box::new(move |_, done| {
            let mode = g.dec_guide_mode_now();
            if done {
                ma.lock().unwrap().push(mode);
            } else {
                sm.lock().unwrap().push(mode);
            }
        })),
    );

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert!(take(&dither_slot).get().await.success);
    let settling = settling_modes.lock().unwrap().clone();
    let after = modes_after.lock().unwrap().clone();
    assert!(
        !settling.is_empty() && settling.iter().all(|m| *m == DecGuideMode::Auto),
        "{settling:?}"
    );
    assert!(
        !after.is_empty() && after.iter().all(|m| *m == DecGuideMode::South),
        "{after:?}"
    );
}

/// The rotator turns during a calibration that was asked for: guiding starts again with a new
/// star and makes that calibration, instead of guiding with the old one turned.
#[tokio::test]
async fn rotator_move_during_a_forced_calibration_calibrates_again() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let forced = slot();
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let (fs, sa) = (forced.clone(), stopped_at.clone());
        let mut turned_at: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut sa = sa.lock().unwrap();
            if !is_set(&fs) && settle_done(e) {
                put(&fs, guide(&g, SETTLE, true));
            } else if is_set(&fs)
                && turned_at.is_none()
                && matches!(e, GuiderEvent::Calibrating(c) if c.step >= 3)
            {
                turned_at = Some(t);
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
            } else if let Some(at) = turned_at
                && sa.is_none()
                && t > at + 15.0
            {
                *sa = Some(t);
                sim.mount.set_rotator_moving(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(12)).await;

    assert!(take(&forced).get().await.success);
    let completed = times(&h, "CalibrationComplete");
    assert_eq!(
        completed.len(),
        2,
        "the first calibration and the one that was asked for"
    );
    assert!(completed[1] > stopped_at.lock().unwrap().unwrap());
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec![
            "Guiding stopped while the rotator turns; it starts again once the rotator has stopped"
                .to_owned(),
            "Rotator moved from 10.0° to 50.0°: new guide star selected".to_owned(),
        ]
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// Without a kept calibration a rotation selects a new star, and the message says only that.
#[tokio::test]
async fn rotation_without_a_kept_calibration_reports_the_new_star_only() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    let second = slot();
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let s2 = second.clone();
        h.set_on_event(move |e| {
            if !is_set(&s2) && settle_done(e) {
                g.stop_guiding();
                g.clear_calibration();
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
                put(&s2, guide(&g, SETTLE, false));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    assert!(take(&second).get().await.success);
    assert_eq!(count(&h, "CalibrationComplete"), 2);
    assert_eq!(
        details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera),
        vec!["Rotator moved from 10.0° to 50.0°: new guide star selected".to_owned()]
    );
}

/// The star was lost before the rotator reported moving, and the rotator's angle was not known at
/// the selection: guiding still starts again after the rotator stopped, with a new star.
#[tokio::test]
async fn restart_for_the_rotator_selects_a_star_when_the_old_one_is_lost() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let sa = stopped_at.clone();
        let mut lost_at: Option<f64> = None;
        let mut turned_at: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut sa = sa.lock().unwrap();
            if lost_at.is_none() && settle_done(e) {
                lost_at = Some(t);
                sim.camera.rotate_camera(-40.0);
            } else if let Some(lost) = lost_at
                && turned_at.is_none()
                && matches!(e, GuiderEvent::StarLost(_))
                && t > lost + 2.0
            {
                turned_at = Some(t);
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
            } else if let Some(at) = turned_at
                && sa.is_none()
                && t > at + 15.0
            {
                *sa = Some(t);
                sim.mount.set_rotator_moving(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let stopped = stopped_at.lock().unwrap().unwrap();
    let starts = times(&h, "StartGuiding");
    assert_eq!(starts.len(), 2);
    assert!(starts[1] > stopped);
    assert!(times(&h, "StarSelected").iter().any(|t| *t > stopped));
}

/// After the wait gave up on a driver that keeps reporting moving, a real turn of the angle is
/// still waited for: one restart, no corrections while it turns.
#[tokio::test]
async fn rotator_stuck_at_moving_still_waits_for_a_real_turn() {
    let h = harness(SimulatorScenario::good_mount(), Some(&rotator_yes));
    h.sim.mount.set_rotator_angle_deg(Some(10.0));
    h.sim.mount.set_rotator_moving(true);
    let turned_at: Arc<Mutex<Option<f64>>> = sh(None);
    let stopped_at: Arc<Mutex<Option<f64>>> = sh(None);
    {
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let (ta, sa) = (turned_at.clone(), stopped_at.clone());
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            let mut ta = ta.lock().unwrap();
            let mut sa = sa.lock().unwrap();
            if ta.is_none() && settle_done(e) {
                *ta = Some(t);
                sim.mount.set_rotator_turning(true);
                sim.mount.set_rotator_angle_deg(Some(50.0));
                sim.camera.rotate_camera(-40.0);
            } else if let Some(at) = *ta
                && sa.is_none()
                && t > at + 15.0
            {
                *sa = Some(t);
                sim.mount.set_rotator_turning(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;

    let turned = turned_at.lock().unwrap().unwrap();
    let stopped = stopped_at.lock().unwrap().unwrap();
    let starts = times(&h, "StartGuiding");
    assert_eq!(starts.len(), 2, "one restart for the turn");
    assert!(starts[1] > stopped);
    assert!(
        !h.steps()
            .iter()
            .any(|g| h.seconds(g.t) > turned + 3.0 && h.seconds(g.t) < stopped),
        "no corrections while it turns"
    );
    let details = details_of(&h, GuideErrorCode::RotatorTurnedGuideCamera);
    assert_eq!(
        details
            .iter()
            .filter(|d| d.contains("turned by -40.0°"))
            .count(),
        1
    );
    in_range(calibration_error_deg(&h), -2.0, 2.0, "calibration error");
}

/// A rotation right after a meridian flip restarts guiding before the post-flip Dec self-check has
/// seen a frame. The restart resets the self-check, but the flip time survives it, so the first
/// Dec runaway still inverts a wrong Dec-flip setting instead of stopping guiding.
#[tokio::test]
async fn rotation_after_a_flip_keeps_the_flip_time_for_the_dec_runaway_check() {
    let h = harness(
        good_mount_with(|m| {
            m.dec_guide_reversed_on_west_pier = false;
            m.dec_drift_arcsec_per_min = 3.0;
        }),
        Some(&rotator_yes),
    );
    h.sim.mount.set_rotator_angle_deg(Some(0.0));
    let second = slot();
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let epoch = h.clock.epoch();
        let s2 = second.clone();
        let mut rotated = false;
        let mut turned_at: Option<f64> = None;
        let mut stopped_at: Option<f64> = None;
        h.set_on_event(move |e| {
            let t = seconds_since(epoch, e.timestamp());
            if !is_set(&s2) && settle_done(e) {
                g.stop_guiding();
                sim.mount.meridian_flip();
                put(&s2, guide(&g, SETTLE, false));
            } else if is_set(&s2) && !rotated && matches!(e, GuiderEvent::StartGuiding { .. }) {
                rotated = true;
                turned_at = Some(t);
                sim.mount.set_rotator_moving(true);
                sim.mount.set_rotator_angle_deg(Some(180.0));
                sim.camera.rotate_camera(-180.0);
            } else if let Some(at) = turned_at
                && stopped_at.is_none()
                && t > at + 15.0
            {
                stopped_at = Some(t);
                sim.mount.set_rotator_moving(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    assert!(take(&second).get().await.success);
    let starts = times(&h, "StartGuiding");
    assert_eq!(
        starts.len(),
        3,
        "the first start, the start after the flip, the restart"
    );
    let corrected = alerts_of(&h, GuideErrorCode::DecFlipCorrected);
    assert_eq!(corrected.len(), 1);
    assert!(
        h.seconds(corrected[0].t) > starts[2],
        "corrected in the restarted run"
    );
    assert!(h.guider.settings().dec_flip_required);
    no_critical(&h);
    in_range(
        h.sim.true_pointing_error(h.clock.elapsed_seconds()).dec,
        -5.0,
        5.0,
        "Dec error",
    );
}

#[tokio::test]
async fn emits_phd2_event_sequence_for_guide_start() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let mut names: Vec<&'static str> = Vec::new();
    for e in h.events() {
        let n = e.phd2_name();
        if matches!(
            n,
            "StarSelected"
                | "StartCalibration"
                | "CalibrationComplete"
                | "StartGuiding"
                | "SettleBegin"
                | "SettleDone"
        ) && !names.contains(&n)
        {
            names.push(n);
        }
    }
    assert_eq!(
        names,
        vec![
            "StarSelected",
            "StartCalibration",
            "CalibrationComplete",
            "StartGuiding",
            "SettleBegin",
            "SettleDone"
        ]
    );
    assert!(count(&h, "Calibrating") > 0);
    let step = h.steps().last().unwrap().clone();
    assert!(step.snr > 10.0);
    assert!(
        step.stars_used > 1,
        "multi-star guiding is active on a rich field"
    );
    assert!(step.stars.iter().any(|s| s.is_primary));
}

/// A writer the test reads back.
#[derive(Clone, Default)]
struct Text(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Text {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn writes_a_phd2_compatible_guide_log() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let text = Text::default();
    let log = Arc::new(GuidingLog::new(text.clone(), h.clock.clone(), None));
    log.enable_logging();
    let bridge = Arc::new(GuideLogBridge::new(
        log.clone(),
        h.sim.mount.clone(),
        Arc::new(|| GuideLogContext {
            camera_name: "Simulator".to_owned(),
            mount_name: "Simulated mount".to_owned(),
            sensor_width: 1936,
            sensor_height: 1216,
            pixel_size_um: 5.86,
            ..GuideLogContext::default()
        }),
    ));
    bridge.attach(&h.guider);
    {
        let g = h.guider.clone();
        let dithered = AtomicBool::new(false);
        h.set_on_event(move |e| {
            if settle_done(e) && !dithered.swap(true, Ordering::SeqCst) {
                let _ = dither(&g, 4.0, SETTLE);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;
    log.close();
    bridge.dispose();

    let text = String::from_utf8(text.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("Calibration Begins at"));
    assert!(text.contains("Calibration complete"));
    assert!(text.contains("Guiding Begins at"));
    assert!(text.contains(
        "Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance"
    ));
    assert!(text.contains("INFO: DITHER"));
    assert!(text.contains("INFO: SETTLING STATE CHANGE, Settling complete"));
    assert!(text.contains("Guiding Ends at"));
    let rows = text
        .split('\n')
        .filter(|l| {
            l.chars().next().is_some_and(|c| c.is_ascii_digit()) && l.contains(",\"Mount\",")
        })
        .count();
    assert!(rows > 100, "{rows} rows");
}

#[tokio::test]
async fn keeps_searching_after_the_lost_star_timeout_and_recovers() {
    let scenario =
        good_sky_with(|s| s.transparency = vec![TransparencyWindow::new(300.0, 420.0, 0.0, 2.0)]);
    let h = harness(scenario, None);
    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(12)).await;

    assert_eq!(
        alerts_of(&h, GuideErrorCode::StarReacquireTimeout).len(),
        1,
        "the timeout is reported once"
    );
    let reacquired = alerts_of(&h, GuideErrorCode::StarReacquired);
    assert!(!reacquired.is_empty());
    let reacquired = reacquired.last().unwrap().t;
    assert!(
        h.steps()
            .iter()
            .any(|s| s.t > reacquired && s.ra_duration + s.dec_duration > 0),
        "guiding resumed by itself"
    );
    assert_eq!(
        h.guider.state(),
        GuiderState::Stopped,
        "the run ended with the virtual-time cancellation, not with a failure"
    );
    let (guided, _) = h.true_rms(500.0);
    assert!(guided < 1.0, "{guided}");
}

#[tokio::test]
async fn forced_recalibration_while_guiding_restarts_and_completes() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let second = slot();
    {
        let g = h.guider.clone();
        let s2 = second.clone();
        h.set_on_event(move |e| {
            if settle_done(e) && !is_set(&s2) {
                put(&s2, guide(&g, SETTLE, true));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(15)).await;

    let mut second = take(&second);
    assert!(second.is_completed(), "a forced restart must not hang");
    assert!(second.get().await.success);
    assert_eq!(count(&h, "CalibrationComplete"), 2);
}

#[tokio::test]
async fn cancelled_start_never_calibrates_later_when_looping() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let cts = CancellationToken::new();
    {
        let g = h.guider.clone();
        let cts = cts.clone();
        h.set_on_event(move |e| {
            if matches!(e, GuiderEvent::StarSelected { .. }) && !cts.is_cancelled() {
                // host cancels the start and stops capture (as the plugin does), later the user
                // just loops
                cts.cancel();
                g.stop_guiding();
            }
        });
    }

    let start = h.guider.start_guiding(SETTLE, false, cts.clone());
    h.run_for(Duration::from_mins(2)).await;
    assert!(start.await.is_cancelled());

    // new loop without any guide request
    let looped = Arc::new(AtomicBool::new(false));
    {
        let looped = looped.clone();
        h.set_on_event(move |_| looped.store(true, Ordering::SeqCst));
    }
    h.run_for(Duration::from_mins(2)).await;
    assert!(looped.load(Ordering::SeqCst));
    assert_eq!(
        count(&h, "StartCalibration"),
        0,
        "nobody asked for guiding after the cancellation"
    );
}

#[tokio::test]
async fn lost_star_while_user_paused_starts_no_timeout() {
    let scenario =
        good_sky_with(|s| s.transparency = vec![TransparencyWindow::new(300.0, 500.0, 0.0, 2.0)]);
    let h = harness(scenario, None);
    {
        let g = h.guider.clone();
        let paused = AtomicBool::new(false);
        h.set_on_event(move |e| {
            if settle_done(e) && !paused.swap(true, Ordering::SeqCst) {
                g.pause(false);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(9)).await;

    assert!(alerts_of(&h, GuideErrorCode::StarReacquireTimeout).is_empty());
    assert_eq!(h.guider.state(), GuiderState::Stopped);
    let paused = h.named("Paused")[0].timestamp();
    assert!(
        h.steps()
            .iter()
            .filter(|s| s.t > paused)
            .all(|s| s.ra_duration + s.dec_duration == 0),
        "no corrections while paused"
    );
}

#[tokio::test]
async fn user_pause_survives_a_short_slew() {
    let h = harness(SimulatorScenario::good_mount(), None);
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let mut phase = 0;
        h.set_on_event(move |e| {
            if phase == 0 && settle_done(e) {
                phase = 1;
                g.pause(false);
            } else if phase == 1 && matches!(e, GuiderEvent::Paused { .. }) {
                phase = 2;
                sim.mount
                    .start_slew(SkyOffset { ra: 0.0, dec: 0.0 }, Duration::from_secs(8));
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    assert_eq!(
        count(&h, "Resumed"),
        0,
        "the user's pause must not be lifted by the mount watcher"
    );
    let paused = h.named("Paused")[0].timestamp();
    assert!(
        h.steps()
            .iter()
            .filter(|s| s.t > paused)
            .all(|s| s.ra_duration + s.dec_duration == 0)
    );
}

#[tokio::test]
async fn logs_a_recenter_pulse_as_sent() {
    // a recenter pulse is clamped to the max pulse after the corrector computed it: the step
    // reports what went out
    let cfg = |s: GuiderSettings| GuiderSettings {
        max_ra_duration_ms: 300,
        max_dec_duration_ms: 300,
        ..s
    };
    let h = harness(SimulatorScenario::good_mount(), Some(&cfg));
    {
        let g = h.guider.clone();
        let dithered = AtomicBool::new(false);
        h.set_on_event(move |e| {
            if settle_done(e) && !dithered.swap(true, Ordering::SeqCst) {
                let _ = dither(&g, 12.0, SETTLE);
            }
        });
    }

    let _ = h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let recenter: Vec<_> = h
        .steps()
        .into_iter()
        .filter(|s| s.is_recenter_move)
        .collect();
    assert!(!recenter.is_empty());
    assert!(
        recenter
            .iter()
            .all(|s| s.ra_duration <= 300 && s.dec_duration <= 300)
    );
    assert!(
        recenter
            .iter()
            .any(|s| s.ra_duration == 300 || s.dec_duration == 300),
        "the 12 px dither needs more than one max pulse"
    );
}

#[tokio::test]
async fn guides_on_a_star_selected_by_hand() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let chosen: Arc<Mutex<Option<(f64, f64)>>> = sh(None);
    let select: Slot<StarSelectionResult> = slot();
    let while_guiding: Slot<StarSelectionResult> = slot();
    let guide_slot: Slot<SettleResult> = slot();
    let selection_frame_stars: Arc<Mutex<Option<Vec<ferrosky_guide_engine::guiding::StarInfo>>>> =
        sh(None);
    {
        let g = h.guider.clone();
        let sim = h.sim.clone();
        let (ch, sel, wg, gs, sfs) = (
            chosen.clone(),
            select.clone(),
            while_guiding.clone(),
            guide_slot.clone(),
            selection_frame_stars.clone(),
        );
        h.set_on_event(move |e| {
            if matches!(e, GuiderEvent::LoopingExposures { .. })
                && !is_set(&sel)
                && let Some(truth) = sim.camera.last_frame_truth()
            {
                // not the star auto-selection would take: the third brightest, away from the
                // edges; tapped 3 px off
                let mut stars: Vec<_> = truth
                    .stars
                    .iter()
                    .filter(|s| {
                        s.in_frame && s.x > 200.0 && s.x < 1736.0 && s.y > 200.0 && s.y < 1016.0
                    })
                    .copied()
                    .collect();
                stars.sort_by(|a, b| a.magnitude.total_cmp(&b.magnitude));
                let c = &stars[2];
                *ch.lock().unwrap() = Some((c.x, c.y));
                put(
                    &sel,
                    Pending::new(g.select_star(
                        GuidePoint::new(c.x + 3.0, c.y - 2.0),
                        CancellationToken::new(),
                    )),
                );
            } else if matches!(e, GuiderEvent::StarSelected { .. }) && !is_set(&gs) {
                put(&gs, guide(&g, SETTLE, false));
            } else if let GuiderEvent::FrameReady { stars, .. } = e
                && is_set(&gs)
                && sfs.lock().unwrap().is_none()
            {
                *sfs.lock().unwrap() = Some(stars.clone());
            } else if matches!(e, GuiderEvent::GuideStep(_)) && !is_set(&wg) {
                let (x, y) = ch.lock().unwrap().unwrap();
                put(
                    &wg,
                    Pending::new(g.select_star(GuidePoint::new(x, y), CancellationToken::new())),
                );
            }
        });
    }

    h.run_for(Duration::from_mins(8)).await;

    let selected = take(&select).get().await;
    let (cx, cy) = chosen.lock().unwrap().unwrap();
    assert!(selected.success());
    assert_approx(selected.primary.position.x, cx, 1.5);
    assert_approx(selected.primary.position.y, cy, 1.5);
    assert!(selected.secondary_stars > 2);
    let frame_stars = selection_frame_stars.lock().unwrap().clone().unwrap();
    assert_eq!(
        frame_stars.len(),
        usize::try_from(selected.secondary_stars + 1).unwrap(),
        "the frame the star was chosen on shows the new stars"
    );
    let primary: Vec<_> = frame_stars.iter().filter(|s| s.is_primary).collect();
    assert_eq!(primary.len(), 1);
    assert_approx(primary[0].x, selected.primary.position.x, 0.01);
    assert!(take(&guide_slot).get().await.success);
    assert_eq!(
        take(&while_guiding).get().await.error,
        StarSelectionError::Busy
    );
    assert_eq!(
        count(&h, "StarSelected"),
        1,
        "no automatic selection replaced it"
    );
    let GuiderEvent::LockPositionSet { x, y, .. } = h.named("LockPositionSet")[0] else {
        unreachable!()
    };
    assert_approx(x, cx, 1.5);
    assert_approx(y, cy, 1.5);
    assert!(
        h.steps().iter().any(|s| s.time > 120.0 && s.stars_used > 1),
        "multi-star guiding on the chosen star"
    );
    assert!(alerts_of(&h, GuideErrorCode::SecondaryStarsRefreshed).is_empty());
    no_critical(&h);
}

#[tokio::test]
async fn selecting_a_star_needs_looping_exposures() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let r = h
        .guider
        .select_star(GuidePoint::new(500.0, 500.0), CancellationToken::new())
        .await;
    assert_eq!(r.error, StarSelectionError::NotLooping);
}

#[tokio::test]
async fn finds_the_secondary_stars_again_when_they_stay_lost() {
    // what a guide star changing to a neighbour does to the secondaries: the guide star stays,
    // the stars around it change (set A disappears, set B appears)
    const SWAP_SEC: f64 = 600.0;
    let mut stars = vec![SimStar::new(0.0, 0.0, 9.5)];
    let set_a = [
        SimStar::new(-300.0, 200.0, 10.0),
        SimStar::new(250.0, -150.0, 10.2),
        SimStar::new(400.0, 250.0, 10.4),
        SimStar::new(-450.0, -200.0, 10.6),
        SimStar::new(100.0, 300.0, 10.8),
    ];
    let set_b = [
        SimStar::new(-200.0, -300.0, 10.0),
        SimStar::new(350.0, 100.0, 10.2),
        SimStar::new(-500.0, 100.0, 10.4),
        SimStar::new(200.0, 350.0, 10.6),
        SimStar::new(-150.0, 380.0, 10.8),
    ];
    stars.extend(set_a);
    stars.extend(set_b);
    let n = i32::try_from(set_a.len()).unwrap();
    let mut occlusions: Vec<StarOcclusion> = (1..=n)
        .map(|i| StarOcclusion::new(SWAP_SEC, 1e6, Some(i)))
        .collect();
    occlusions.extend((1 + n..=2 * n).map(|i| StarOcclusion::new(0.0, SWAP_SEC, Some(i))));
    let scenario = good_sky_with(|s| {
        s.stars = Some(stars);
        s.occlusions = occlusions;
    });
    let h = harness(scenario, None);
    let guide_slot = slot();
    {
        let g = h.guider.clone();
        let gs = guide_slot.clone();
        h.set_on_event(move |e| {
            // the automatic selection takes the brightest star, the one that stays
            if matches!(e, GuiderEvent::LoopingExposures { .. }) && !is_set(&gs) {
                put(&gs, guide(&g, SETTLE, false));
            }
        });
    }

    h.run_for(Duration::from_mins(20)).await;

    assert!(take(&guide_slot).get().await.success);
    let refreshed = alerts_of(&h, GuideErrorCode::SecondaryStarsRefreshed);
    assert_eq!(refreshed.len(), 1);
    let refresh_sec = h.seconds(refreshed[0].t);
    in_range(
        refresh_sec,
        SWAP_SEC + 50.0,
        SWAP_SEC + 120.0,
        "after 30 frames of 2 s with every secondary lost",
    );
    assert_eq!(
        refreshed[0].detail.as_deref(),
        Some("5 secondary stars (before: 5)")
    );

    let steps: Vec<_> = h.steps().into_iter().filter(|s| !s.is_settling).collect();
    let multi_star_share = |from: f64, to: f64| {
        let window: Vec<_> = steps
            .iter()
            .filter(|s| h.seconds(s.t) > from && h.seconds(s.t) < to)
            .collect();
        assert!(!window.is_empty());
        window.iter().filter(|s| s.stars_used > 1).count() as f64 / window.len() as f64
    };

    let before = multi_star_share(SWAP_SEC - 200.0, SWAP_SEC);
    let lost = multi_star_share(SWAP_SEC + 10.0, SWAP_SEC + 50.0);
    let after = multi_star_share(refresh_sec + 60.0, f64::MAX);
    println!(
        "multi-star frames: {:.0} % before the swap, {:.0} % with set A lost, {:.0} % after the refresh",
        before * 100.0,
        lost * 100.0,
        after * 100.0
    );
    assert!(before > 0.9);
    assert_eq!(lost, 0.0, "every secondary is lost");
    assert!(after > 0.9, "guiding on set B");
    no_critical(&h);
}

#[tokio::test]
async fn measures_the_guide_cycle() {
    let h = harness(SimulatorScenario::good_mount(), None);
    let mut guide = h.start_guiding();
    h.run_for(Duration::from_mins(10)).await;
    assert!(guide.get().await.success);

    let timing = h.guider.timing().unwrap();
    let m = timing.median;
    println!(
        "cycle {:.1} ms ({:.3} fps): camera {:.1}, processing {:.1}, frame to pulse {:?}, pulses {:.1}, other {:.1}",
        m.cycle_ms,
        timing.frames_per_second,
        m.camera_ms,
        m.processing_ms,
        m.frame_to_pulse_ms,
        m.pulse_ms,
        m.other_ms
    );
    assert_eq!(timing.cycles, i32::try_from(CycleTimer::WINDOW).unwrap());
    assert_eq!(m.exposure_ms, 2000.0);
    assert!(m.cycle_ms >= 2000.0);
    assert_approx(timing.frames_per_second, 1000.0 / m.cycle_ms, 1e-9);
    if m.frame_to_pulse_ms.is_none() {
        assert_eq!(m.pulse_ms, 0.0);
    } else {
        assert!(m.pulse_ms > 0.0);
    }
    let last = timing.last;
    assert_approx(
        last.exposure_ms + last.camera_ms + last.processing_ms + last.pulse_ms + last.other_ms,
        last.cycle_ms,
        1e-6,
    );
}

#[tokio::test]
async fn a_slow_frame_is_an_info_note_and_not_the_last_error() {
    // every frame counts as slow; within the first minute there is no median yet
    let cfg = |mut s: GuiderSettings| {
        s.safety.slow_processing_ms = 0.0;
        s
    };
    let h = harness(SimulatorScenario::good_mount(), Some(&cfg));
    h.run_for(Duration::from_secs(30)).await;

    assert_eq!(
        h.alerts(GuideErrorSeverity::Info)
            .iter()
            .filter(|a| a.code == GuideErrorCode::SlowGuideFrame)
            .count(),
        1
    );
    assert!(alerts_of(&h, GuideErrorCode::FrameProcessingSlow).is_empty());
    assert!(h.guider.last_error().is_none());
}

#[tokio::test]
async fn slow_frames_for_a_minute_raise_the_warning_as_the_last_error() {
    let cfg = |mut s: GuiderSettings| {
        s.safety.slow_processing_ms = 0.0;
        s
    };
    let h = harness(SimulatorScenario::good_mount(), Some(&cfg));
    h.run_for(Duration::from_mins(3)).await;

    let slow: Vec<_> = h
        .alerts(GuideErrorSeverity::Warning)
        .into_iter()
        .filter(|a| a.code == GuideErrorCode::FrameProcessingSlow)
        .collect();
    assert_eq!(slow.len(), 1);
    assert!(slow[0].detail.as_deref().unwrap().starts_with("median "));
    assert_eq!(last_error_code(&h), GuideErrorCode::FrameProcessingSlow);
}
    };
}
