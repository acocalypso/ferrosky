// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Coach/CoachAnalysisTests.cs

//! Unit tests of the coach measurement math on synthetic data with known truth.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::collections::BTreeMap;
use std::f64::consts::PI;

use ferrosky_guide_engine::calibration::mount_transform::MountTransform;
use ferrosky_guide_engine::coach::camera_check::{self, CameraCombination, CameraFrameMeasurement};
use ferrosky_guide_engine::coach::drift_analyzer::{self, DEFAULT_SMART_MIN_MOVE_PX, DriftSample};
use ferrosky_guide_engine::coach::findings;
use ferrosky_guide_engine::coach::hooks::CoachFrame;
use ferrosky_guide_engine::coach::measurements::{TrialSample, TrialStatistics, trial_judge};
use ferrosky_guide_engine::coach::models::{
    CoachCameraCheck, CoachCameraResult, CoachDrift, CoachOptions, CoachPulse, CoachTrial,
    coach_backlash_states, coach_codes, coach_grades, coach_guided_sources, coach_severities,
    coach_step_names, coach_trial_kinds, coach_trial_states,
};
use ferrosky_guide_engine::coach::mount_response::{
    MountResponseOptions, MountResponseProcedure, MountResponseResult, PulseVerdict,
    mount_response_analyzer as mra,
};
use ferrosky_guide_engine::coach::report_builder::{self, CoachReportInput};
use ferrosky_guide_engine::core::clock::Time;
use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::param_value::{ParamMap, ParamValue};
use ferrosky_guide_engine::core::pulse_command::PulseCommand;
use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().unwrap()
}

/// .NET `DateTimeOffset.AddSeconds` (integral and fractional parts truncated to ticks).
fn add_seconds(t: Time, value: f64) -> Time {
    let integral = value.trunc();
    let fractional = value - integral;
    let ticks = (integral as i64) * 10_000_000 + (fractional * 10_000_000.0) as i64;
    t.checked_add(SignedDuration::from_nanos(ticks * 100))
        .unwrap()
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} differs from {expected} by more than {tolerance}"
    );
}

fn gauss(rng: &mut DotnetRandom) -> f64 {
    let u1 = rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * (1.0 - u1).ln()).sqrt() * (2.0 * PI * u2).cos()
}

fn series(
    seconds: f64,
    interval: f64,
    truth: impl Fn(f64) -> (f64, f64),
    noise_px: f64,
    seed: i32,
    spikes: Option<&dyn Fn(i32) -> (f64, f64)>,
) -> Vec<DriftSample> {
    let mut rng = DotnetRandom::new(seed);
    let mut list = Vec::new();
    let mut i = 0;
    let mut t = 0.0;
    while t <= seconds {
        let (ra, dec) = truth(t);
        let (sr, sd) = spikes.map_or((0.0, 0.0), |s| s(i));
        let gr = gauss(&mut rng);
        let gd = gauss(&mut rng);
        list.push(DriftSample::new(
            t,
            ra + noise_px * gr + sr,
            dec + noise_px * gd + sd,
            50.0,
        ));
        t += interval;
        i += 1;
    }

    list
}

fn analyze(
    samples: &[DriftSample],
    exposure: f64,
    scale: f64,
    dec: Option<f64>,
) -> drift_analyzer::DriftAnalysis {
    drift_analyzer::analyze(samples, exposure, scale, dec, DEFAULT_SMART_MIN_MOVE_PX).unwrap()
}

#[test]
fn seeing_is_the_high_frequency_rms_and_ignores_drift() {
    // 0.4 px white seeing per axis on top of steady drifts
    let samples = series(240.0, 2.1, |t| (0.02 * t, -0.01 * t), 0.4, 3, None);
    let a = analyze(&samples, 2.0, 1.5, Some(30.0));

    near(a.seeing_ra_px, 0.4, 0.06);
    near(a.seeing_dec_px, 0.4, 0.06);
    near(a.seeing_total_arcsec, 0.4 * 2f64.sqrt() * 1.5, 0.12);
    near(a.ra_drift_px_per_sec, 0.02, 0.002);
    near(a.dec_drift_px_per_sec, -0.01, 0.002);
    assert!(a.period_seconds.is_none(), "a straight drift has no period");
    assert!(a.gust_percent < 2.0);
}

#[test]
fn periodic_error_period_amplitude_and_rate_are_recovered() {
    // 4 px amplitude, 150 s period over 400 s (2.7 periods) plus drift and seeing
    let w = 2.0 * PI / 150.0;
    let samples = series(
        400.0,
        2.1,
        |t| (4.0 * (w * t + 0.3).sin() + 0.01 * t, 0.0),
        0.3,
        3,
        None,
    );
    let a = analyze(&samples, 2.0, 2.0, Some(0.0));

    near(a.period_seconds.unwrap(), 150.0, 5.0);
    near(a.periodic_amplitude_arcsec, 8.0, 0.6);
    near(
        a.ra_max_rate_arcsec_per_sec,
        2.0 * (4.0 * w + 0.01),
        0.1 * 2.0 * 4.0 * w,
    );
    near(a.seeing_ra_px, 0.3, 0.06); // the sinusoid does not leak into the seeing
    near(
        a.drift_limiting_exposure_seconds.unwrap(),
        a.seeing_ra_arcsec / a.ra_max_rate_arcsec_per_sec,
        1e-9,
    );

    // the published model reproduces the samples (relative to the first one) up to the seeing:
    // Ra(T) = offset + drift·T/60 + amplitude·sin(2πT/period + phase)
    let ra_model = |t: f64| {
        a.periodic_offset_arcsec.unwrap()
            + a.ra_drift_arcsec_per_min * t / 60.0
            + a.periodic_amplitude_arcsec
                * (2.0 * PI * t / a.period_seconds.unwrap() + a.periodic_phase_rad.unwrap()).sin()
    };
    let rms = (samples
        .iter()
        .map(|x| ((x.ra_px - samples[0].ra_px) * 2.0 - ra_model(x.t)).powi(2))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    assert!(
        rms < 1.2 * 0.3 * 2.0,
        "residuals are the 0.3 px seeing: {rms}"
    );
    near(a.ra_drift_arcsec_per_min, 0.01 * 60.0 * 2.0, 0.3);
}

#[test]
fn no_period_is_reported_when_the_run_covers_less_than_1_2_periods() {
    let w = 2.0 * PI / 480.0;
    let samples = series(180.0, 2.1, |t| (6.0 * (w * t).sin(), 0.0), 0.2, 3, None);
    let a = analyze(&samples, 2.0, 1.0, Some(0.0));

    assert!(a.period_seconds.is_none());
    assert!(
        a.periodic_amplitude_arcsec > 0.5,
        "peak-to-peak based amplitude is still reported"
    );
    near(a.ra_max_rate_arcsec_per_sec, 6.0 * w, 0.35 * 6.0 * w);
    assert!(a.ra_peak_to_peak_arcsec > 5.0);
}

#[test]
fn polar_alignment_error_from_dec_drift_and_assumed_declination() {
    // 0.5 px/min at 2″/px = 1″/min; at dec 60°: 3.8197 × 1 / 0.5 = 7.64′
    let samples = series(180.0, 2.1, |t| (0.0, 0.5 / 60.0 * t), 0.2, 3, None);
    let a = analyze(&samples, 2.0, 2.0, Some(60.0));
    near(a.dec_drift_arcsec_per_min, 1.0, 0.1);
    near(a.polar_alignment_error_arcmin.unwrap(), 7.64, 0.8);
    assert!(!a.declination_assumed);

    let unknown = analyze(&samples, 2.0, 2.0, None);
    assert!(unknown.declination_assumed);
    near(unknown.polar_alignment_error_arcmin.unwrap(), 3.82, 0.4); // dec 0 is assumed

    // the same limit as the guiding statistics: none near the pole
    assert!(
        analyze(&samples, 2.0, 2.0, Some(86.0))
            .polar_alignment_error_arcmin
            .is_none()
    );
    let limit = 3.8197 / (84.0 * PI / 180.0).cos();
    near(
        analyze(&samples, 2.0, 2.0, Some(84.0))
            .polar_alignment_error_arcmin
            .unwrap(),
        limit,
        0.15 * limit,
    );
}

#[test]
fn gusts_are_counted_as_large_frame_to_frame_jumps() {
    // single-frame 4 px displacements on 5 of ~115 frames: each gives two jumps (into and out of
    // the spike)
    let spikes = |i: i32| {
        if matches!(i, 20 | 40 | 60 | 80 | 100) {
            (4.0, 0.0)
        } else {
            (0.0, 0.0)
        }
    };
    let samples = series(240.0, 2.1, |_| (0.0, 0.0), 0.2, 3, Some(&spikes));
    let a = analyze(&samples, 2.0, 1.0, Some(0.0));
    assert!((5.0..=10.0).contains(&a.gust_percent), "{}", a.gust_percent);
}

#[test]
fn coach_options_are_limited() {
    let options = CoachOptions {
        drift_seconds: 36000.0,
        trial_seconds: 5000.0,
        exposure_seconds: vec![600.0, 0.001, -1.0, f64::NAN, 2.0, 2.0],
        gains: (0..25).collect(),
        ..CoachOptions::default()
    }
    .normalized();
    assert_eq!(options.drift_seconds, CoachOptions::MAX_DRIFT_SECONDS);
    assert_eq!(options.trial_seconds, CoachOptions::MAX_TRIAL_SECONDS);
    assert_eq!(
        options.exposure_seconds,
        [
            CoachOptions::MAX_EXPOSURE_SECONDS,
            CoachOptions::MIN_EXPOSURE_SECONDS,
            2.0
        ]
    );
    assert_eq!(options.gains.len(), CoachOptions::MAX_LIST_LENGTH);

    let low = CoachOptions {
        drift_seconds: 10.0,
        trial_seconds: 1.0,
        ..CoachOptions::default()
    }
    .normalized();
    assert_eq!(low.drift_seconds, 120.0);
    assert_eq!(low.trial_seconds, 30.0);
    const {
        assert!(
            CoachOptions::MAX_DRIFT_SECONDS
                >= drift_analyzer::MAX_PERIOD_SECONDS * drift_analyzer::MIN_PERIODS_COVERED
        );
    }
}

#[test]
fn min_move_follows_the_seeing_with_phd2_multipliers() {
    let samples = series(240.0, 2.1, |_| (0.0, 0.0), 0.3, 3, None);
    let a = analyze(&samples, 2.0, 1.0, Some(0.0));
    let expected_dec = (a.seeing_dec_px * 1.28 / 0.05 - 1e-9).ceil() * 0.05;
    let expected_ra = 0.1f64.max((a.seeing_ra_px * 1.28 * 0.65 / 0.05 - 1e-9).ceil() * 0.05);
    near(a.min_move_dec_px, expected_dec, 1e-9);
    near(a.min_move_ra_px, expected_ra, 1e-9);
    assert!((0.35..=0.45).contains(&a.min_move_dec_px));

    // bad data (min-move above 1.25″) falls back to the smart default
    let wild = drift_analyzer::analyze(
        &series(240.0, 2.1, |_| (0.0, 0.0), 3.0, 3, None),
        2.0,
        1.0,
        Some(0.0),
        0.25,
    )
    .unwrap();
    assert_eq!(wild.min_move_dec_px, 0.25);
}

fn camera_result(exp: f64, gain: i32, jit: f64, stars: i32, feasible: bool) -> CoachCameraResult {
    CoachCameraResult {
        exposure_seconds: exp,
        gain,
        jitter_arcsec: Some(jit),
        stars,
        feasible,
        ..CoachCameraResult::default()
    }
}

#[test]
fn camera_check_jitter_removes_linear_drift_and_selection_prefers_stars_then_short_exposure() {
    // positions on a line plus ±0.1 px alternating residuals
    let frames: Vec<CameraFrameMeasurement> = (0..6)
        .map(|i| {
            let fi = f64::from(i);
            CameraFrameMeasurement::new(
                fi * 2.0,
                true,
                100.0 + 0.5 * fi + if i % 2 == 0 { 0.1 } else { -0.1 },
                50.0 - 0.2 * fi,
                40.0,
                2.5,
                false,
            )
        })
        .collect();
    let jitter = camera_check::detrended_jitter(&frames);
    assert!(jitter < 0.15 && jitter > 0.08, "{jitter}");

    let c = CameraCombination::new(2.0, Some(50));
    let r = camera_check::evaluate(c, &frames, 6, 2.0);
    assert!(r.feasible);
    near(r.jitter_arcsec.unwrap(), 2.0 * r.jitter_px.unwrap(), 0.002);
    assert_eq!(r.gain, 50);

    let saturated: Vec<_> = frames
        .iter()
        .map(|f| CameraFrameMeasurement {
            saturated: true,
            ..*f
        })
        .collect();
    assert_eq!(
        camera_check::evaluate(c, &saturated, 6, 2.0)
            .reason
            .as_deref(),
        Some("saturated")
    );
    let low: Vec<_> = frames
        .iter()
        .map(|f| CameraFrameMeasurement { snr: 9.0, ..*f })
        .collect();
    assert_eq!(
        camera_check::evaluate(c, &low, 6, 2.0).reason.as_deref(),
        Some("lowSnr")
    );
    assert_eq!(
        camera_check::evaluate(c, &frames, 0, 2.0).reason.as_deref(),
        Some("noStar")
    );

    let results = [
        camera_result(1.0, 0, 0.30, 4, true),
        camera_result(2.0, 0, 0.21, 5, true),
        camera_result(3.0, 0, 0.20, 5, true),
        camera_result(2.0, 50, 0.215, 9, true),
        camera_result(3.0, 100, 0.10, 12, false),
    ];
    assert!(
        std::ptr::eq(
            camera_check::select_recommended(&results).unwrap(),
            &raw const results[3]
        ),
        "within 10 % of the best jitter more stars win"
    );
    let tie = [
        camera_result(3.0, 0, 0.20, 5, true),
        camera_result(2.0, 0, 0.21, 5, true),
    ];
    assert!(
        std::ptr::eq(
            camera_check::select_recommended(&tie).unwrap(),
            &raw const tie[1]
        ),
        "equal stars: the shorter exposure"
    );
    assert!(camera_check::select_recommended(&[camera_result(1.0, 0, 0.3, 1, false)]).is_none());
}

fn pulse(dir: &str, ms: i32, ratio: f64) -> CoachPulse {
    CoachPulse {
        direction: dir.to_owned(),
        duration_ms: ms,
        ratio,
        expected_arcsec: f64::from(ms) / 100.0,
        moved_arcsec: ratio * f64::from(ms) / 100.0,
    }
}

#[test]
fn pulse_response_analysis_finds_min_pulse_asymmetry_and_rate() {
    let pulses = vec![
        pulse("West", 100, 0.05),
        pulse("East", 100, 0.0),
        pulse("West", 250, 0.3),
        pulse("East", 250, 0.2),
        pulse("West", 500, 0.7),
        pulse("East", 500, 0.55),
        pulse("West", 1000, 1.1),
        pulse("East", 1000, 0.7),
        pulse("North", 100, 0.9),
        pulse("South", 100, 1.1),
        pulse("North", 1000, 1.0),
        pulse("South", 1000, 1.0),
    ];
    assert_eq!(mra::min_effective_pulse(&pulses, true, 0.0), Some(500));
    assert_eq!(mra::min_effective_pulse(&pulses, false, 0.0), Some(100));
    near(
        mra::asymmetry(&pulses, "West", "East", 500).unwrap(),
        0.9 / 0.625,
        1e-9,
    );
    near(mra::rate_ratio(&pulses, false, 500).unwrap(), 1.0, 1e-9);
    assert_eq!(
        mra::min_effective_pulse(&[pulse("East", 1000, 0.2)], true, 0.0),
        None
    );
    assert_eq!(mra::stiction_pulse(&pulses, true, 0.0), Some(500));
    assert_eq!(mra::stiction_pulse(&pulses, false, 0.0), None);

    // shrink the pulses to see the noise rule
    let small: Vec<CoachPulse> = pulses
        .iter()
        .map(|p| CoachPulse {
            expected_arcsec: p.expected_arcsec / 4.0,
            moved_arcsec: p.moved_arcsec / 4.0,
            ..p.clone()
        })
        .collect();
    let verdicts = mra::classify(&small, true, 0.5);
    assert_eq!(
        verdicts
            .iter()
            .find(|v| v.duration_ms == 100)
            .unwrap()
            .verdict,
        PulseVerdict::Inconclusive,
        "0.25″ expected is within 3σ = 0.75″"
    );
    assert_eq!(
        verdicts
            .iter()
            .find(|v| v.duration_ms == 1000)
            .unwrap()
            .verdict,
        PulseVerdict::Effective
    );
    assert_eq!(
        mra::stiction_pulse(&small, true, 0.5),
        None,
        "an inconclusive pulse is no evidence of stiction"
    );
}

#[test]
fn noisy_mount_without_stiction_gives_no_stiction() {
    for (noise, seed, seeing) in [
        (0.25, 1, None),
        (0.25, 2, Some(0.25)),
        (0.4, 3, None),
        (0.4, 4, Some(0.4)),
        (0.6, 5, None),
    ] {
        let mut mount = KinematicDecMount::new(seed);
        mount.noise_px = noise;
        let proc = procedure(
            0.0,
            MountResponseOptions {
                seeing_ra_px: seeing,
                seeing_dec_px: seeing,
                ..MountResponseOptions::default()
            },
        );
        let result = run(&mut mount, &proc, false, None);
        println!(
            "noise {noise} px seed {seed}: stiction RA {:?} Dec {:?}, min pulse {:?}/{:?}, σ {:.3}″",
            result.stiction_ra_ms,
            result.stiction_dec_ms,
            result.response.min_effective_pulse_ra_ms,
            result.response.min_effective_pulse_dec_ms,
            result.sigma_ra_arcsec
        );
        assert_eq!(result.stiction_ra_ms, None);
        assert_eq!(result.stiction_dec_ms, None);
        near(
            result.sigma_ra_arcsec,
            noise * (2.0f64 / 3.0).sqrt() * mount.pixel_scale,
            0.5 * noise * mount.pixel_scale,
        );
    }
}

#[test]
fn real_stiction_is_found_through_the_noise() {
    for seed in [1, 2, 3] {
        let mut mount = KinematicDecMount::new(seed);
        mount.ra_stiction_ms = 300.0;
        mount.noise_px = 0.25;
        let proc = procedure(
            0.0,
            MountResponseOptions {
                seeing_ra_px: Some(0.25),
                seeing_dec_px: Some(0.25),
                ..MountResponseOptions::default()
            },
        );
        let result = run(&mut mount, &proc, false, None);
        println!(
            "seed {seed}: stiction RA {:?} Dec {:?}",
            result.stiction_ra_ms, result.stiction_dec_ms
        );
        assert_eq!(
            result.stiction_ra_ms,
            Some(1000),
            "300 ms stiction leaves 500 ms pulses at 40 % of the expected move"
        );
        assert_eq!(result.stiction_dec_ms, None);
    }
}

#[test]
fn defocus_needs_both_pixels_and_arcseconds() {
    assert!(
        !camera_check::is_defocused(2.2, 3.1),
        "an undersampled guide scope shows ~2 px ≈ 7″ in focus"
    );
    assert!(
        !camera_check::is_defocused(8.0, 0.5),
        "8 px at 0.5″/px is a normal 4″ star"
    );
    assert!(camera_check::is_defocused(14.0, 0.5));
    assert!(camera_check::is_defocused(5.0, 1.5));
    assert!(
        !camera_check::is_defocused(3.01, 1.51),
        "the smoke test's 3 px / 4.5″ stars are fine"
    );
}

fn trial(id: &str, kind: &str, rms: f64, frames: i32) -> CoachTrial {
    CoachTrial {
        id: id.to_owned(),
        kind: kind.to_owned(),
        state: coach_trial_states::DONE.to_owned(),
        rms_total_arcsec: Some(rms),
        frames,
        ..CoachTrial::default()
    }
}

#[test]
fn trial_winner_must_beat_the_baseline_by_two_standard_errors() {
    // the smoke test: B 5.6 % better than A with ~100 frames each is within the noise
    let smoke = trial_judge::judge(
        &[
            trial("A", "current", 0.268, 100),
            trial("B", "suggestion", 0.253, 100),
            trial("C", "variant", 0.285, 100),
        ],
        None,
        None,
    );
    assert!(!smoke.significant);
    assert_eq!(
        smoke.winner.unwrap().id,
        "A",
        "the current settings are as good within the noise"
    );
    assert_eq!(smoke.best.unwrap().id, "B");
    near(smoke.improvement_percent.unwrap(), 5.6, 0.1);

    let clear = trial_judge::judge(
        &[
            trial("A", "current", 0.40, 100),
            trial("B", "suggestion", 0.30, 100),
        ],
        None,
        None,
    );
    assert!(clear.significant);
    assert_eq!(clear.winner.unwrap().id, "B");
    near(
        trial_judge::standard_error(&trial("A", "current", 0.4, 100), None),
        0.4 / 200f64.sqrt(),
        1e-12,
    );

    // A2 differs by 33 %: with 20 frames each that is noise, with 200 frames each it is a change
    // of conditions
    assert!(
        !trial_judge::judge(
            &[
                trial("A", "current", 0.30, 20),
                trial("A2", "currentRepeat", 0.40, 20)
            ],
            None,
            None
        )
        .conditions_changed
    );
    let changed = trial_judge::judge(
        &[
            trial("A", "current", 0.30, 200),
            trial("A2", "currentRepeat", 0.40, 200),
        ],
        None,
        None,
    );
    assert!(changed.conditions_changed);
    near(changed.conditions_change_percent.unwrap(), 33.3, 0.1);
    assert!(
        !trial_judge::judge(
            &[
                trial("A", "current", 0.30, 200),
                trial("A2", "currentRepeat", 0.36, 200)
            ],
            None,
            None
        )
        .conditions_changed,
        "20 % is below 25 %"
    );

    let no_baseline = trial_judge::judge(&[trial("B", "suggestion", 0.3, 50)], None, None);
    assert!(no_baseline.winner.is_none());
    assert_eq!(
        trial_judge::judge(
            &[
                trial("A2", "currentRepeat", 0.4, 100),
                trial("B", "suggestion", 0.3, 100)
            ],
            None,
            None
        )
        .baseline
        .unwrap()
        .id,
        "A2"
    );
}

#[test]
fn backlash_procedure_measures_the_dead_band_of_a_kinematic_mount_without_bias() {
    for backlash_ms in [0.0, 450.0, 1500.0, 3200.0] {
        let mut mount = KinematicDecMount::new(11);
        mount.backlash_ms = backlash_ms;
        mount.noise_px = 0.05;
        let proc = procedure(0.0, MountResponseOptions::default());
        let result = run(&mut mount, &proc, false, None);
        let r = &result.response;
        println!(
            "true {backlash_ms} ms -> {:?} ms ({:?}), points {}",
            r.backlash_ms,
            r.backlash_state,
            r.backlash_points.len()
        );
        if backlash_ms == 0.0 {
            assert_eq!(
                r.backlash_state.as_deref(),
                Some(coach_backlash_states::NONE)
            );
            assert!(r.backlash_ms.unwrap() < 50.0);
        } else {
            assert_eq!(
                r.backlash_state.as_deref(),
                Some(coach_backlash_states::MEASURED)
            );
            near(r.backlash_ms.unwrap(), backlash_ms, 40.0); // the method has no systematic bias
            let arcsec = backlash_ms * mount.dec_rate * mount.pixel_scale;
            near(r.backlash_arcsec.unwrap(), arcsec, 0.05 * arcsec + 0.1);
        }

        assert_ne!(r.backlash_points, []);
        assert_eq!(r.min_effective_pulse_ra_ms, Some(100));
        assert_eq!(
            r.min_effective_pulse_dec_ms,
            Some(100),
            "Dec response pulses are measured with the gear engaged"
        );
        near(r.rate_ratio_ra.unwrap(), 1.0, 0.05);
        near(r.rate_ratio_dec.unwrap(), 1.0, 0.05);
        near(r.asymmetry_dec.unwrap(), 1.0, 0.1);
        assert!(mount.x.abs() < 1.5, "the star is recentred");
        assert!(mount.y.abs() < 1.5);
    }
}

#[test]
fn reversal_test_measures_the_smaller_slack_of_reversals_after_small_moves() {
    // soft slack: a reversal loses 300 ms plus half the preceding travel (up to 1400 ms). After
    // the long North series the first South pulses lose 1000 ms. Alternating pulses of P lose
    // 300 + P/2 and start to move the star above P = 300 / (1 − 0.5) = 600 ms
    let mut mount = KinematicDecMount::new(11);
    mount.soft_fraction = 0.5;
    mount.soft_base_ms = 300.0;
    mount.soft_max_travel_ms = 1400.0;
    mount.noise_px = 0.05;
    let proc = procedure(0.0, MountResponseOptions::default());
    let mut live: Vec<(Option<String>, Option<f64>)> = Vec::new();
    let mut on_frame = |p: &MountResponseProcedure| {
        let s = p.snapshot();
        live.push((s.backlash_state, s.backlash_ms));
    };
    let r = run(&mut mount, &proc, false, Some(&mut on_frame)).response;
    println!(
        "large move {:?} ms, guiding {:?} ms, reversal onset {:?} ms",
        r.large_move_backlash_ms, r.backlash_ms, r.reversal_pulse_ms
    );

    assert_eq!(
        r.backlash_state.as_deref(),
        Some(coach_backlash_states::MEASURED)
    );
    near(r.large_move_backlash_ms.unwrap(), 1000.0, 50.0);
    assert!(
        r.reversal_pulse_ms.unwrap() < 900,
        "an earlier ladder step moved the star"
    );
    assert_ne!(r.reversal_moves, []);
    near(r.backlash_ms.unwrap(), 600.0, 100.0);

    // the live status never shows the large-move value as the result: no value while measuring,
    // then the final one
    let measuring = Some(coach_backlash_states::MEASURING.to_owned());
    assert!(live.iter().any(|x| x.0 == measuring));
    assert!(
        live.iter()
            .filter(|x| x.0 == measuring)
            .all(|x| x.1.is_none())
    );
    assert!(
        live.iter()
            .filter(|x| x.1.is_some())
            .all(|x| x.1 == r.backlash_ms)
    );
}

#[test]
fn frames_exposed_during_a_pulse_do_not_bias_the_measured_moves() {
    // every second pulse is followed by a frame that began its exposure during the pulse and
    // shows half the move
    let mut mount = KinematicDecMount::new(11);
    mount.backlash_ms = 450.0;
    mount.noise_px = 0.03;
    let proc = procedure(0.0, MountResponseOptions::default());
    let r = run(&mut mount, &proc, true, None).response;

    near(r.rate_ratio_ra.unwrap(), 1.0, 0.05);
    near(r.rate_ratio_dec.unwrap(), 1.0, 0.05);
    near(r.large_move_backlash_ms.unwrap(), 450.0, 40.0);
    near(r.backlash_ms.unwrap(), 450.0, 40.0); // a hard dead band: no ladder step below it moves the star
}

fn rig_result(
    exposure: f64,
    gain: i32,
    jitter_px: f64,
    frames: i32,
    stars: i32,
    feasible: bool,
) -> CoachCameraResult {
    CoachCameraResult {
        exposure_seconds: exposure,
        gain,
        frames,
        snr: Some(100.0),
        hfd: Some(2.5),
        stars,
        jitter_px: Some(jitter_px),
        jitter_arcsec: Some(jitter_px * 3.1),
        feasible,
        reason: if feasible {
            None
        } else {
            Some(camera_check::REASON_SATURATED.to_owned())
        },
        ..CoachCameraResult::default()
    }
}

#[test]
fn camera_recommendation_keeps_the_current_settings_unless_a_change_is_justified() {
    let r = |e: f64, g: i32, j: f64| rig_result(e, g, j, 5, 12, true);
    // the rig's 2026-09-29 camera check: 9 combinations of 5 frames, jitter 0.07–0.21 px without a
    // trend
    let rig = vec![
        r(1.0, 50, 0.129),
        r(2.0, 50, 0.144),
        r(3.0, 50, 0.098),
        r(1.0, 25, 0.12),
        r(2.0, 25, 0.15),
        r(3.0, 25, 0.185),
        r(1.0, 75, 0.209),
        r(2.0, 75, 0.072),
        r(3.0, 75, 0.14),
    ];
    let current = &rig[1];
    assert_eq!(
        camera_check::select_recommended(&rig).unwrap().gain,
        75,
        "gain 75 had the lowest jitter"
    );
    assert!(
        std::ptr::eq(
            camera_check::recommend(&rig, Some(current)).unwrap(),
            current
        ),
        "half the jitter of 5 frames, the best of 9, is not significant"
    );

    // a clearly steadier combination measured with enough frames is recommended
    let pair = [
        rig_result(0.5, 50, 0.5, 12, 12, true),
        rig_result(2.0, 50, 0.15, 12, 12, true),
    ];
    assert!(std::ptr::eq(
        camera_check::recommend(&pair, Some(&pair[0])).unwrap(),
        &raw const pair[1]
    ));

    // infeasible current settings, or too few stars for multi-star, always take the
    // recommendation
    let sat = [rig_result(2.0, 50, 0.1, 5, 12, false), r(1.0, 25, 0.14)];
    assert!(std::ptr::eq(
        camera_check::recommend(&sat, Some(&sat[0])).unwrap(),
        &raw const sat[1]
    ));
    let few = [
        rig_result(1.0, 50, 0.13, 5, 2, true),
        rig_result(2.0, 50, 0.13, 5, 8, true),
    ];
    assert!(std::ptr::eq(
        camera_check::recommend(&few, Some(&few[0])).unwrap(),
        &raw const few[1]
    ));
}

#[test]
fn upper_normal_quantile_matches_the_table() {
    near(camera_check::upper_normal_quantile(0.05), 1.645, 0.001);
    near(camera_check::upper_normal_quantile(0.025), 1.960, 0.001);
    near(camera_check::upper_normal_quantile(0.00625), 2.498, 0.001);
}

#[test]
fn response_procedure_detects_stiction_asymmetry_and_corrects_dec_drift() {
    let mut mount = KinematicDecMount::new(11);
    mount.backlash_ms = 800.0;
    mount.ra_stiction_ms = 200.0;
    mount.east_efficiency = 0.5;
    mount.south_efficiency = 0.6;
    mount.dec_drift_px_per_sec = 0.03;
    mount.noise_px = 0.03;
    let proc = procedure(mount.dec_drift_px_per_sec, MountResponseOptions::default());
    let result = run(&mut mount, &proc, false, None);
    let r = &result.response;
    assert_eq!(
        r.min_effective_pulse_ra_ms,
        Some(1000),
        "200 ms stiction plus a half-speed East leaves 500 ms pulses below 50 %"
    );
    near(r.asymmetry_ra.unwrap(), 0.8 / 0.4, 0.2);
    // the dead band (800 ms at the North rate) takes 800 / 0.6 ms of the slower South pulses
    near(r.large_move_backlash_ms.unwrap(), 800.0 / 0.6, 70.0);
    near(
        r.large_move_backlash_arcsec.unwrap(),
        800.0 * mount.dec_rate * mount.pixel_scale,
        0.4,
    );
    // the guiding value lies below the large-move one
    let b = r.backlash_ms.unwrap();
    assert!((0.0..=r.large_move_backlash_ms.unwrap()).contains(&b));
    near(r.asymmetry_dec.unwrap(), 1.0 / 0.6, 0.15);
    assert!(!result.star_lost);
}

fn ar1(n: usize, rho: f64, sigma: f64, rng: &mut DotnetRandom) -> Vec<f64> {
    let mut list = Vec::with_capacity(n);
    let mut x = sigma * gauss(rng);
    for _ in 0..n {
        list.push(x);
        x = rho * x + (1.0 - rho * rho).sqrt() * sigma * gauss(rng);
    }

    list
}

fn to_trial(id: &str, kind: &str, s: &TrialStatistics) -> CoachTrial {
    CoachTrial {
        id: id.to_owned(),
        kind: kind.to_owned(),
        state: coach_trial_states::DONE.to_owned(),
        frames: s.frames,
        rms_total_arcsec: Some(s.rms_total_arcsec),
        rms_ra_arcsec: Some(s.rms_ra_arcsec),
        rms_dec_arcsec: Some(s.rms_dec_arcsec),
        ..CoachTrial::default()
    }
}

fn ar1_trial(
    id: &str,
    kind: &str,
    n: usize,
    rho: f64,
    sigma: f64,
    rng: &mut DotnetRandom,
) -> (CoachTrial, TrialStatistics) {
    let ra = ar1(n, rho, sigma, rng);
    let dec = ar1(n, rho, sigma, rng);
    let samples: Vec<TrialSample> = (0..n)
        .map(|i| TrialSample::new(i as f64 * 2.0, ra[i], dec[i], 50.0, None))
        .collect();
    let stats = TrialStatistics::compute(&samples, 1.0).unwrap();
    (to_trial(id, kind, &stats), stats)
}

fn neff(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

#[test]
fn autocorrelated_trials_with_equal_rms_rarely_produce_a_winner() {
    let mut winners = 0;
    let mut naive_winners = 0;
    let mut rho_sum = 0.0;
    for seed in 0..200 {
        let mut rng = DotnetRandom::new(seed);
        let a = ar1_trial("A", coach_trial_kinds::CURRENT, 100, 0.7, 0.5, &mut rng);
        let b = ar1_trial("B", coach_trial_kinds::SUGGESTION, 100, 0.7, 0.5, &mut rng);
        rho_sum += a.1.rho_ra;
        let n = neff(&[("A", a.1.effective_frames), ("B", b.1.effective_frames)]);
        let trials = [a.0.clone(), b.0.clone()];
        if trial_judge::judge(&trials, Some(&n), None).significant {
            winners += 1;
        }

        if trial_judge::judge(&trials, None, None).significant {
            naive_winners += 1;
        }
    }

    println!(
        "mean ρ {:.2}; false winners {winners}/200 (frame-count rule: {naive_winners}/200)",
        rho_sum / 200.0
    );
    assert!(
        winners <= 10,
        "equal trials must produce a winner in at most 5 % of the seeds"
    );
    assert!(
        naive_winners > winners,
        "ignoring the autocorrelation overstates the significance"
    );
}

#[test]
fn a_truly_better_trial_still_wins() {
    // deterministic, uncorrelated errors (lag-1 autocorrelation ≤ 0): B has 30 % lower RMS over
    // 100 frames
    let pattern = [1.0, 1.0, -1.0, -1.0];
    let series = |amplitude: f64| -> Vec<TrialSample> {
        (0..100)
            .map(|i: usize| {
                TrialSample::new(
                    i as f64 * 2.0,
                    amplitude * pattern[i % 4],
                    amplitude * pattern[(i + 1) % 4],
                    50.0,
                    None,
                )
            })
            .collect()
    };
    let sa = TrialStatistics::compute(&series(0.5), 1.0).unwrap();
    let sb = TrialStatistics::compute(&series(0.35), 1.0).unwrap();
    assert!(sa.effective_frames > 95.0, "hardly any autocorrelation");
    let verdict = trial_judge::judge(
        &[
            to_trial("A", coach_trial_kinds::CURRENT, &sa),
            to_trial("B", coach_trial_kinds::SUGGESTION, &sb),
        ],
        Some(&neff(&[
            ("A", sa.effective_frames),
            ("B", sb.effective_frames),
        ])),
        None,
    );
    assert!(verdict.significant);
    assert_eq!(verdict.winner.unwrap().id, "B");
    near(verdict.improvement_percent.unwrap(), 30.0, 0.1);

    // random independent errors: the 30 % improvement is found in most runs
    let mut wins = 0;
    for seed in 0..200 {
        let mut rng = DotnetRandom::new(1000 + seed);
        let a = ar1_trial("A", coach_trial_kinds::CURRENT, 100, 0.0, 0.5, &mut rng);
        let b = ar1_trial("B", coach_trial_kinds::SUGGESTION, 100, 0.0, 0.35, &mut rng);
        let n = neff(&[("A", a.1.effective_frames), ("B", b.1.effective_frames)]);
        if trial_judge::judge(&[a.0, b.0], Some(&n), None).significant {
            wins += 1;
        }
    }

    println!("30 % better trial won {wins}/200 (independent frames)");
    assert!(wins >= 160);

    // moderately correlated errors (ρ = 0.5, 120 frames): still found in most runs (~90 %)
    let mut correlated_wins = 0;
    for seed in 0..200 {
        let mut rng = DotnetRandom::new(5000 + seed);
        let a = ar1_trial("A", coach_trial_kinds::CURRENT, 120, 0.5, 0.5, &mut rng);
        let b = ar1_trial("B", coach_trial_kinds::SUGGESTION, 120, 0.5, 0.35, &mut rng);
        let n = neff(&[("A", a.1.effective_frames), ("B", b.1.effective_frames)]);
        if trial_judge::judge(&[a.0, b.0], Some(&n), None).significant {
            correlated_wins += 1;
        }
    }

    println!("30 % better trial won {correlated_wins}/200 (ρ = 0.5, 120 frames)");
    assert!(correlated_wins >= 160);
}

#[test]
fn cloud_noise_is_the_centroid_noise_beyond_the_usual_scatter() {
    let series = |sigma: &dyn Fn(i32) -> Option<f64>| -> Vec<TrialSample> {
        (0..100)
            .map(|i| TrialSample::new(f64::from(i) * 2.0, 0.1, -0.1, 50.0, sigma(i)))
            .collect()
    };

    assert_eq!(
        TrialStatistics::compute(&series(&|_| None), 1.5)
            .unwrap()
            .cloud_noise_arcsec,
        0.0,
        "no per-frame σ"
    );
    assert_eq!(
        TrialStatistics::compute(&series(&|i| Some(0.05 + 0.02 * f64::from(i % 3))), 1.5)
            .unwrap()
            .cloud_noise_arcsec,
        0.0,
        "usual scatter"
    );

    // 30 frames at 0.3 px under the median's 0.05 px: their σ² beyond 1.5² × 0.05², averaged over
    // all 100, on both axes
    let expected = (2.0 * 30.0 * (0.09 - 2.25 * 0.0025) / 100.0f64).sqrt() * 1.5;
    near(
        TrialStatistics::compute(&series(&|i| Some(if i < 30 { 0.3 } else { 0.05 })), 1.5)
            .unwrap()
            .cloud_noise_arcsec,
        expected,
        1e-12,
    );
    near(
        TrialStatistics::compute(
            &series(&|i| {
                if i < 30 {
                    Some(0.3)
                } else if i < 50 {
                    None
                } else {
                    Some(0.05)
                }
            }),
            1.5,
        )
        .unwrap()
        .cloud_noise_arcsec,
        expected,
        1e-12,
    ); // frames without σ count as usual ones
}

// 120 frames of AR(1) errors (ρ = 0.5) measured with a faint star's centroid noise (0.05 px,
// 0.4 px when cloudy), σ reported
fn cloudy_trial(
    id: &str,
    kind: &str,
    sigma: f64,
    cloudy: impl Fn(usize) -> bool,
    rng: &mut DotnetRandom,
) -> (CoachTrial, TrialStatistics) {
    let ra = ar1(120, 0.5, sigma, rng);
    let dec = ar1(120, 0.5, sigma, rng);
    let samples: Vec<TrialSample> = (0..120)
        .map(|i| {
            let c = if cloudy(i) { 0.4 } else { 0.05 };
            let gr = gauss(rng);
            let gd = gauss(rng);
            let gs = gauss(rng);
            TrialSample::new(
                i as f64 * 2.0,
                ra[i] + c * gr,
                dec[i] + c * gd,
                50.0,
                Some(c * (1.0 + 0.1 * gs)),
            )
        })
        .collect();
    let stats = TrialStatistics::compute(&samples, 1.0).unwrap();
    (to_trial(id, kind, &stats), stats)
}

#[test]
fn a_cloud_over_the_baseline_makes_no_winner() {
    // equal settings, but thin clouds over a third of A's frames: the centroid noise of the faint
    // star grows 8×
    let mut winners = 0;
    let mut winners_without_m3 = 0;
    let mut better_wins = 0;
    let mut better_wins_clear = 0;
    for seed in 0..200 {
        let mut rng = DotnetRandom::new(7000 + seed);
        let a = cloudy_trial(
            "A",
            coach_trial_kinds::CURRENT,
            0.25,
            |i| (30..70).contains(&i),
            &mut rng,
        );
        let clear = cloudy_trial("A", coach_trial_kinds::CURRENT, 0.25, |_| false, &mut rng);
        let b = cloudy_trial(
            "B",
            coach_trial_kinds::SUGGESTION,
            0.25,
            |_| false,
            &mut rng,
        );
        let better = cloudy_trial(
            "B",
            coach_trial_kinds::SUGGESTION,
            0.175,
            |_| false,
            &mut rng,
        );
        let wins = |baseline: &(CoachTrial, TrialStatistics),
                    alternative: &(CoachTrial, TrialStatistics),
                    m3: bool| {
            let n = neff(&[
                ("A", baseline.1.effective_frames),
                ("B", alternative.1.effective_frames),
            ]);
            let clouds = neff(&[
                ("A", baseline.1.cloud_noise_arcsec),
                ("B", alternative.1.cloud_noise_arcsec),
            ]);
            trial_judge::judge(
                &[baseline.0.clone(), alternative.0.clone()],
                Some(&n),
                if m3 { Some(&clouds) } else { None },
            )
            .significant
        };
        winners += i32::from(wins(&a, &b, true));
        winners_without_m3 += i32::from(wins(&a, &b, false));
        better_wins += i32::from(wins(&a, &better, true));
        better_wins_clear += i32::from(wins(&clear, &better, true));
    }

    println!(
        "false winners {winners}/200 ({winners_without_m3}/200 without the cloud noise); a 30 % better B won {better_wins}/200 ({better_wins_clear}/200 against a clear baseline)"
    );
    assert!(winners_without_m3 > 100);
    assert!(winners <= 10);
    assert!(
        better_wins > better_wins_clear * 3 / 4,
        "a better trial still wins in most runs"
    );
}

#[test]
fn effective_frames_follow_the_lag_one_autocorrelation() {
    near(
        trial_judge::effective_frames(100, 0.7),
        100.0 * 0.51 / 1.49,
        1e-9,
    );
    assert_eq!(
        trial_judge::effective_frames(100, -0.4),
        100.0,
        "negative autocorrelation is clamped to 0"
    );
    near(
        trial_judge::effective_frames(100, 0.99),
        100.0 * (1.0 - 0.9025) / 1.9025,
        1e-9,
    ); // clamped to 0.95
    assert!(trial_judge::lag_one_autocorrelation(&[1.0, -1.0, 1.0, -1.0, 1.0, -1.0]) < -0.5);
    let mut rng = DotnetRandom::new(3);
    near(
        trial_judge::lag_one_autocorrelation(&ar1(5000, 0.7, 1.0, &mut rng)),
        0.7,
        0.05,
    );

    // conditionsChanged uses the effective frames too: 33 % with strongly correlated 200-frame
    // trials is noise
    let pair = [
        trial("A", "current", 0.30, 200),
        trial("A2", "currentRepeat", 0.40, 200),
    ];
    assert!(trial_judge::judge(&pair, None, None).conditions_changed);
    let n = neff(&[
        ("A", trial_judge::effective_frames(200, 0.9)),
        ("A2", trial_judge::effective_frames(200, 0.9)),
    ]);
    assert!(!trial_judge::judge(&pair, Some(&n), None).conditions_changed);
}

fn params(p: &[(&str, ParamValue)]) -> ParamMap {
    p.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one upstream scenario verifies the same report's grade, budget and ordered actions"
)]
fn report_grade_budget_and_ranking() {
    assert_eq!(
        report_builder::grade(Some(0.4), Some(1.0)).0,
        coach_grades::EXCELLENT
    );
    assert_eq!(
        report_builder::grade(Some(0.6), Some(1.0)).0,
        coach_grades::GOOD
    );
    assert_eq!(
        report_builder::grade(Some(0.9), Some(1.0)).0,
        coach_grades::FAIR
    );
    assert_eq!(
        report_builder::grade(Some(1.2), Some(1.0)).0,
        coach_grades::POOR
    );
    assert_eq!(
        report_builder::grade(Some(0.9), Some(2.0)),
        (coach_grades::EXCELLENT, Some(0.45))
    );
    assert_eq!(
        report_builder::grade(Some(0.9), None),
        (coach_grades::FAIR, Some(0.9)),
        "no imaging scale: graded by arcsec"
    );
    assert_eq!(
        report_builder::grade(None, Some(1.0)).0,
        coach_grades::UNKNOWN
    );

    let ts = t0();
    let found = vec![
        findings::create(
            coach_codes::DRIFT_POLAR_ALIGNMENT,
            coach_step_names::DRIFT,
            coach_severities::WARNING,
            ts,
            Some(params(&[("arcmin", 7.0.into())])),
            Some(0.05),
            None,
            None,
            None,
        ),
        findings::create(
            coach_codes::RESPONSE_DEC_BACKLASH,
            coach_step_names::MOUNT_RESPONSE,
            coach_severities::WARNING,
            ts,
            Some(params(&[("ms", 1500.0.into())])),
            Some(0.4),
            None,
            None,
            None,
        ),
        findings::create(
            coach_codes::RESPONSE_RATE_MISMATCH,
            coach_step_names::MOUNT_RESPONSE,
            coach_severities::WARNING,
            ts,
            Some(params(&[("axis", "Dec".into()), ("ratio", 0.6.into())])),
            None,
            None,
            Some("Dec"),
            None,
        ),
        findings::create(
            coach_codes::DRIFT_SEEING,
            coach_step_names::DRIFT,
            coach_severities::GOOD,
            ts,
            Some(params(&[("rmsArcsec", 0.5.into())])),
            None,
            None,
            None,
            None,
        ),
    ];
    let (report, report_findings) = report_builder::build(&CoachReportInput {
        id: "r1".to_owned(),
        timestamp: t0(),
        pixel_scale: 1.5,
        imaging_scale: Some(1.2),
        findings: found,
        drift: Some(CoachDrift {
            seeing_total_arcsec: Some(0.5),
            ..CoachDrift::default()
        }),
        camera: Some(CoachCameraCheck {
            recommended: Some(CoachCameraResult {
                hfd: Some(2.355),
                snr: Some(20.0),
                ..CoachCameraResult::default()
            }),
            ..CoachCameraCheck::default()
        }),
        trials: vec![
            CoachTrial {
                id: "A".to_owned(),
                kind: coach_trial_kinds::CURRENT.to_owned(),
                state: coach_trial_states::DONE.to_owned(),
                rms_total_arcsec: Some(1.3),
                rms_ra_arcsec: Some(1.0),
                rms_dec_arcsec: Some(0.83),
                ..CoachTrial::default()
            },
            CoachTrial {
                id: "B".to_owned(),
                kind: coach_trial_kinds::SUGGESTION.to_owned(),
                state: coach_trial_states::DONE.to_owned(),
                rms_total_arcsec: Some(1.1),
                rms_ra_arcsec: Some(0.8),
                rms_dec_arcsec: Some(0.75),
                ..CoachTrial::default()
            },
        ],
        ..CoachReportInput::default()
    });

    assert_eq!(report.guided_source, coach_guided_sources::TRIALS);
    assert_eq!(report.guided_rms_arcsec, Some(1.1));
    let noise = 2f64.sqrt() / 20.0 * 1.5;
    near(report.centroid_noise_arcsec.unwrap(), noise, 1e-3);
    let mount = (1.1f64 * 1.1 - 0.25 - noise.powi(2)).sqrt();
    near(report.mount_arcsec.unwrap(), mount, 1e-3);
    assert_eq!(
        report.grade,
        coach_grades::FAIR,
        "1.1″ / 1.2″ per px = 0.92"
    );
    near(report.grade_ratio.unwrap(), 1.1 / 1.2, 1e-3);
    assert_eq!(
        report_findings
            .iter()
            .filter(|f| f.code == coach_codes::REPORT_MOUNT_LIMITED)
            .count(),
        1
    );
    assert_ne!(report.night, "");

    // rate mismatch impact estimated from the Dec RMS: |1 − 0.6| × 0.75 = 0.3
    near(
        report
            .findings
            .iter()
            .find(|f| f.code == coach_codes::RESPONSE_RATE_MISMATCH)
            .unwrap()
            .impact_arcsec
            .unwrap(),
        0.3,
        1e-3,
    );
    assert_eq!(
        report.actions,
        [
            "response.decBacklash",
            "response.rateMismatch:Dec",
            "report.mountLimited",
            "drift.polarAlignment"
        ]
    );
}

// ------------------------------------------------------------------------------ test support

fn procedure(dec_drift: f64, options: MountResponseOptions) -> MountResponseProcedure {
    MountResponseProcedure::new(0.0, dec_drift, options, None)
}

/// `early_frames`: after every second pulse the camera delivers a frame whose exposure began
/// during the pulse (arriving 2 s after the previous one, showing half the move) before the
/// regular one. `on_frame`: called after every regular frame (live status checks).
fn run(
    mount: &mut KinematicDecMount,
    proc: &MountResponseProcedure,
    early_frames: bool,
    mut on_frame: Option<&mut dyn FnMut(&MountResponseProcedure)>,
) -> MountResponseResult {
    let transform = MountTransform::new(0.0, PI / 2.0, mount.ra_rate, mount.dec_rate);
    let pixel_scale = mount.pixel_scale;
    let frame = |time: f64, x: f64, y: f64| {
        let mut f = CoachFrame::new(transform);
        f.time = add_seconds(t0(), time);
        f.star_found = true;
        f.star_position = GuidePoint::new(500.0 + x, 400.0 + y);
        f.mount_offset = GuidePoint::new(x, y);
        f.mount_position = GuidePoint::new(x, y);
        f.snr = 50.0;
        f.frame_width = 1000;
        f.frame_height = 800;
        f.search_region = 15;
        f.pixel_scale = pixel_scale;
        f.exposure_ms = 2000.0;
        f.max_ra_duration_ms = 2500;
        f.max_dec_duration_ms = 2500;
        f
    };

    let mut t = 0.0;
    let mut pulse_count = 0;
    let mut pulses: Vec<PulseCommand> = Vec::new();
    let mut i = 0;
    while i < 1000 && !proc.completion().is_completed() {
        if !pulses.is_empty() && early_frames && {
            let odd = pulse_count % 2 == 1;
            pulse_count += 1;
            odd
        } {
            let (x0, y0) = (mount.x, mount.y);
            for p in &pulses {
                mount.apply(*p);
            }

            assert!(
                proc.on_frame(&frame(t + 2.0, x0.midpoint(mount.x), y0.midpoint(mount.y)))
                    .is_empty(),
                "a frame exposed during the pulse is not used"
            );
            t += f64::from(pulses.iter().map(|p| p.duration_ms).sum::<i32>()) / 1000.0;
            pulses.clear();
        }

        for p in &pulses {
            mount.apply(*p);
            t += f64::from(p.duration_ms) / 1000.0;
        }

        t += 2.0;
        mount.drift_to(t);
        let (x, y) = mount.observe();
        pulses = proc.on_frame(&frame(t, x, y));
        if let Some(cb) = on_frame.as_mut() {
            cb(proc);
        }
        i += 1;
    }

    assert!(proc.completion().is_completed(), "the procedure terminates");
    proc.completion().result().unwrap()
}

/// Kinematic mount in mount-axis px: Dec backlash (dead band in pulse ms), RA stiction and East
/// efficiency, Dec drift.
struct KinematicDecMount {
    rng: DotnetRandom,
    play: f64,
    last_t: f64,
    ra_rate: f64,
    dec_rate: f64,
    pixel_scale: f64,
    backlash_ms: f64,
    ra_stiction_ms: f64,
    east_efficiency: f64,
    south_efficiency: f64,
    dec_drift_px_per_sec: f64,
    noise_px: f64,
    /// Soft slack instead of the dead band (when > 0): a reversal loses `soft_base_ms` plus this
    /// fraction of the motor travel in the previous direction (up to `soft_max_travel_ms`).
    soft_fraction: f64,
    soft_base_ms: f64,
    soft_max_travel_ms: f64,
    x: f64,
    y: f64,
    soft_direction: Option<GuideDirection>,
    soft_travel: f64,
    soft_loss: f64,
}

impl KinematicDecMount {
    fn new(seed: i32) -> Self {
        Self {
            rng: DotnetRandom::new(seed),
            play: 0.0,
            last_t: 0.0,
            ra_rate: 0.005,
            dec_rate: 0.005,
            pixel_scale: 1.5,
            backlash_ms: 0.0,
            ra_stiction_ms: 0.0,
            east_efficiency: 1.0,
            south_efficiency: 1.0,
            dec_drift_px_per_sec: 0.0,
            noise_px: 0.0,
            soft_fraction: 0.0,
            soft_base_ms: 0.0,
            soft_max_travel_ms: 0.0,
            x: 0.0,
            y: 0.0,
            soft_direction: None,
            soft_travel: 0.0,
            soft_loss: 0.0,
        }
    }

    fn apply(&mut self, p: PulseCommand) {
        if self.soft_fraction > 0.0
            && matches!(p.direction, GuideDirection::North | GuideDirection::South)
        {
            self.apply_soft(p);
            return;
        }

        let ms = f64::from(p.duration_ms);
        match p.direction {
            GuideDirection::East => {
                self.x += self.ra_rate * self.east_efficiency * (ms - self.ra_stiction_ms).max(0.0);
            }
            GuideDirection::West => self.x -= self.ra_rate * (ms - self.ra_stiction_ms).max(0.0),
            GuideDirection::North => {
                let take = ms.min(self.backlash_ms - self.play);
                self.play += take;
                self.y += self.dec_rate * (ms - take);
            }
            GuideDirection::South => {
                // the motor turns slower South: the dead band takes longer to cross, the move is
                // slower
                let motor_ms = ms * self.south_efficiency;
                let take = motor_ms.min(self.play);
                self.play -= take;
                self.y -= self.dec_rate * (motor_ms - take);
            }
        }
    }

    fn apply_soft(&mut self, p: PulseCommand) {
        if let Some(last) = self.soft_direction
            && last != p.direction
        {
            self.soft_loss = self.soft_base_ms
                + self.soft_fraction * self.soft_travel.min(self.soft_max_travel_ms);
            self.soft_travel = 0.0;
        }

        self.soft_direction = Some(p.direction);
        let motor_ms = f64::from(p.duration_ms)
            * if p.direction == GuideDirection::South {
                self.south_efficiency
            } else {
                1.0
            };
        let take = motor_ms.min(self.soft_loss);
        self.soft_loss -= take;
        self.soft_travel += motor_ms;
        self.y += if p.direction == GuideDirection::North {
            1.0
        } else {
            -1.0
        } * self.dec_rate
            * (motor_ms - take);
    }

    fn drift_to(&mut self, t: f64) {
        self.y += self.dec_drift_px_per_sec * (t - self.last_t);
        self.last_t = t;
    }

    fn observe(&mut self) -> (f64, f64) {
        let gx = gauss(&mut self.rng);
        let gy = gauss(&mut self.rng);
        (self.x + self.noise_px * gx, self.y + self.noise_px * gy)
    }
}
