// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/MultiStar/MeasurementUncertaintyTests.cs

//! Port of `MultiStar/MeasurementUncertaintyTests.cs`: the per-frame centroid uncertainty, the
//! model, its cap, the multi-star combination and its truth.

#![allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    reason = "x/y/n names and the 0.5 * (a + b) expressions of the C# tests"
)]

mod support;

use ferrosky_guide_engine::core::{GuidePoint, IntRect};
use ferrosky_guide_engine::multi_star::measurement_uncertainty::{
    MAX_SIGMA_PX, MeasurementUncertainty,
};
use ferrosky_guide_engine::multi_star::{
    MultiStarFrameResult, StarSnapshot, TrackedStarInfo, TrackedStarStatus, TrackerOutcome,
};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::simulation::config::{SimStar, TransparencyWindow};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::stars::{Star, StarFindMode, StarFindResult};
use support::sim_test_helpers::assert_approx;
use support::star_field_renderer::{PsfShape, StarFieldRenderer, SyntheticStar};

fn sigma(hfd: f64, snr: f64) -> f64 {
    MeasurementUncertainty::star_sigma_px(hfd, snr, StarFindMode::Centroid).unwrap()
}

fn snapshot(hfd: f64, snr: f64) -> StarSnapshot {
    StarSnapshot {
        position: GuidePoint::new(100.0, 100.0),
        mass: 1000.0,
        snr,
        hfd,
        peak_value: 1000,
        result: StarFindResult::Ok,
    }
}

fn info(index: i32, star: StarSnapshot, status: TrackedStarStatus, weight: f64) -> TrackedStarInfo {
    TrackedStarInfo {
        index,
        star,
        reference_point: star.position,
        status,
        weight,
        displacement: GuidePoint::new(0.1, 0.1),
        miss_count: 0,
        zero_count: 0,
    }
}

fn result(
    outcome: TrackerOutcome,
    primary: StarSnapshot,
    stars: Vec<TrackedStarInfo>,
    refined: bool,
) -> MultiStarFrameResult {
    let mut r = MultiStarFrameResult::new(
        outcome,
        primary,
        StarFindResult::Ok,
        GuidePoint::new(0.1, 0.1),
        stars,
    );
    r.refined = refined;
    r
}

fn frame_sigma(r: &MultiStarFrameResult) -> Option<f64> {
    MeasurementUncertainty::frame_sigma_px(r, StarFindMode::Centroid)
}

#[test]
fn grows_with_the_star_size_and_the_noise() {
    let mut previous = 0.0;
    for hfd in [1.5, 2.0, 3.0, 5.0, 8.0] {
        let s = sigma(hfd, 20.0);
        assert!(s > previous);
        previous = s;
    }

    previous = f64::MAX;
    for snr in [3.0, 5.0, 10.0, 30.0, 100.0, 300.0] {
        let s = sigma(3.0, snr);
        assert!(s < previous);
        previous = s;
    }

    // bright: the Gaussian centroid term HFD / (2.355 * SNR); faint: PHD2's threshold adds as much
    // again at SNR 24
    assert_approx(sigma(2.355, 1000.0), 0.001, 0.0001);
    assert_approx(sigma(3.0, 24.0), 2.0 * 3.0 / 24.0 * 0.42, 0.01);
}

fn without_snr_or_size(hfd: f64, snr: f64) {
    assert_eq!(
        MeasurementUncertainty::star_sigma_px(hfd, snr, StarFindMode::Centroid),
        None
    );
    assert_eq!(
        MeasurementUncertainty::star_sigma_px(hfd, snr, StarFindMode::Peak),
        None
    );
}

#[test]
fn without_snr_or_size_it_is_unknown() {
    without_snr_or_size(0.0, 10.0);
    without_snr_or_size(3.0, 0.0);
    without_snr_or_size(3.0, -5.0);
    without_snr_or_size(f64::NAN, 10.0);
    without_snr_or_size(3.0, f64::NAN);
    without_snr_or_size(f64::INFINITY, 10.0);
}

#[test]
fn a_star_barely_above_the_noise_is_capped() {
    assert!((sigma(40.0, 0.5) - MAX_SIGMA_PX).abs() < f64::EPSILON);
    assert!((MeasurementUncertainty::MAX_SIGMA_PX - MAX_SIGMA_PX).abs() < f64::EPSILON);
}

#[test]
fn peak_mode_has_the_pixel_quantisation_as_a_floor() {
    assert_approx(
        MeasurementUncertainty::star_sigma_px(3.0, 200.0, StarFindMode::Peak).unwrap(),
        1.0 / 12.0f64.sqrt(),
        1e-12,
    );
    assert!(
        (MeasurementUncertainty::star_sigma_px(3.0, 5.0, StarFindMode::Peak).unwrap()
            - sigma(3.0, 5.0))
        .abs()
            < f64::EPSILON
    );
}

#[test]
fn a_frame_combines_the_stars_it_guided_on() {
    let primary = snapshot(3.0, 20.0);
    let sp = sigma(3.0, 20.0);
    let s1 = sigma(2.5, 40.0);
    let s2 = sigma(3.5, 10.0);
    let stars = vec![
        info(0, primary, TrackedStarStatus::Primary, 1.0),
        info(1, snapshot(2.5, 40.0), TrackedStarStatus::Used, 2.0),
        info(2, snapshot(3.5, 10.0), TrackedStarStatus::Used, 0.5),
        info(3, snapshot(3.0, 50.0), TrackedStarStatus::Miss, 0.0),
        info(4, snapshot(3.0, 50.0), TrackedStarStatus::Lost, 0.0),
    ];

    // the primary alone
    let single = result(TrackerOutcome::Found, primary, stars.clone(), false);
    assert!((frame_sigma(&single).unwrap() - sp).abs() < f64::EPSILON);

    // the weighted mean of the primary and the used secondaries (weight 1, SNR ratio):
    // sqrt(sum w^2 sigma^2) / sum w
    let expected = (sp * sp + 4.0 * s1 * s1 + 0.25 * s2 * s2).sqrt() / 3.5;
    let refined = result(TrackerOutcome::Found, primary, stars.clone(), true);
    assert_approx(frame_sigma(&refined).unwrap(), expected, 1e-12);
    assert!(expected < sp, "more stars measure better");

    // estimated from secondaries: the median of their estimates
    let fallback = vec![
        info(0, primary, TrackedStarStatus::PrimaryLost, 0.0),
        info(1, snapshot(2.5, 40.0), TrackedStarStatus::FallbackUsed, 0.0),
        info(2, snapshot(3.5, 10.0), TrackedStarStatus::FallbackUsed, 0.0),
        info(3, snapshot(3.0, 50.0), TrackedStarStatus::FallbackUsed, 0.0),
        info(
            4,
            snapshot(3.0, 5.0),
            TrackedStarStatus::FallbackRejected,
            0.0,
        ),
    ];
    let s3 = sigma(3.0, 50.0);
    let estimated = result(TrackerOutcome::Estimated, primary, fallback.clone(), false);
    assert_approx(
        frame_sigma(&estimated).unwrap(),
        (std::f64::consts::PI / 2.0).sqrt() * (s1 * s1 + s2 * s2 + s3 * s3).sqrt() / 3.0,
        1e-12,
    );

    // from one or two stars the median is their mean
    let from_two = result(
        TrackerOutcome::Estimated,
        primary,
        fallback.iter().filter(|s| s.index != 3).cloned().collect(),
        false,
    );
    assert_approx(
        frame_sigma(&from_two).unwrap(),
        (s1 * s1 + s2 * s2).sqrt() / 2.0,
        1e-12,
    );
    let from_one = result(
        TrackerOutcome::Estimated,
        primary,
        fallback
            .iter()
            .filter(|s| s.index == 0 || s.index == 1)
            .cloned()
            .collect(),
        false,
    );
    assert_approx(frame_sigma(&from_one).unwrap(), s1, 1e-12);

    assert!(frame_sigma(&result(TrackerOutcome::Lost, primary, stars.clone(), false)).is_none());
    assert!(
        frame_sigma(&result(
            TrackerOutcome::JumpRejected,
            primary,
            stars.clone(),
            false
        ))
        .is_none()
    );
    assert!(
        frame_sigma(&result(
            TrackerOutcome::Estimated,
            primary,
            stars[..1].to_vec(),
            false
        ))
        .is_none()
    );
}

#[test]
fn a_star_without_snr_or_size_makes_the_frame_unknown() {
    // a single star (multi-star off or not refined), the refined offset and the estimate from
    // secondaries
    let unmeasured = snapshot(0.0, 0.0);
    assert!(
        frame_sigma(&result(
            TrackerOutcome::Found,
            unmeasured,
            vec![info(0, unmeasured, TrackedStarStatus::Primary, 1.0)],
            false
        ))
        .is_none()
    );
    let primary = snapshot(3.0, 20.0);
    let stars = vec![
        info(0, primary, TrackedStarStatus::Primary, 1.0),
        info(1, snapshot(2.5, 40.0), TrackedStarStatus::Used, 2.0),
        info(2, snapshot(3.0, 0.0), TrackedStarStatus::Used, 0.5),
    ];
    assert!(frame_sigma(&result(TrackerOutcome::Found, primary, stars.clone(), true)).is_none());
    assert!(
        (frame_sigma(&result(TrackerOutcome::Found, primary, stars, false)).unwrap()
            - sigma(3.0, 20.0))
        .abs()
            < f64::EPSILON,
        "the primary alone"
    );
    let fallback = vec![
        info(0, primary, TrackedStarStatus::PrimaryLost, 0.0),
        info(1, snapshot(2.5, 40.0), TrackedStarStatus::FallbackUsed, 0.0),
        info(2, snapshot(0.0, 12.0), TrackedStarStatus::FallbackUsed, 0.0),
    ];
    assert!(frame_sigma(&result(TrackerOutcome::Estimated, primary, fallback, false)).is_none());
}

// synthetic stars with sub-pixel truth: the model against the true centroid error (the fit covers
// more cases, see MeasurementUncertainty)
fn matches_true_error_synthetic(shape: PsfShape, fwhm: f64, flux: f64) {
    let mut rng = DotnetRandom::new(17);
    let (mut sum_sq, mut sum_model, mut sum_snr) = (0.0f64, 0.0f64, 0.0f64);
    let mut n = 0;
    for i in 0..300 {
        let x = 40.0 + rng.next_double();
        let y = 30.0 + rng.next_double();
        let mut r = StarFieldRenderer::new(80, 60);
        r.seed = 1000 + i;
        r.background = 200.0;
        r.read_noise = 5.0;
        r.gain = 1.0;
        let mut st = SyntheticStar::new(x, y, flux);
        st.fwhm = fwhm;
        st.shape = shape;
        r.stars.push(st);
        let mut s = Star::new();
        if s.find(
            &r.render(None),
            15,
            40,
            30,
            StarFindMode::Centroid,
            0.3,
            30.0,
            0,
        ) {
            sum_sq += 0.5 * ((s.x() - x) * (s.x() - x) + (s.y() - y) * (s.y() - y));
            sum_model += sigma(s.hfd, s.snr).powi(2);
            sum_snr += s.snr;
            n += 1;
        }
    }

    let ratio = (sum_sq / sum_model).sqrt();
    let nf = f64::from(n);
    println!(
        "{shape:?} FWHM {fwhm} px, SNR {:.1}: true sigma {:.4} px, model {:.4} px ({ratio:.2}x)",
        sum_snr / nf,
        (sum_sq / nf).sqrt(),
        (sum_model / nf).sqrt()
    );
    assert!(n > 250, "n {n}");
    assert!((0.75..=1.35).contains(&ratio), "ratio {ratio}");
}

#[test]
fn matches_the_true_centroid_error_of_synthetic_stars_gaussian_800() {
    matches_true_error_synthetic(PsfShape::Gaussian, 3.0, 800.0);
}

#[test]
fn matches_the_true_centroid_error_of_synthetic_stars_gaussian_3000() {
    matches_true_error_synthetic(PsfShape::Gaussian, 3.0, 3000.0);
}

#[test]
fn matches_the_true_centroid_error_of_synthetic_stars_gaussian_30000() {
    matches_true_error_synthetic(PsfShape::Gaussian, 3.0, 30000.0);
}

#[test]
fn matches_the_true_centroid_error_of_synthetic_stars_moffat_2000() {
    matches_true_error_synthetic(PsfShape::Moffat, 4.5, 2000.0);
}

#[test]
fn matches_the_true_centroid_error_of_synthetic_stars_moffat_6000() {
    matches_true_error_synthetic(PsfShape::Moffat, 4.5, 6000.0);
}

// the simulator's stars without seeing: the model against the known true position
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# (int) truncation of the truth position"
)]
fn matches_true_error_simulator(magnitude: f64, transparency: f64) {
    let good = SimulatorScenario::good_mount();
    let mut scenario = good.clone();
    scenario.mount = ferrosky_guide_engine::simulation::config::MountSimConfig::default();
    scenario.sky.stars = Some(vec![SimStar::new(0.0, 0.0, magnitude)]);
    scenario.sky.seeing_jitter_arcsec = 0.0;
    scenario.sky.transparency = vec![TransparencyWindow::new(0.0, 1e6, transparency, 0.0)];
    scenario.camera.hot_pixel_count = 0;
    scenario.camera.cold_pixel_count = 0;
    scenario.camera.sensor_width = 256;
    scenario.camera.sensor_height = 256;
    let sim = Simulator::new(scenario);
    let (mut sum_sq, mut sum_model, mut sum_snr) = (0.0f64, 0.0f64, 0.0f64);
    let mut n = 0;
    for i in 0..120 {
        let frame = sim.camera.render(
            f64::from(i) * 2.1,
            2000.0,
            1,
            IntRect::EMPTY,
            i64::from(i) + 1,
            None,
            None,
        );
        let truth_frame = sim.last_frame_truth().expect("truth of the rendered frame");
        let truth = &truth_frame.stars[0];
        let mut s = Star::new();
        if s.find(
            &frame,
            15,
            truth.x as i32,
            truth.y as i32,
            StarFindMode::Centroid,
            0.3,
            30.0,
            0,
        ) {
            sum_sq += 0.5
                * ((s.x() - truth.x) * (s.x() - truth.x) + (s.y() - truth.y) * (s.y() - truth.y));
            sum_model += sigma(s.hfd, s.snr).powi(2);
            sum_snr += s.snr;
            n += 1;
        }
    }

    let ratio = (sum_sq / sum_model).sqrt();
    let nf = f64::from(n);
    println!(
        "magnitude {magnitude}, transparency {transparency}, SNR {:.1}: true sigma {:.4} px, model {:.4} px ({ratio:.2}x)",
        sum_snr / nf,
        (sum_sq / nf).sqrt(),
        (sum_model / nf).sqrt()
    );
    assert!(n > 110, "n {n}");
    assert!((0.75..=1.25).contains(&ratio), "ratio {ratio}");
}

#[test]
fn matches_the_true_centroid_error_in_the_simulator_mag_9_transparency_1() {
    matches_true_error_simulator(9.0, 1.0);
}

#[test]
fn matches_the_true_centroid_error_in_the_simulator_mag_12_transparency_1() {
    matches_true_error_simulator(12.0, 1.0);
}

#[test]
fn matches_the_true_centroid_error_in_the_simulator_mag_12_transparency_0_3() {
    matches_true_error_simulator(12.0, 0.3);
}

#[test]
fn matches_the_true_centroid_error_in_the_simulator_mag_13_transparency_0_3() {
    matches_true_error_simulator(13.0, 0.3);
}
