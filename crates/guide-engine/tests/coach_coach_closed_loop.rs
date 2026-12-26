// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Coach/CoachClosedLoopTests.cs

//! Guiding Coach sessions against the closed-loop simulator in virtual time: measurements are
//! checked against the simulator truth, and every exit path must leave the guider as it was
//! (settings, guiding output, guiding state).
//!
//! The sessions run on their own thread next to the guide loop, so these tests use a
//! multi-thread runtime.

#![allow(
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test assertions port the C# expectations"
)]

mod support;

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use ferrosky_guide_engine::coach::GuidingCoach;
use ferrosky_guide_engine::coach::measurements::{TrialObserver, TrialStatistics};
use ferrosky_guide_engine::coach::models::{
    CoachOptions, CoachSettingChange, CoachStatus, coach_backlash_states, coach_codes,
    coach_grades, coach_guided_sources, coach_interrupt_reasons, coach_phases, coach_severities,
    coach_step_names, coach_step_states, coach_trial_ids, coach_trial_kinds, coach_trial_states,
};
use ferrosky_guide_engine::coach::settings_map::{self, coach_setting_names};
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::core::directions::DecGuideMode;
use ferrosky_guide_engine::core::param_value::ParamValue;
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, GuideErrorCode, GuiderEvent, GuiderSettings, GuiderState,
};
use ferrosky_guide_engine::simulation::config::{
    MountSimConfig, PeriodicErrorTerm, SkyOffset, TransparencyWindow, WindGustConfig,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use tokio_util::sync::CancellationToken;

use support::coach_harness::{Ctx, Harness, SETTLE};
use support::periodic_error_harness;

fn steps(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn opts(names: &[&str]) -> CoachOptions {
    CoachOptions {
        steps: steps(names),
        ..CoachOptions::default()
    }
}

/// A mount with only the effects under test and modest seeing.
fn quiet(mount: Option<MountSimConfig>, seeing: f64) -> SimulatorScenario {
    let good = SimulatorScenario::good_mount();
    let mut s = SimulatorScenario {
        name: "Quiet".to_owned(),
        mount: mount.unwrap_or(MountSimConfig {
            random_walk_arcsec_per_sqrt_sec: 0.01,
            ..MountSimConfig::default()
        }),
        ..good
    };
    s.sky.seeing_jitter_arcsec = seeing;
    s
}

fn predictive() -> AlgorithmSettings {
    AlgorithmSettings::new(GuideAlgorithmKind::Predictive)
}

fn param(f: &ferrosky_guide_engine::coach::CoachFinding, k: &str) -> ParamValue {
    f.parameters.get(k).cloned().unwrap_or_default()
}

fn approx(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: {actual} not within {tolerance} of {expected}"
    );
}

fn step_state<'a>(
    s: &'a CoachStatus,
    name: &str,
) -> &'a ferrosky_guide_engine::coach::CoachStepStatus {
    s.steps.iter().find(|x| x.name == name).expect("the step")
}

fn drift_elapsed_over(e: &GuiderEvent, seconds: f64) -> Option<Time> {
    match e {
        GuiderEvent::CoachStatus { t, status }
            if status.step.as_deref() == Some(coach_step_names::DRIFT)
                && status
                    .drift
                    .as_ref()
                    .is_some_and(|d| d.elapsed_seconds > seconds) =>
        {
            Some(*t)
        }
        _ => None,
    }
}

fn first_cancelled_at(h: &Harness) -> Time {
    h.coach_events()
        .into_iter()
        .find(|(_, s)| s.phase == coach_phases::CANCELLED)
        .map(|(t, _)| t)
        .expect("a cancelled status")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drift_recovers_seeing_periodic_error_and_polar_alignment() {
    let mount = MountSimConfig {
        periodic_error: vec![PeriodicErrorTerm::new(8.0, 120.0, 0.0)],
        dec_drift_arcsec_per_min: 2.0,
        random_walk_arcsec_per_sqrt_sec: 0.01,
        ..MountSimConfig::default()
    };
    let mut h = Harness::new(quiet(Some(mount), 0.4), None, false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 300.0,
                ..opts(&[coach_step_names::DRIFT])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let d = status.drift.clone().expect("drift");
    let cos_dec = (20.0 * PI / 180.0).cos();
    println!(
        "period {:?} s, amplitude {:?}″ (truth {:.2}), PAE {:?}′ (truth {:.2}), seeing {:?}″, max rate {:?}",
        d.periodic_error_period_seconds,
        d.periodic_error_amplitude_arcsec,
        8.0 * cos_dec,
        d.polar_alignment_error_arcmin,
        3.8197 * 2.0 / cos_dec,
        d.seeing_total_arcsec,
        d.ra_max_rate_arcsec_per_sec
    );
    approx(
        d.periodic_error_period_seconds.unwrap(),
        120.0,
        12.0,
        "period",
    );
    approx(
        d.periodic_error_amplitude_arcsec.unwrap(),
        8.0 * cos_dec,
        0.15 * 8.0 * cos_dec,
        "PE is measured on the sky",
    );
    approx(
        d.ra_max_rate_arcsec_per_sec.unwrap(),
        8.0 * cos_dec * 2.0 * PI / 120.0,
        0.2 * 8.0 * cos_dec * 2.0 * PI / 120.0,
        "max rate",
    );
    approx(
        d.polar_alignment_error_arcmin.unwrap(),
        3.8197 * 2.0 / cos_dec,
        0.15 * 3.8197 * 2.0 / cos_dec,
        "PAE",
    );
    assert!(!d.declination_assumed);

    // seeing: 0.4″ per axis for 1 s, averaging as 1/√T over the 2 s exposure, both axes: 0.4″
    // for a single star; the multi-star position averages the half of the variance that is not
    // common to all stars (SeeingCommonFraction 0.5)
    let single_star = 2.0_f64.sqrt() * 0.4 / 2.0_f64.sqrt();
    let seeing = d.seeing_total_arcsec.unwrap();
    assert!(
        seeing >= 0.85 * 0.5_f64.sqrt() * single_star && seeing <= 1.1 * single_star,
        "seeing {seeing}"
    );
    assert!(d.samples.len() > 100);

    // the PE model of the contract reproduces the published samples
    let model = |t: f64| {
        d.periodic_error_offset_arcsec.unwrap()
            + d.ra_drift_arcsec_per_min.unwrap() * t / 60.0
            + d.periodic_error_amplitude_arcsec.unwrap()
                * (2.0 * PI * t / d.periodic_error_period_seconds.unwrap()
                    + d.periodic_error_phase_rad.unwrap())
                .sin()
    };
    let residual = (d
        .samples
        .iter()
        .map(|x| (x.ra - model(x.t)).powi(2))
        .sum::<f64>()
        / d.samples.len() as f64)
        .sqrt();
    println!(
        "model residual {residual:.3}″ (RA seeing {:?}″)",
        d.seeing_ra_arcsec
    );
    assert!(residual < 1.5 * d.seeing_ra_arcsec.unwrap());

    assert!(
        status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::DRIFT_POLAR_ALIGNMENT
                && f.severity == coach_severities::WARNING)
    );
    assert!(status.findings.iter().any(
        |f| f.code == coach_codes::DRIFT_PERIODIC_ERROR && !param(f, "periodSeconds").is_null()
    ));
    let mm: Vec<&str> = status
        .findings
        .iter()
        .find(|f| f.code == coach_codes::DRIFT_MIN_MOVE)
        .expect("min move")
        .changes
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(
        mm,
        [
            coach_setting_names::RA_MIN_MOVE,
            coach_setting_names::DEC_MIN_MOVE
        ]
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "slow"]
async fn drift_reports_the_periodic_error_predictive_guiding_learned() {
    // a drift measurement shorter than the 479 s worm turn cannot see the period; the learned
    // curve can
    let run = periodic_error_harness::guide(
        periodic_error_harness::worm_default(),
        true,
        Duration::from_mins(30),
        periodic_error_harness::GuideOptions {
            teeth: 180,
            ..Default::default()
        },
    )
    .await;
    let model = run.models.last().cloned().expect("a model");
    let ra = AlgorithmSettings {
        kind: GuideAlgorithmKind::Predictive,
        parameters: Some(BTreeMap::from([("wormTeeth".to_owned(), 180.0)])),
    };
    let cfg = move |s: GuiderSettings| GuiderSettings {
        ra_algorithm: ra.clone(),
        ..s
    };
    let mut h = Harness::new(periodic_error_harness::worm_default(), Some(&cfg), false);
    h.ctx.guider.restore_periodic_error(Some(model));
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 120.0,
                ..opts(&[coach_step_names::DRIFT])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let pe: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::DRIFT_PERIODIC_ERROR)
        .collect();
    assert_eq!(pe.len(), 1);
    let pe = pe[0];
    println!("{}", pe.message);
    assert_eq!(param(pe, "learned"), ParamValue::Bool(true));
    assert_eq!(param(pe, "wormTeeth").as_f64(), Some(180.0));
    approx(
        param(pe, "periodSeconds").as_f64().unwrap(),
        periodic_error_harness::WORM_PERIOD,
        0.1,
        "period",
    );
    let on_sky = 15.0 * (20.0 * PI / 180.0).cos();
    approx(
        param(pe, "amplitudeArcsec").as_f64().unwrap(),
        on_sky,
        0.15 * on_sky,
        "amplitude",
    );
    assert_eq!(pe.severity, coach_severities::WARNING);
    assert!(pe.message.contains("learned by Predictive guiding"));
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mount_response_measures_backlash_stiction_and_asymmetric_rates() {
    let mount = MountSimConfig {
        dec_backlash_arcsec: 12.0,
        ra_stiction_ms: 200.0,
        dec_south_efficiency: 0.6,
        dec_drift_arcsec_per_min: 0.3,
        random_walk_arcsec_per_sqrt_sec: 0.01,
        ..MountSimConfig::default()
    };
    let truth_ms = mount.dec_backlash_ms() / 0.6;
    let mut h = Harness::new(quiet(Some(mount), 0.3), None, false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 120.0,
                ..opts(&[coach_step_names::DRIFT, coach_step_names::MOUNT_RESPONSE])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let r = status.response.clone().expect("response");
    // the dead band takes 1/0.6 longer with the slower South motor; its angle is the configured
    // 12″
    println!(
        "backlash {:?} ms / {:?}″ ({:?}), truth {truth_ms:.0} ms / 12″; min pulse RA {:?} Dec {:?}; asym RA {:?} Dec {:?}; rate RA {:?} Dec {:?}",
        r.backlash_ms,
        r.backlash_arcsec,
        r.backlash_state,
        r.min_effective_pulse_ra_ms,
        r.min_effective_pulse_dec_ms,
        r.asymmetry_ra,
        r.asymmetry_dec,
        r.rate_ratio_ra,
        r.rate_ratio_dec
    );
    for p in &r.pulses {
        println!(
            "  {} {} ms: {}″ / {}″ = {}",
            p.direction, p.duration_ms, p.moved_arcsec, p.expected_arcsec, p.ratio
        );
    }

    assert_eq!(
        r.backlash_state.as_deref(),
        Some(coach_backlash_states::MEASURED)
    );
    approx(
        r.large_move_backlash_ms.unwrap(),
        truth_ms,
        0.12 * truth_ms,
        "large-move backlash",
    );
    approx(
        r.large_move_backlash_arcsec.unwrap(),
        12.0,
        1.5,
        "large-move arcsec",
    );
    assert!(r.backlash_points.len() > 4);

    // equal alternating pulses with the slower South motor creep North through the play (as
    // guiding pulses would): the reversal test finds a guiding value below the large-move one
    assert!(!r.reversal_moves.is_empty(), "the reversal test ran");
    let b = r.backlash_ms.unwrap();
    assert!(b >= 0.0 && b <= r.large_move_backlash_ms.unwrap());
    assert_eq!(
        r.min_effective_pulse_ra_ms,
        Some(500),
        "200 ms of stiction: 250 ms pulses move less than half"
    );
    assert_eq!(r.min_effective_pulse_dec_ms, Some(100));
    approx(r.asymmetry_dec.unwrap(), 1.0 / 0.6, 0.2, "Dec asymmetry");
    approx(r.asymmetry_ra.unwrap(), 1.0, 0.15, "RA asymmetry");
    assert!(
        r.rate_ratio_ra.unwrap() > 1.1,
        "stiction made the calibration underestimate the RA rate"
    );

    assert!(status.findings.iter().any(|f| {
        f.id == "response.minPulse:Ra"
            && f.changes
                .iter()
                .any(|c| c.name == coach_setting_names::RA_MIN_MOVE)
    }));
    assert!(
        status
            .findings
            .iter()
            .any(|f| f.id == "response.asymmetry:Dec")
    );
    let blc: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::RESPONSE_DEC_BACKLASH)
        .collect();
    assert_eq!(blc.len(), 1);
    assert!(
        blc[0]
            .changes
            .iter()
            .any(|c| c.name == coach_setting_names::BACKLASH_COMPENSATION
                && c.value == "true"
                && c.current_value.as_deref() == Some("false"))
    );
    assert!(
        blc[0]
            .changes
            .iter()
            .any(|c| c.name == coach_setting_names::BACKLASH_PULSE_MS)
    );
    assert!(
        !h.events().iter().any(|e| matches!(e, GuiderEvent::Alert(a)
            if a.code == GuideErrorCode::RunawayDetected || a.code == GuideErrorCode::MountNotResponding)),
        "measurements never trip the safety monitors"
    );
    assert!(
        h.steps()
            .iter()
            .filter(|e| e.coach_measurement)
            .all(|e| e.ra_duration == 0 && e.dec_duration == 0)
    );
    h.assert_restored_and_guiding(true);
}

async fn large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode(
    current: DecGuideMode,
    compensation: bool,
    predictive_dec: bool,
) {
    let mount = MountSimConfig {
        dec_backlash_arcsec: 12.0,
        dec_drift_arcsec_per_min: 1.5,
        random_walk_arcsec_per_sqrt_sec: 0.01,
        ..MountSimConfig::default()
    };
    let cfg = move |s: GuiderSettings| {
        let mut backlash = s.backlash.clone();
        backlash.enabled = compensation;
        if compensation {
            backlash.pulse_ms = 1500;
        }
        GuiderSettings {
            dec_guide_mode: current,
            dec_algorithm: if predictive_dec {
                predictive()
            } else {
                s.dec_algorithm.clone()
            },
            backlash,
            ..s
        }
    };
    let mut h = Harness::new(quiet(Some(mount), 0.3), Some(&cfg), false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 120.0,
                ..opts(&[coach_step_names::DRIFT, coach_step_names::MOUNT_RESPONSE])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let finding = status
        .findings
        .iter()
        .find(|f| f.code == coach_codes::DRIFT_DEC_GUIDE_MODE)
        .cloned();
    h.assert_restored_and_guiding(true);
    let blc: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::RESPONSE_DEC_BACKLASH)
        .collect();
    assert_eq!(blc.len(), 1);
    assert!(
        blc[0].changes.is_empty(),
        "backlash compensation works only while both directions are guided: not suggested with or next to Drift"
    );
    if current == DecGuideMode::Drift {
        assert!(finding.is_none(), "Dec already guides along the drift");
        return;
    }

    let finding = finding.expect("drift.decGuideMode");
    println!("{}", finding.message);
    assert_eq!(param(&finding, "mode").as_str(), Some("Drift"));
    let mode = CoachSettingChange::new(
        coach_setting_names::DEC_GUIDE_MODE,
        "Drift",
        Some("Auto".to_owned()),
    );
    if compensation {
        assert_eq!(
            finding.changes,
            vec![
                mode,
                CoachSettingChange::new(
                    coach_setting_names::BACKLASH_COMPENSATION,
                    "false",
                    Some("true".to_owned())
                )
            ]
        );
    } else {
        assert_eq!(finding.changes, vec![mode]);
    }

    assert!(
        finding
            .message
            .contains("one direction only, following the drift")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode_auto() {
    large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode(DecGuideMode::Auto, false, false)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode_auto_with_compensation() {
    large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode(DecGuideMode::Auto, true, false)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode_drift() {
    large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode(DecGuideMode::Drift, false, false)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode_not_the_play_model() {
    large_backlash_and_a_steady_dec_drift_suggest_the_drift_mode(DecGuideMode::Auto, false, true)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_backlash_without_drift_and_predictive_dec_suggests_the_play_model() {
    let mount = MountSimConfig {
        dec_backlash_arcsec: 12.0,
        random_walk_arcsec_per_sqrt_sec: 0.01,
        ..MountSimConfig::default()
    };
    let truth = mount.dec_backlash_ms();
    let cfg = |s: GuiderSettings| GuiderSettings {
        dec_algorithm: predictive(),
        ..s
    };
    let mut h = Harness::new(quiet(Some(mount), 0.3), Some(&cfg), false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 120.0,
                ..opts(&[coach_step_names::DRIFT, coach_step_names::MOUNT_RESPONSE])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    h.assert_restored_and_guiding(true);
    let r = status.response.clone().expect("response");
    println!(
        "backlash {:?} ms, after a long move {:?} ms (truth {truth:.0} ms)",
        r.backlash_ms, r.large_move_backlash_ms
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::DRIFT_DEC_GUIDE_MODE),
        "no Dec drift to follow"
    );
    let blc: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::RESPONSE_DEC_BACKLASH)
        .collect();
    assert_eq!(blc.len(), 1);
    let blc = blc[0];
    println!("{}", blc.message);
    assert_eq!(param(blc, "playModel"), ParamValue::Bool(true));
    assert!(blc.changes.contains(&CoachSettingChange::new(
        coach_setting_names::BACKLASH_MODEL,
        "PlayModel",
        Some("Fixed".to_owned())
    )));
    assert!(
        blc.changes
            .iter()
            .any(|c| c.name == coach_setting_names::BACKLASH_COMPENSATION && c.value == "true")
    );
    #[allow(clippy::cast_possible_truncation, reason = "C# (int)")]
    let expected = settings_map::format_int(
        ((r.backlash_ms.unwrap().min(8000.0) / 10.0).floor() * 10.0) as i32,
    );
    assert_eq!(
        blc.changes
            .iter()
            .find(|c| c.name == coach_setting_names::BACKLASH_PULSE_MS)
            .map(|c| c.value.clone()),
        Some(expected),
        "the guiding value seeds the model"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_from_guiding_recommends_proves_and_restores() {
    let mut scenario = SimulatorScenario::good_mount();
    scenario.mount.dec_backlash_arcsec = 8.0;
    scenario.mount.dec_drift_arcsec_per_min = 1.0;
    let truth = scenario.mount.dec_backlash_ms();
    let mut h = Harness::new(scenario, None, false);
    let options = CoachOptions {
        exposure_seconds: vec![1.0, 2.0],
        gains: vec![0, 60],
        frames_per_combination: 3,
        drift_seconds: 120.0,
        trial_seconds: 60.0,
        ..CoachOptions::default()
    };
    let coach_events: Arc<Mutex<Vec<CoachStatus>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let ce = coach_events.clone();
        h.set_on_event(move |e| {
            if let GuiderEvent::CoachStatus { status, .. } = e {
                ce.lock().unwrap().push((**status).clone());
            }
        });
    }
    let status = h
        .run_from_guiding(options, Some(Duration::from_mins(90)), None, true)
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    assert!(
        status
            .steps
            .iter()
            .all(|s| s.state == coach_step_states::DONE)
    );
    let camera = status.camera.clone().expect("camera");
    assert!(camera.results.len() >= 4);
    assert!(camera.recommended.is_some());
    assert!(status.drift.as_ref().unwrap().seeing_total_arcsec.unwrap() > 0.0);
    let r = status.response.clone().unwrap();
    assert_eq!(
        r.backlash_state.as_deref(),
        Some(coach_backlash_states::MEASURED)
    );
    approx(r.backlash_ms.unwrap(), truth, 0.15 * truth, "backlash");
    let ids: Vec<&str> = status.trials.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids.first(), Some(&coach_trial_ids::A));
    assert_eq!(ids.last(), Some(&coach_trial_ids::A2));
    assert!(
        status
            .trials
            .iter()
            .any(|t| t.id == coach_trial_ids::B && !t.settings.is_empty())
    );
    assert!(
        status
            .trials
            .iter()
            .filter(|t| t.state == coach_trial_states::DONE)
            .count()
            >= 3
    );
    assert_eq!(status.trials.iter().filter(|t| t.is_winner).count(), 1);
    assert!(
        status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::TRIALS_WINNER
                || f.code == coach_codes::TRIALS_NO_IMPROVEMENT)
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::RESPONSE_MIN_PULSE),
        "the good mount has no stiction"
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::CAMERA_DEFOCUSED),
        "3 px / 4.5″ stars are in focus"
    );
    for t in &status.trials {
        println!(
            "trial {} {}: {:?}″ osc {:?} frames {} {}",
            t.id,
            t.state,
            t.rms_total_arcsec,
            t.oscillation_index,
            t.frames,
            t.settings
                .iter()
                .map(|c| format!("{}={} (was {:?})", c.name, c.value, c.current_value))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let report = status.report.clone().expect("report");
    assert_eq!(report.guided_source, coach_guided_sources::TRIALS);
    assert_ne!(report.grade, coach_grades::UNKNOWN);
    assert_eq!(report.steps, steps(&coach_step_names::ALL));
    assert_eq!(report.profile_name.as_deref(), Some("Test"));
    assert!(
        report
            .actions
            .iter()
            .all(|id| report.findings.iter().any(|f| f.id == *id
                && (f.severity == coach_severities::WARNING
                    || f.severity == coach_severities::PROBLEM))),
        "actions are the warning/problem findings"
    );
    println!(
        "grade {} ({:?}), guided {:?}″ = seeing {:?} + noise {:?} + mount {:?}",
        report.grade,
        report.grade_ratio,
        report.guided_rms_arcsec,
        report.seeing_arcsec,
        report.centroid_noise_arcsec,
        report.mount_arcsec
    );
    for f in &report.findings {
        println!(
            "  [{}] {} impact {:?}: {}",
            f.severity, f.id, f.impact_arcsec, f.message
        );
    }

    let events = coach_events.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|s| s.step.as_deref() == Some(coach_step_names::DRIFT)
                && s.drift.as_ref().is_some_and(|d| !d.samples.is_empty())),
        "live drift samples are published"
    );
    assert!(
        events.windows(2).all(|w| w[0].progress <= w[1].progress),
        "progress ascends"
    );
    let coach = &h.ctx.coach;
    let history = coach.history(10);
    let stored: Vec<_> = history.iter().filter(|r| r.id == report.id).collect();
    assert_eq!(stored.len(), 1);
    assert!(
        stored[0].drift.as_ref().unwrap().samples.is_empty(),
        "the history has no raw samples"
    );
    h.assert_restored_and_guiding(true);

    // apply the suggestion: host settings change and the finding/trial is marked applied
    coach
        .apply_actions(&["trial:B".to_owned()])
        .expect("applied");
    let b = status
        .trials
        .iter()
        .find(|t| t.id == coach_trial_ids::B)
        .unwrap();
    for c in &b.settings {
        assert_eq!(
            settings_map::get_value(&h.ctx.guider.base_settings(), &c.name).as_deref(),
            Some(c.value.as_str())
        );
    }

    assert!(
        coach
            .status()
            .trials
            .iter()
            .find(|t| t.id == coach_trial_ids::B)
            .unwrap()
            .applied
    );
    assert!(
        coach.history(1)[0]
            .trials
            .iter()
            .find(|t| t.id == coach_trial_ids::B)
            .unwrap()
            .applied
    );
    assert!(coach.apply_actions(&["nope".to_owned()]).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn predictive_axes_get_no_min_move_or_aggression_advice() {
    // stiction and wind make the coach suggest min moves for PHD2 algorithms; the Predictive
    // algorithm reads none
    let mount = MountSimConfig {
        ra_stiction_ms: 200.0,
        dec_drift_arcsec_per_min: 0.3,
        random_walk_arcsec_per_sqrt_sec: 0.01,
        wind: Some(WindGustConfig::new(3.0, 2.0, 3.0)),
        ..MountSimConfig::default()
    };
    let cfg = |s: GuiderSettings| GuiderSettings {
        ra_algorithm: predictive(),
        dec_algorithm: predictive(),
        ..s
    };
    let mut h = Harness::new(quiet(Some(mount), 0.3), Some(&cfg), false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 120.0,
                trial_seconds: 60.0,
                exposure_trial: false,
                ..opts(&[
                    coach_step_names::DRIFT,
                    coach_step_names::MOUNT_RESPONSE,
                    coach_step_names::TRIALS,
                ])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let phd2 = [
        coach_setting_names::RA_MIN_MOVE,
        coach_setting_names::DEC_MIN_MOVE,
        coach_setting_names::RA_AGGRESSION,
        coach_setting_names::RA_HYSTERESIS,
        coach_setting_names::DEC_AGGRESSION,
    ];
    for f in &status.findings {
        println!(
            "  [{}] {}: {}",
            f.severity,
            f.id,
            f.changes
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    assert!(
        status
            .findings
            .iter()
            .flat_map(|f| &f.changes)
            .all(|c| !phd2.contains(&c.name.as_str()))
    );
    assert!(
        status
            .trials
            .iter()
            .flat_map(|t| &t.settings)
            .all(|c| !phd2.contains(&c.name.as_str()))
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::DRIFT_MIN_MOVE),
        "min move is all that finding says"
    );
    assert!(
        status
            .findings
            .iter()
            .any(|f| f.id == "response.minPulse:Ra"),
        "the stiction itself is still worth knowing"
    );
    assert!(
        status
            .trials
            .iter()
            .all(|t| t.kind == coach_trial_kinds::CURRENT
                || t.kind == coach_trial_kinds::CURRENT_REPEAT),
        "no camera check: nothing else to try"
    );
    assert!(!status.trials.iter().any(|t| t.is_winner));
    let nothing: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::TRIALS_NOTHING_TO_TRY)
        .collect();
    assert_eq!(nothing.len(), 1);
    assert_eq!(param(nothing[0], "predictive"), ParamValue::Bool(true));
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::TRIALS_NO_IMPROVEMENT
                || f.code == coach_codes::TRIALS_WINNER)
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_restores_settings_output_and_guiding() {
    // 0.1 s exposures: the camera check recommends a longer, clearly steadier one (significant
    // with 6 frames per combination), applied temporarily for the drift step
    let cfg = |s: GuiderSettings| GuiderSettings {
        exposure_ms: 100.0,
        ..s
    };
    let mut h = Harness::new(SimulatorScenario::good_mount(), Some(&cfg), false);
    let overlay_seen = Arc::new(Mutex::new(false));
    {
        let ctx = h.ctx.clone();
        let seen = overlay_seen.clone();
        h.set_on_event(move |e| {
            if drift_elapsed_over(e, 30.0).is_some() {
                *seen.lock().unwrap() |= ctx.guider.settings().exposure_ms != 100.0;
                let _ = ctx.coach.cancel();
            }
        });
    }
    let status = h
        .run_from_guiding(
            CoachOptions {
                exposure_seconds: vec![1.0, 2.0],
                gains: vec![0],
                frames_per_combination: 6,
                ..opts(&[coach_step_names::CAMERA_CHECK, coach_step_names::DRIFT])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::CANCELLED);
    assert_eq!(status.message_code, None);
    assert_eq!(
        step_state(&status, coach_step_names::CAMERA_CHECK).state,
        coach_step_states::DONE
    );
    assert!(
        *overlay_seen.lock().unwrap(),
        "the recommended exposure was used during the drift step"
    );
    assert_eq!(
        h.after_session.as_ref().unwrap().settings.exposure_ms,
        100.0
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_start_guiding_interrupts_the_session() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    let external = Arc::new(Mutex::new(false));
    {
        let ctx = h.ctx.clone();
        let ext = external.clone();
        h.set_on_event(move |e| {
            let mut x = ext.lock().unwrap();
            if !*x && drift_elapsed_over(e, 20.0).is_some() {
                *x = true;
                drop(
                    ctx.guider
                        .start_guiding(SETTLE, false, CancellationToken::new()),
                );
            }
        });
    }
    let status = h
        .run_from_guiding(
            opts(&[coach_step_names::DRIFT, coach_step_names::TRIALS]),
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::CANCELLED);
    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::INTERRUPTED)
    );
    assert_eq!(
        status
            .message_parameters
            .get("reason")
            .and_then(ParamValue::as_str),
        Some(coach_interrupt_reasons::GUIDING)
    );
    let interrupted: Vec<_> = status
        .findings
        .iter()
        .filter(|f| f.code == coach_codes::INTERRUPTED)
        .collect();
    assert_eq!(interrupted.len(), 1);
    assert_eq!(
        param(interrupted[0], "reason").as_str(),
        Some(coach_interrupt_reasons::GUIDING)
    );
    assert!(*external.lock().unwrap());
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_dither_and_stop_interrupt_with_their_reason() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    {
        let ctx = h.ctx.clone();
        let mut dithered = false;
        h.set_on_event(move |e| {
            if !dithered && drift_elapsed_over(e, 20.0).is_some() {
                dithered = true;
                drop(
                    ctx.guider
                        .dither(3.0, false, SETTLE, CancellationToken::new()),
                );
            }
        });
    }
    let status = h
        .run_from_guiding(opts(&[coach_step_names::DRIFT]), None, None, true)
        .await;
    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::INTERRUPTED)
    );
    let f = status
        .findings
        .iter()
        .find(|f| f.code == coach_codes::INTERRUPTED)
        .unwrap();
    assert_eq!(
        param(f, "reason").as_str(),
        Some(coach_interrupt_reasons::DITHER)
    );
    assert_eq!(
        h.events()
            .iter()
            .filter(|e| matches!(e, GuiderEvent::GuidingDithered { .. }))
            .count(),
        1,
        "the dither runs once the measurement has been removed"
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn star_lost_fails_the_step_and_guiding_resumes() {
    // clouds while the drift step runs; the step gives up after 30 s without the star
    let mut scenario = SimulatorScenario::good_mount();
    scenario.sky.transparency = vec![TransparencyWindow::new(700.0, 790.0, 0.0, 2.0)];
    let mut h = Harness::new(scenario, None, false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 900.0,
                ..opts(&[coach_step_names::DRIFT])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::FAILED, "the only step failed");
    assert_eq!(status.message_code.as_deref(), Some(coach_codes::STAR_LOST));
    assert_eq!(status.steps.len(), 1);
    assert_eq!(status.steps[0].state, coach_step_states::FAILED);
    assert_eq!(
        status.steps[0].message_code.as_deref(),
        Some(coach_codes::STAR_LOST)
    );
    assert!(
        !status.drift.as_ref().unwrap().samples.is_empty(),
        "partial results stay visible"
    );
    assert_eq!(
        status
            .findings
            .iter()
            .filter(|f| f.id == "coach.starLost:Drift" && f.severity == coach_severities::PROBLEM)
            .count(),
        1
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calibration_failure_fails_the_guided_steps_and_restores() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    h.ctx.sim.mount.set_not_responding(true);
    let status = h
        .run_from_looping(
            CoachOptions {
                exposure_seconds: vec![1.0],
                gains: vec![0],
                frames_per_combination: 3,
                ..opts(&[
                    coach_step_names::CAMERA_CHECK,
                    coach_step_names::DRIFT,
                    coach_step_names::MOUNT_RESPONSE,
                ])
            },
            None,
        )
        .await;

    assert_eq!(
        status.phase,
        coach_phases::COMPLETE,
        "the camera check succeeded"
    );
    assert_eq!(
        step_state(&status, coach_step_names::CAMERA_CHECK).state,
        coach_step_states::DONE
    );
    assert_eq!(
        step_state(&status, coach_step_names::DRIFT)
            .message_code
            .as_deref(),
        Some(coach_codes::CALIBRATION_FAILED)
    );
    assert_eq!(
        step_state(&status, coach_step_names::MOUNT_RESPONSE)
            .message_code
            .as_deref(),
        Some(coach_codes::CALIBRATION_FAILED)
    );
    assert_eq!(
        h.events()
            .iter()
            .filter(|e| matches!(e, GuiderEvent::CalibrationFailed { .. }))
            .count(),
        1,
        "a failed calibration is not repeated for every step"
    );
    assert!(
        status
            .findings
            .iter()
            .any(|f| f.id == "coach.calibrationFailed:Drift")
    );
    assert!(status.report.is_some());
    h.assert_restored_and_guiding(false);
    assert!(matches!(
        h.after_session.as_ref().unwrap().state,
        GuiderState::Selected | GuiderState::Looping
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_calibration_allowed_fails_with_no_calibration_and_rejections_carry_codes() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    let status = h
        .run_from_looping(
            CoachOptions {
                allow_calibration: false,
                ..opts(&[coach_step_names::DRIFT])
            },
            None,
        )
        .await;
    assert_eq!(status.phase, coach_phases::FAILED);
    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::NO_CALIBRATION)
    );
    assert!(
        !h.events()
            .iter()
            .any(|e| matches!(e, GuiderEvent::StartCalibration { .. }))
    );

    h.ctx.sim.camera.set_connected(false);
    let rejected = h.ctx.coach.start(None);
    assert!(!rejected.accepted);
    assert_eq!(
        rejected.message_code.as_deref(),
        Some(coach_codes::NOT_CONNECTED)
    );
    assert_eq!(
        rejected.status.session_id, status.session_id,
        "a rejection leaves the last session's status untouched"
    );
    assert_eq!(
        h.ctx.coach.status().message_code.as_deref(),
        Some(coach_codes::NO_CALIBRATION)
    );
    assert_eq!(
        h.ctx.coach.status().gain_max,
        Some(100),
        "the gain range is always reported"
    );
}

fn start_near_a_pole_is_refused_with_near_pole(dec: f64) {
    let h = Harness::new(SimulatorScenario::good_mount(), None, false);
    h.ctx.sim.mount.set_declination(dec);

    let rejected = h.ctx.coach.start(None);

    assert!(!rejected.accepted);
    assert_eq!(
        rejected.message_code.as_deref(),
        Some(coach_codes::NEAR_POLE)
    );
    assert_eq!(
        rejected
            .message_parameters
            .get("declinationDeg")
            .and_then(ParamValue::as_f64),
        Some(dec)
    );
    assert_eq!(
        rejected
            .message_parameters
            .get("maxDeclinationDeg")
            .and_then(ParamValue::as_f64),
        Some(GuidingCoach::MAX_DECLINATION_DEG)
    );
    assert!(rejected.message.unwrap().contains("too close to the pole"));
    assert!(!h.ctx.coach.is_running());
}

#[test]
fn start_near_a_pole_is_refused_with_near_pole_85() {
    start_near_a_pole_is_refused_with_near_pole(85.0);
}

#[test]
fn start_near_a_pole_is_refused_with_near_pole_minus_81() {
    start_near_a_pole_is_refused_with_near_pole(-81.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_at_80_degrees_is_still_accepted() {
    let h = Harness::new(SimulatorScenario::good_mount(), None, false);
    h.ctx.sim.mount.set_declination(-80.0);

    assert!(
        h.ctx.coach.start(None).accepted,
        "all steps, and ±80° is still allowed"
    );
    let _ = h.ctx.coach.cancel();
    tokio::time::timeout(Duration::from_mins(1), h.ctx.coach.completion())
        .await
        .expect("the cancelled session ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_camera_check_alone_runs_near_the_pole() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    h.ctx.sim.mount.set_declination(85.0);
    let status = h
        .run_from_looping(opts(&[coach_step_names::CAMERA_CHECK]), None)
        .await;
    assert_eq!(
        status.phase,
        coach_phases::COMPLETE,
        "the camera check neither calibrates nor pulses the mount"
    );
}

fn a_step_that_guides_is_refused_near_the_pole(step: &str) {
    let h = Harness::new(SimulatorScenario::good_mount(), None, false);
    h.ctx.sim.mount.set_declination(85.0);

    let rejected = h
        .ctx
        .coach
        .start(Some(opts(&[coach_step_names::CAMERA_CHECK, step])));

    assert!(!rejected.accepted);
    assert_eq!(
        rejected.message_code.as_deref(),
        Some(coach_codes::NEAR_POLE)
    );
}

#[test]
fn a_step_that_guides_is_refused_near_the_pole_drift() {
    a_step_that_guides_is_refused_near_the_pole(coach_step_names::DRIFT);
}

#[test]
fn a_step_that_guides_is_refused_near_the_pole_mount_response() {
    a_step_that_guides_is_refused_near_the_pole(coach_step_names::MOUNT_RESPONSE);
}

#[test]
fn a_step_that_guides_is_refused_near_the_pole_trials() {
    a_step_that_guides_is_refused_near_the_pole(coach_step_names::TRIALS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_keeps_partial_drift_results_and_continues() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    {
        let ctx = h.ctx.clone();
        let mut skipped = false;
        h.set_on_event(move |e| {
            if !skipped && drift_elapsed_over(e, 60.0).is_some() {
                skipped = true;
                assert!(ctx.coach.skip_step());
            }
        });
    }
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 600.0,
                ..opts(&[coach_step_names::DRIFT, coach_step_names::MOUNT_RESPONSE])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE);
    assert_eq!(
        step_state(&status, coach_step_names::DRIFT).state,
        coach_step_states::SKIPPED
    );
    let d = status.drift.clone().unwrap();
    assert!(d.elapsed_seconds < 200.0, "the drift step ended early");
    assert!(d.seeing_total_arcsec.is_some(), "partial results are kept");
    assert!(
        status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::DRIFT_SEEING)
    );
    assert_eq!(
        step_state(&status, coach_step_names::MOUNT_RESPONSE).state,
        coach_step_states::DONE
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_goto_interrupts_with_slew_within_a_frame() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, false);
    let slew_at: Arc<Mutex<Option<Time>>> = Arc::new(Mutex::new(None));
    {
        let ctx = h.ctx.clone();
        let slew_at = slew_at.clone();
        h.set_on_event(move |e| {
            let mut s = slew_at.lock().unwrap();
            if s.is_none()
                && let Some(t) = drift_elapsed_over(e, 20.0)
            {
                *s = Some(t);
                ctx.sim
                    .mount
                    .start_slew(SkyOffset::new(3600.0, 0.0), Duration::from_secs(2));
            }
        });
    }
    let status = h
        .run_from_guiding(opts(&[coach_step_names::DRIFT]), None, None, false)
        .await;

    println!(
        "phase {} {:?} {:?} {}",
        status.phase,
        status.message_code,
        status.message,
        status
            .steps
            .iter()
            .map(|x| format!("{} {} {:?}", x.name, x.state, x.message_code))
            .collect::<Vec<_>>()
            .join(";")
    );
    assert_eq!(status.phase, coach_phases::CANCELLED);
    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::INTERRUPTED)
    );
    assert_eq!(
        status
            .message_parameters
            .get("reason")
            .and_then(ParamValue::as_str),
        Some(coach_interrupt_reasons::SLEW)
    );
    let cancelled = first_cancelled_at(&h);
    let slew_at = slew_at.lock().unwrap().unwrap();
    // 2 s of slew plus up to two 2 s frames: a loaded CI runner (macOS, 2026-12-21) can
    // deliver the first frame after the move one frame late.
    assert!(
        h.seconds(cancelled) - h.seconds(slew_at) < 7.0,
        "a goto moving more than 5′ interrupts within two frames after the move"
    );
    assert_eq!(
        h.events()
            .iter()
            .filter(|e| matches!(e, GuiderEvent::Paused { reason, .. } if reason == "Slewing"))
            .count(),
        1,
        "the guider's own auto-pause takes over"
    );
    h.assert_restored_and_guiding(false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spurious_slewing_after_pulses_does_not_cancel_the_coach() {
    // an INDI-like mount: "slewing" for 0.5–3 s after every pulse and at random moments
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, true);
    {
        let flaky = h.ctx.flaky.clone().unwrap();
        h.set_on_event(move |e| {
            if let GuiderEvent::CoachStatus { status, .. } = e
                && status.phase != coach_phases::RUNNING
                && status.phase != coach_phases::IDLE
            {
                // afterwards a quiet mount, so resumed guiding can be checked without
                // auto-pauses
                flaky.set_busy_after_pulse(None);
                flaky.set_random_busy_per_minute(0.0);
            }
        });
    }

    // from the session start on (calibration itself fails on any slewing report, as it always
    // did)
    let status = h
        .run_from_guiding(
            CoachOptions {
                exposure_seconds: vec![1.0, 2.0],
                gains: vec![0],
                frames_per_combination: 3,
                drift_seconds: 120.0,
                trial_seconds: 60.0,
                ..CoachOptions::default()
            },
            Some(Duration::from_mins(120)),
            Some(Box::new(|x: &Ctx| {
                let f = x.flaky.as_ref().unwrap();
                f.set_busy_after_pulse(Some((0.5, 3.0)));
                f.set_random_busy_per_minute(1.0);
            })),
            true,
        )
        .await;

    let flaky = h.ctx.flaky.clone().unwrap();
    println!(
        "busy reports: {}, trials {}",
        flaky.busy_reports(),
        status
            .trials
            .iter()
            .map(|t| format!("{} {} {}s", t.id, t.state, t.elapsed_seconds))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    assert!(
        status
            .steps
            .iter()
            .all(|s| s.state == coach_step_states::DONE)
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::INTERRUPTED)
    );
    assert_eq!(
        status.response.as_ref().unwrap().pulses.len(),
        32,
        "every response pulse is measured (redone when it was not sent)"
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::RESPONSE_MIN_PULSE),
        "busy frames are skipped, not measured as no motion"
    );
    assert!(
        status
            .trials
            .iter()
            .filter(|t| t.state == coach_trial_states::DONE)
            .all(|t| t.elapsed_seconds >= 60.0)
    );
    assert!(
        flaky.busy_reports() > 20,
        "the mount really reported slewing many times"
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_slewing_flag_interrupts_after_the_debounce_time() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, true);
    let stuck_at: Arc<Mutex<Option<Time>>> = Arc::new(Mutex::new(None));
    {
        let flaky = h.ctx.flaky.clone().unwrap();
        let stuck_at = stuck_at.clone();
        h.set_on_event(move |e| {
            let mut s = stuck_at.lock().unwrap();
            if s.is_none()
                && let Some(t) = drift_elapsed_over(e, 20.0)
            {
                *s = Some(t);
                flaky.slewing(t, Duration::from_secs(10));
            }
        });
    }
    let status = h
        .run_from_guiding(opts(&[coach_step_names::DRIFT]), None, None, true)
        .await;

    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::INTERRUPTED)
    );
    assert_eq!(
        status
            .message_parameters
            .get("reason")
            .and_then(ParamValue::as_str),
        Some(coach_interrupt_reasons::SLEW)
    );
    let cancelled = first_cancelled_at(&h);
    let stuck_at = stuck_at.lock().unwrap().unwrap();
    let dt = h.seconds(cancelled) - h.seconds(stuck_at);
    // The simulated time runs on while a busy computer stops the step.
    assert!(
        (8.0..=16.0).contains(&dt),
        "interrupted once the report persisted 8 s ({dt})"
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracking_off_for_long_interrupts_with_tracking_off() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, true);
    {
        let flaky = h.ctx.flaky.clone().unwrap();
        let mut done = false;
        h.set_on_event(move |e| {
            if !done && let Some(t) = drift_elapsed_over(e, 20.0) {
                done = true;
                flaky.tracking_off(t, Duration::from_secs(10));
            }
        });
    }
    let status = h
        .run_from_guiding(opts(&[coach_step_names::DRIFT]), None, None, true)
        .await;

    assert_eq!(
        status.message_code.as_deref(),
        Some(coach_codes::INTERRUPTED)
    );
    assert_eq!(
        status
            .message_parameters
            .get("reason")
            .and_then(ParamValue::as_str),
        Some(coach_interrupt_reasons::TRACKING_OFF)
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracking_off_briefly_does_not_cancel_the_coach() {
    let mut h = Harness::new(SimulatorScenario::good_mount(), None, true);
    {
        let flaky = h.ctx.flaky.clone().unwrap();
        let mut done = false;
        h.set_on_event(move |e| {
            if !done && let Some(t) = drift_elapsed_over(e, 20.0) {
                done = true;
                flaky.tracking_off(t, Duration::from_secs(2));
            }
        });
    }
    let status = h
        .run_from_guiding(opts(&[coach_step_names::DRIFT]), None, None, true)
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    assert!(
        h.ctx.flaky.as_ref().unwrap().busy_reports() > 0,
        "the tracking-off report was seen"
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_failure_during_a_trial_fails_only_that_trial() {
    let mut scenario = SimulatorScenario::good_mount();
    scenario.mount.ra_drift_arcsec_per_min = 20.0;
    let mut h = Harness::new(scenario, None, false);
    {
        let ctx = h.ctx.clone();
        h.set_on_event(move |e| {
            if let GuiderEvent::CoachStatus { status, .. } = e
                && let Some(first) = status.trials.first()
            {
                // the mount ignores pulses while trial A guides, and responds again for A2
                ctx.sim
                    .mount
                    .set_not_responding(first.state == coach_trial_states::RUNNING);
            }
        });
    }
    let status = h
        .run_from_guiding(
            CoachOptions {
                trial_seconds: 120.0,
                ..opts(&[coach_step_names::TRIALS])
            },
            None,
            None,
            true,
        )
        .await;

    for t in &status.trials {
        println!(
            "trial {} {} {:?}″ frames {}",
            t.id, t.state, t.rms_total_arcsec, t.frames
        );
    }
    println!(
        "phase {} {:?} {:?}",
        status.phase, status.message_code, status.message_parameters
    );
    assert_eq!(status.phase, coach_phases::COMPLETE);
    let trial = |id: &str| {
        status
            .trials
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(trial(coach_trial_ids::A), coach_trial_states::FAILED);
    assert_eq!(trial(coach_trial_ids::A2), coach_trial_states::DONE);
    assert!(h.events().iter().any(|e| matches!(e, GuiderEvent::Alert(a)
        if a.code == GuideErrorCode::MountNotResponding || a.code == GuideErrorCode::RunawayDetected)));
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hints_are_raised_while_guiding_normally() {
    // a strong one-sided Dec drift: every Dec correction goes the same way
    let mut scenario = SimulatorScenario::good_mount();
    scenario.mount.dec_drift_arcsec_per_min = 4.0;
    let h = Harness::new(scenario, None, false);
    let hints = Arc::new(Mutex::new(Vec::new()));
    {
        let hints = hints.clone();
        h.set_on_event(move |e| {
            if let GuiderEvent::CoachHint { hint, .. } = e {
                hints.lock().unwrap().push((**hint).clone());
            }
        });
    }
    let g = &h.ctx.guider;
    drop(g.start_guiding(SETTLE, false, CancellationToken::new()));
    g.start_looping(h.ctx.clock.cancel_at(Duration::from_mins(12)));
    g.wait_for_loop().await;

    let dec: Vec<_> = hints
        .lock()
        .unwrap()
        .iter()
        .filter(|x| x.code == coach_codes::HINT_DEC_DRIFT)
        .cloned()
        .collect();
    assert_eq!(
        dec.len(),
        1,
        "the hint is rate limited to once per 10 minutes"
    );
    assert_eq!(dec[0].step, coach_step_names::LIVE);
    let changes: Vec<_> = dec[0]
        .changes
        .iter()
        .filter(|c| c.name == coach_setting_names::DEC_GUIDE_MODE)
        .collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].value, "Drift");
    assert!(g.dismiss_hint(&dec[0].id));
    assert!(!g.active_hints().iter().any(|x| x.id == dec[0].id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn good_mount_with_short_exposures_shows_no_false_stiction_or_defocus() {
    // the full-image smoke test setup: GoodMount, 1 s exposures, 1.51″/px
    let cfg = |s: GuiderSettings| GuiderSettings {
        exposure_ms: 1000.0,
        ..s
    };
    let mut h = Harness::new(SimulatorScenario::good_mount(), Some(&cfg), false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                exposure_seconds: vec![1.0],
                gains: vec![0],
                frames_per_combination: 3,
                drift_seconds: 120.0,
                ..opts(&[
                    coach_step_names::CAMERA_CHECK,
                    coach_step_names::DRIFT,
                    coach_step_names::MOUNT_RESPONSE,
                ])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let r = status.response.clone().unwrap();
    println!(
        "min pulse RA {:?} Dec {:?}",
        r.min_effective_pulse_ra_ms, r.min_effective_pulse_dec_ms
    );
    for p in &r.pulses {
        println!(
            "  {} {} ms: {}″ / {}″",
            p.direction, p.duration_ms, p.moved_arcsec, p.expected_arcsec
        );
    }

    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::RESPONSE_MIN_PULSE)
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::CAMERA_DEFOCUSED)
    );
    assert_eq!(r.pulses.len(), 32);
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seeing_matches_the_guided_rms_floor_with_multi_star() {
    // a perfect mount: whatever guiding cannot remove is seeing, measured on the same multi-star
    // offset
    let mut h = Harness::new(quiet(Some(MountSimConfig::default()), 0.8), None, false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                drift_seconds: 150.0,
                trial_seconds: 120.0,
                repeat_baseline: false,
                ..opts(&[coach_step_names::DRIFT, coach_step_names::TRIALS])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let seeing = status.drift.as_ref().unwrap().seeing_total_arcsec.unwrap();
    let a = status
        .trials
        .iter()
        .find(|t| t.id == coach_trial_ids::A)
        .unwrap();
    let report = status.report.clone().unwrap();
    println!(
        "seeing {seeing}″, trial A {:?}″ ({} frames), budget: seeing {:?} + noise {:?} + mount {:?} = {:?}",
        a.rms_total_arcsec,
        a.frames,
        report.seeing_arcsec,
        report.centroid_noise_arcsec,
        report.mount_arcsec,
        report.guided_rms_arcsec
    );
    let ratio = a.rms_total_arcsec.unwrap() / seeing;
    assert!(
        (0.8..=1.4).contains(&ratio),
        "the guided RMS floor is the (multi-star) seeing ({ratio})"
    );
    assert!(
        report.mount_arcsec.unwrap() < 0.7 * report.guided_rms_arcsec.unwrap(),
        "the budget adds up without a large mount term"
    );
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_over_a_trial_counts_as_its_cloud_noise() {
    // thin clouds over a third of trial A: its frames carry their centroid σ from the guider into
    // the trial, whose statistics count the excess of the noisier frames as cloud noise.
    // Predictive on both axes leaves nothing else to try: trial A only.
    let cfg = |s: GuiderSettings| GuiderSettings {
        ra_algorithm: predictive(),
        dec_algorithm: predictive(),
        ..s
    };
    let mut h = Harness::new(SimulatorScenario::good_mount(), Some(&cfg), false);
    let observer: Arc<Mutex<Option<Arc<TrialObserver>>>> = Arc::new(Mutex::new(None));
    {
        let ctx = h.ctx.clone();
        let observer = observer.clone();
        h.set_on_event(move |e| {
            let mut o = observer.lock().unwrap();
            if o.is_none()
                && let GuiderEvent::CoachStatus { status, .. } = e
                && status
                    .trials
                    .iter()
                    .any(|t| t.id == coach_trial_ids::A && t.state == coach_trial_states::RUNNING)
                && let Some(obs) = ctx.guider.coach_hook_as::<TrialObserver>()
            {
                *o = Some(obs);
                let now = ctx.sim.now();
                ctx.sim.sky.add_transparency_window(TransparencyWindow::new(
                    now + 15.0,
                    now + 35.0,
                    0.3,
                    2.0,
                ));
            }
        });
    }
    let status = h
        .run_from_guiding(
            CoachOptions {
                trial_seconds: 60.0,
                repeat_baseline: false,
                ..opts(&[coach_step_names::TRIALS])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let observer = observer.lock().unwrap().clone().expect("the observer");
    let observation = observer.completion().wait().await;
    let stats = TrialStatistics::compute(&observation.samples, observation.pixel_scale).unwrap();
    let a = status
        .trials
        .iter()
        .find(|t| t.id == coach_trial_ids::A)
        .unwrap();
    println!(
        "trial A: {} frames, RMS {:?}″, cloud noise {:.3}″",
        a.frames, a.rms_total_arcsec, stats.cloud_noise_arcsec
    );
    assert!(!observation.samples.is_empty(), "the trial observed frames");
    assert!(
        observation
            .samples
            .iter()
            .all(|x| x.sigma_px.is_some_and(|v| v > 0.0)),
        "every guided trial frame carries its centroid σ"
    );
    assert_eq!(stats.frames, a.frames, "the trial's own statistics");
    assert!(stats.cloud_noise_arcsec > 0.0);
    h.assert_restored_and_guiding(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_exposure_trials_guide_the_current_settings_with_shorter_exposures() {
    let cfg = |s: GuiderSettings| GuiderSettings {
        exposure_ms: 2500.0,
        ra_algorithm: predictive(),
        dec_algorithm: predictive(),
        ..s
    };
    let mut h = Harness::new(SimulatorScenario::good_mount(), Some(&cfg), false);
    let trial_exposure_ms: Arc<Mutex<BTreeMap<String, f64>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    {
        let ctx = h.ctx.clone();
        let m = trial_exposure_ms.clone();
        h.set_on_event(move |e| {
            if let GuiderEvent::CoachStatus { status, .. } = e
                && let Some(running) = status
                    .trials
                    .iter()
                    .find(|t| t.state == coach_trial_states::RUNNING)
                && running.kind == coach_trial_kinds::EXPOSURE
            {
                m.lock()
                    .unwrap()
                    .entry(running.id.clone())
                    .or_insert_with(|| ctx.guider.settings().exposure_ms);
            }
        });
    }
    let status = h
        .run_from_guiding(
            CoachOptions {
                trial_seconds: 30.0,
                repeat_baseline: false,
                ..opts(&[coach_step_names::TRIALS])
            },
            None,
            None,
            true,
        )
        .await;

    assert_eq!(status.phase, coach_phases::COMPLETE, "{:?}", status.message);
    let ids: Vec<&str> = status.trials.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        [coach_trial_ids::A, coach_trial_ids::E, coach_trial_ids::E2]
    );
    let e = &status.trials[1];
    assert_eq!(e.kind, coach_trial_kinds::EXPOSURE);
    assert_eq!(e.state, coach_trial_states::DONE);
    assert_eq!(
        e.settings,
        vec![CoachSettingChange::new(
            coach_setting_names::EXPOSURE_SECONDS,
            "1",
            Some("2.5".to_owned())
        )]
    );
    let e2 = &status.trials[2];
    assert_eq!(e2.kind, coach_trial_kinds::EXPOSURE);
    assert_eq!(e2.state, coach_trial_states::DONE);
    assert_eq!(
        e2.settings,
        vec![CoachSettingChange::new(
            coach_setting_names::EXPOSURE_SECONDS,
            "1.5",
            Some("2.5".to_owned())
        )]
    );
    assert_eq!(
        *trial_exposure_ms.lock().unwrap(),
        BTreeMap::from([
            (coach_trial_ids::E.to_owned(), 1000.0),
            (coach_trial_ids::E2.to_owned(), 1500.0)
        ]),
        "each exposure trial guides with its own shorter exposure"
    );
    assert!(
        !status
            .findings
            .iter()
            .any(|f| f.code == coach_codes::TRIALS_NOTHING_TO_TRY),
        "the exposure trial is an alternative"
    );
    assert_eq!(
        h.after_session.as_ref().unwrap().settings.exposure_ms,
        2500.0,
        "trials don't change the settings"
    );
}

async fn no_exposure_trial_for_short_exposures_or_when_turned_off(
    exposure_ms: f64,
    exposure_trial: bool,
) {
    let cfg = move |s: GuiderSettings| GuiderSettings {
        exposure_ms,
        ra_algorithm: predictive(),
        dec_algorithm: predictive(),
        ..s
    };
    let mut h = Harness::new(SimulatorScenario::good_mount(), Some(&cfg), false);
    let status = h
        .run_from_guiding(
            CoachOptions {
                trial_seconds: 30.0,
                repeat_baseline: false,
                exposure_trial,
                ..opts(&[coach_step_names::TRIALS])
            },
            None,
            None,
            true,
        )
        .await;

    let ids: Vec<&str> = status.trials.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, [coach_trial_ids::A]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_exposure_trial_for_short_exposures_or_when_turned_off_1000_true() {
    no_exposure_trial_for_short_exposures_or_when_turned_off(1000.0, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_exposure_trial_for_short_exposures_or_when_turned_off_2500_false() {
    no_exposure_trial_for_short_exposures_or_when_turned_off(2500.0, false).await;
}

macro_rules! exposure_trial_cases {
    ($($name:ident: $current:expr => [$($e:expr),*];)*) => {$(
        #[test]
        fn $name() {
            let expected: Vec<f64> = vec![$($e),*];
            assert_eq!(GuidingCoach::shorter_trial_exposures($current), expected);
        }
    )*};
}

exposure_trial_cases! {
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_1_0: 1.0 => [];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_1_4: 1.4 => [];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_1_5: 1.5 => [1.0];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_2_0: 2.0 => [1.0, 1.5];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_2_2: 2.2 => [1.0, 1.5];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_2_5: 2.5 => [1.0, 1.5];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_3_0: 3.0 => [1.0, 2.0];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_4_0: 4.0 => [1.0, 2.5];
    exposure_trials_try_1_s_and_the_middle_to_the_current_exposure_5_0: 5.0 => [1.0, 3.0];
}
