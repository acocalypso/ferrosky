// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/SimulatedCameraTests.cs

//! Port of `Simulation/SimulatedCameraTests.cs`.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::suboptimal_flops,
    reason = "faithful port of the C# tests: literal numeric conversions, exact comparisons, short names"
)]

mod support;

use std::time::Duration;

use ferrosky_guide_engine::core::{
    CameraSource, CaptureRequest, Clock, GuideCameraError, GuideDirection, IntRect, PierSide,
    PulseOutput,
};
use ferrosky_guide_engine::simulation::config::{
    CameraSimConfig, MountSimConfig, SeeingLayer, SimStar, SkyOffset, SkySimConfig, StarOcclusion,
    TransparencyWindow,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulated_camera::CaptureFault;
use ferrosky_guide_engine::simulation::simulated_mount::SIDEREAL_ARCSEC_PER_SEC;
use ferrosky_guide_engine::simulation::simulated_sky::SimulatedSky;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use support::sim_test_helpers::{assert_approx, centroid, clean, frame_stats};
use tokio_util::sync::CancellationToken;

fn no_stars() -> SkySimConfig {
    SkySimConfig {
        stars: Some(Vec::new()),
        ..SkySimConfig::default()
    }
}

fn full(f: &ferrosky_guide_engine::core::GuideFrame) -> IntRect {
    IntRect::new(0, 0, f.width, f.height)
}

#[tokio::test]
async fn same_seeds_give_identical_frames_different_noise_seed_differs() {
    let a = Simulator::new(SimulatorScenario::good_mount());
    let b = Simulator::new(SimulatorScenario::good_mount());
    let good = SimulatorScenario::good_mount();
    let c = Simulator::new(SimulatorScenario {
        camera: CameraSimConfig {
            noise_seed: 1,
            ..good.camera.clone()
        },
        ..good
    });

    for _ in 0..3 {
        let fa = a.capture(2000.0).await.unwrap();
        let fb = b.capture(2000.0).await.unwrap();
        let fc = c.capture(2000.0).await.unwrap();
        assert_eq!(fa.pixels, fb.pixels);
        assert_ne!(fa.pixels, fc.pixels);
        let xa: Vec<f64> = a
            .last_frame_truth()
            .unwrap()
            .stars
            .iter()
            .map(|s| s.x)
            .collect();
        let xc: Vec<f64> = c
            .last_frame_truth()
            .unwrap()
            .stars
            .iter()
            .map(|s| s.x)
            .collect();
        assert_eq!(xa, xc);
    }
}

#[tokio::test]
async fn capture_advances_clock_by_exposure_plus_download_and_sets_metadata() {
    let sim = Simulator::new(clean(7.0));
    let frame = sim.capture(1500.0).await.unwrap();

    let vc = sim.virtual_clock.as_ref().unwrap();
    assert_eq!(vc.elapsed_ms(), 1600);
    assert_eq!(frame.exposure_ms, 1500.0);
    assert_eq!(frame.frame_number, 1);
    assert_eq!(frame.start_time, vc.epoch());
    assert_eq!(frame.width, 1936);
    assert_eq!(frame.height, 1216);
    assert_eq!(sim.last_frame_truth().unwrap().start_sec, 0.0);
}

#[tokio::test]
async fn gain_amplifies_the_signal_and_is_reported_through_the_gain_range() {
    let sim = Simulator::new(SimulatorScenario {
        sky: no_stars(),
        ..clean(7.0)
    });
    let range = sim.camera.gain_range().unwrap();
    assert_eq!(range.gain_min, Some(0));
    assert_eq!(range.gain_max, Some(100));
    assert_eq!(range.current_gain, Some(0));
    let current = || sim.camera.gain_range().unwrap().current_gain;
    let ct = CancellationToken::new();

    let req = |gain: Option<i32>| CaptureRequest {
        gain,
        ..CaptureRequest::new(1000.0)
    };
    let low = sim.camera.capture(req(Some(0)), &ct).await.unwrap();
    let high = sim.camera.capture(req(Some(100)), &ct).await.unwrap();
    assert_eq!(current(), Some(100));
    sim.camera.capture(req(None), &ct).await.unwrap();
    assert_eq!(
        current(),
        Some(100),
        "a request without a gain keeps the current one"
    );
    sim.camera.capture(req(Some(500)), &ct).await.unwrap();
    assert_eq!(current(), Some(100), "requests are clamped to the range");

    let bias = sim.camera.config.bias_adu;
    let low_signal = frame_stats(&low, full(&low)).0 - bias;
    let high_signal = frame_stats(&high, full(&high)).0 - bias;
    assert_approx(high_signal / low_signal, 10.0, 0.2);
}

#[test]
fn background_mean_and_noise_match_the_sensor_model() {
    let cfg = CameraSimConfig {
        hot_pixel_count: 0,
        cold_pixel_count: 0,
        sky_background_electrons_per_sec: 40.0,
        gain_electrons_per_adu: 0.5,
        bias_adu: 500.0,
        ..CameraSimConfig::default()
    };
    let sim = Simulator::new(SimulatorScenario {
        sky: no_stars(),
        camera: cfg.clone(),
        ..clean(7.0)
    });

    let frame = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::EMPTY, 1, None, None);
    let (mean, sigma) = frame_stats(&frame, full(&frame));

    let electrons = 40.0 + cfg.dark_current_electrons_per_sec;
    assert_approx(mean, 500.0 + electrons / 0.5, 0.1);
    assert_approx(sigma, (electrons + 3.5 * 3.5).sqrt() / 0.5, 0.05);
}

#[test]
fn zero_exposure_frame_shows_bias_and_read_noise_only() {
    let sim = Simulator::new(SimulatorScenario {
        sky: no_stars(),
        ..clean(7.0)
    });

    let frame = sim
        .camera
        .render(0.0, 0.0, 1, IntRect::EMPTY, 1, None, None);
    let (mean, sigma) = frame_stats(&frame, full(&frame));

    assert_approx(mean, 200.0, 0.05);
    assert_approx(sigma, 3.5, 0.05);
}

#[test]
fn low_background_uses_poisson_statistics() {
    let cfg = CameraSimConfig {
        hot_pixel_count: 0,
        cold_pixel_count: 0,
        sky_background_electrons_per_sec: 2.0,
        dark_current_electrons_per_sec: 0.0,
        read_noise_electrons: 0.0,
        ..CameraSimConfig::default()
    };
    let sim = Simulator::new(SimulatorScenario {
        sky: no_stars(),
        camera: cfg,
        ..clean(7.0)
    });

    let frame = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::new(0, 0, 800, 800), 1, None, None);
    let (mean, sigma) = frame_stats(&frame, frame.subframe);

    assert_approx(mean, 202.0, 0.02);
    assert_approx(sigma, 2.0f64.sqrt(), 0.02);
}

#[test]
fn star_centroid_and_flux_match_truth() {
    let sim = Simulator::new(SimulatorScenario {
        sky: SkySimConfig {
            stars: Some(vec![SimStar::new(10.3, -7.9, 7.0)]),
            seeing_jitter_arcsec: 0.0,
            ..SkySimConfig::default()
        },
        ..clean(7.0)
    });

    let frame = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::EMPTY, 1, None, None);
    let truth = sim.last_frame_truth().unwrap().stars[0];
    let (x, y, flux) = centroid(&frame, truth.x, truth.y, 14);

    assert_approx(x, truth.x, 0.03);
    assert_approx(y, truth.y, 0.03);
    assert_approx(truth.flux_electrons, 10.0f64.powf(-0.4 * (7.0 - 20.0)), 1.0);
    assert_approx(flux, truth.flux_electrons, truth.flux_electrons * 0.03);
    assert!(truth.in_frame);

    let expected = sim
        .camera
        .sky_to_sensor(SkyOffset::new(10.3, -7.9), PierSide::East, 1);
    assert_approx(truth.x, expected.x, 1e-9);
}

async fn pulses_move_the_star(mirrored: bool, angle: f64) {
    let scenario = SimulatorScenario {
        mount: MountSimConfig {
            declination_deg: 40.0,
            guide_rate_ra: 0.5,
            guide_rate_dec: 0.5,
            ..MountSimConfig::default()
        },
        camera: CameraSimConfig {
            mirrored,
            camera_angle_deg: angle,
            ..clean(7.0).camera
        },
        ..clean(7.0)
    };
    let sim = Simulator::new(scenario);
    let scale = sim.camera.pixel_scale();
    let th = angle * std::f64::consts::PI / 180.0;
    let ct = CancellationToken::new();

    let f0 = sim.capture(1000.0).await.unwrap();
    let t0 = sim.last_frame_truth().unwrap().stars[0];
    let c0 = centroid(&f0, t0.x, t0.y, 12);

    sim.mount
        .pulse(GuideDirection::West, 2000, &ct)
        .await
        .unwrap();
    let f1 = sim.capture(1000.0).await.unwrap();
    let t1 = sim.last_frame_truth().unwrap().stars[0];
    let c1 = centroid(&f1, t1.x, t1.y, 12);

    // West: pointing moves West, star moves towards +East on the sensor.
    let ra_px =
        0.5 * SIDEREAL_ARCSEC_PER_SEC * (40.0 * std::f64::consts::PI / 180.0).cos() * 2.0 / scale;
    assert_approx(t1.x - t0.x, ra_px * th.cos(), 1e-9);
    assert_approx(t1.y - t0.y, ra_px * th.sin(), 1e-9);
    assert_approx(c1.0 - c0.0, ra_px * th.cos(), 0.05);
    assert_approx(c1.1 - c0.1, ra_px * th.sin(), 0.05);

    sim.mount
        .pulse(GuideDirection::North, 3000, &ct)
        .await
        .unwrap();
    let f2 = sim.capture(1000.0).await.unwrap();
    let t2 = sim.last_frame_truth().unwrap().stars[0];
    let c2 = centroid(&f2, t2.x, t2.y, 12);

    // North: pointing moves North, star moves towards -North on the sensor.
    let dec_px = 0.5 * SIDEREAL_ARCSEC_PER_SEC * 3.0 / scale;
    let north = if mirrored {
        (th.sin(), -th.cos())
    } else {
        (-th.sin(), th.cos())
    };
    assert_approx(t2.x - t1.x, -dec_px * north.0, 1e-9);
    assert_approx(t2.y - t1.y, -dec_px * north.1, 1e-9);
    assert_approx(c2.0 - c1.0, -dec_px * north.0, 0.05);
    assert_approx(c2.1 - c1.1, -dec_px * north.1, 0.05);
}

#[tokio::test]
async fn pulses_move_the_star_by_rate_duration_rotation_and_parity_false_30() {
    pulses_move_the_star(false, 30.0).await;
}

#[tokio::test]
async fn pulses_move_the_star_by_rate_duration_rotation_and_parity_true_30() {
    pulses_move_the_star(true, 30.0).await;
}

#[tokio::test]
async fn pulses_move_the_star_by_rate_duration_rotation_and_parity_false_minus_125() {
    pulses_move_the_star(false, -125.0).await;
}

async fn star_move(s: &Simulator, d: GuideDirection) -> (f64, f64) {
    let ct = CancellationToken::new();
    let before = s.true_star_positions(s.now(), 1)[0];
    s.mount.pulse(d, 1000, &ct).await.unwrap();
    let after = s.true_star_positions(s.now(), 1)[0];
    (after.x - before.x, after.y - before.y)
}

#[tokio::test]
async fn meridian_flip_reverses_ra_on_sensor_but_not_dec_by_default() {
    let sim = Simulator::new(clean(7.0));
    let ra_east = star_move(&sim, GuideDirection::West).await;
    let dec_east = star_move(&sim, GuideDirection::North).await;
    sim.mount.meridian_flip();
    let ra_west = star_move(&sim, GuideDirection::West).await;
    let dec_west = star_move(&sim, GuideDirection::North).await;

    assert_approx(ra_west.0, -ra_east.0, 1e-9);
    assert_approx(ra_west.1, -ra_east.1, 1e-9);
    assert_approx(dec_west.0, dec_east.0, 1e-9);
    assert_approx(dec_west.1, dec_east.1, 1e-9);

    let flipped = Simulator::new(SimulatorScenario {
        mount: MountSimConfig {
            dec_guide_reversed_on_west_pier: false,
            declination_deg: 0.0,
            ..MountSimConfig::default()
        },
        ..clean(7.0)
    });
    let d0 = star_move(&flipped, GuideDirection::North).await;
    flipped.mount.meridian_flip();
    let d1 = star_move(&flipped, GuideDirection::North).await;
    assert_approx(d1.0, -d0.0, 1e-9);
}

#[test]
fn binning_and_subframe() {
    let sim = Simulator::new(clean(7.0));
    let truth1 = sim.true_star_positions(0.0, 1)[0];

    let frame = sim.camera.render(
        0.0,
        1000.0,
        2,
        IntRect::new(400, 250, 160, 100),
        1,
        None,
        None,
    );

    assert_eq!(frame.width, 968);
    assert_eq!(frame.height, 608);
    assert_eq!(frame.binning, 2);
    assert_eq!(frame.subframe, IntRect::new(400, 250, 160, 100));
    assert_eq!(frame.get(0, 0), 0);
    assert_eq!(frame.get(399, 260), 0);
    assert!(frame.get(450, 260) > 0);

    let t = sim.last_frame_truth().unwrap().stars[0];
    assert_approx(t.x, (truth1.x - 0.5) / 2.0, 1e-9);
    let c = centroid(&frame, t.x, t.y, 8);
    assert_approx(c.0, t.x, 0.05);
    assert_approx(c.1, t.y, 0.05);
}

#[test]
fn hot_and_cold_pixels_form_a_fixed_pattern() {
    let sim = Simulator::new(SimulatorScenario::hot_pixel_heavy());
    let f1 = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::EMPTY, 1, None, None);
    let f2 = sim
        .camera
        .render(10.0, 1000.0, 1, IntRect::EMPTY, 2, None, None);

    assert_eq!(sim.camera.hot_pixels().len(), 600);
    for &(x, y, v) in sim.camera.hot_pixels() {
        assert!(f1.get(x, y) >= v);
        assert!(f2.get(x, y) >= v);
    }

    for &(x, y) in sim.camera.cold_pixels() {
        assert_eq!(f1.get(x, y), 0);
    }
    let max_adu = sim.camera.max_adu();
    assert!(
        sim.camera
            .hot_pixels()
            .iter()
            .filter(|h| h.2 == max_adu)
            .count()
            > 200
    );
}

#[test]
fn bright_stars_saturate_at_max_adu_and_bit_depth_is_respected() {
    let sim = Simulator::new(SimulatorScenario {
        camera: CameraSimConfig {
            bits_per_pixel: 12,
            max_adu: 65535,
            ..clean(7.0).camera
        },
        ..clean(2.0)
    });
    assert_eq!(sim.camera.max_adu(), 4095);

    let frame = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::EMPTY, 1, None, None);

    assert_eq!(frame.bits_per_pixel, 12);
    assert_eq!(*frame.pixels.iter().max().unwrap(), 4095);
}

#[test]
fn clouds_dim_and_occlusions_remove_stars() {
    let base = clean(7.0);
    let sim = Simulator::new(SimulatorScenario {
        sky: SkySimConfig {
            transparency: vec![TransparencyWindow::new(10.0, 20.0, 0.25, 0.0)],
            occlusions: vec![StarOcclusion::new(30.0, 40.0, Some(0))],
            ..base.sky.clone()
        },
        ..base
    });

    let _ = sim
        .camera
        .render(0.0, 1000.0, 1, IntRect::EMPTY, 1, None, None);
    let clear = sim.last_frame_truth().unwrap().stars[0].flux_electrons;
    let _ = sim
        .camera
        .render(12.0, 1000.0, 1, IntRect::EMPTY, 2, None, None);
    assert_approx(
        sim.last_frame_truth().unwrap().stars[0].flux_electrons,
        clear * 0.25,
        1e-6 * clear,
    );
    let lost = sim
        .camera
        .render(32.0, 1000.0, 1, IntRect::EMPTY, 3, None, None);
    assert_eq!(sim.last_frame_truth().unwrap().stars[0].flux_electrons, 0.0);
    let t = sim.last_frame_truth().unwrap().stars[0];
    assert!(centroid(&lost, t.x, t.y, 12).2 < clear * 0.02);
}

#[tokio::test]
async fn injected_faults_throw_and_consume_time() {
    let sim = Simulator::new(clean(7.0));
    sim.camera.inject_faults(CaptureFault::Timeout, 1);
    assert!(matches!(
        sim.capture(1000.0).await,
        Err(GuideCameraError::Failed(_))
    ));
    assert_eq!(sim.virtual_clock.as_ref().unwrap().elapsed_ms(), 6000);

    sim.camera.inject_faults(CaptureFault::Disconnect, 1);
    assert!(matches!(
        sim.capture(1000.0).await,
        Err(GuideCameraError::Failed(_))
    ));
    assert!(!sim.camera.is_connected());
    assert!(matches!(
        sim.capture(1000.0).await,
        Err(GuideCameraError::Failed(_))
    ));
    sim.camera
        .reconnect(&CancellationToken::new())
        .await
        .unwrap();
    assert!(sim.capture(1000.0).await.is_ok());
}

#[tokio::test]
async fn random_failures_are_seeded() {
    async fn pattern() -> String {
        let base = clean(7.0);
        let sim = Simulator::new(SimulatorScenario {
            camera: CameraSimConfig {
                exposure_failure_probability: 0.3,
                sensor_width: 64,
                sensor_height: 64,
                ..base.camera.clone()
            },
            ..base
        });
        let mut s = String::new();
        for _ in 0..40 {
            match sim.capture(100.0).await {
                Ok(_) => s.push('.'),
                Err(GuideCameraError::Failed(_)) => s.push('x'),
                Err(e) => panic!("unexpected {e}"),
            }
        }
        s
    }

    let p = pattern().await;
    assert_eq!(p, pattern().await);
    let x = p.chars().filter(|&c| c == 'x').count();
    assert!((4..=24).contains(&x), "{x} failures");
}

#[test]
fn seeing_motion_averages_down_with_exposure_time() {
    let sky = SimulatedSky::new(
        SkySimConfig {
            seeing_jitter_arcsec: 0.8,
            seeing_coherence_ms: 50.0,
            ..SkySimConfig::default()
        },
        vec![SimStar::new(0.0, 0.0, 8.0)],
    );
    let sigma = |exposure: f64| {
        let mut s2 = 0.0;
        let n = 4000;
        for i in 0..n {
            let o = sky.seeing_offset(0, f64::from(i) * exposure, f64::from(i + 1) * exposure);
            s2 += o.ra * o.ra + o.dec * o.dec;
        }
        (s2 / f64::from(2 * n)).sqrt()
    };

    assert_approx(sigma(1.0), 0.8, 0.03);
    assert_approx(sigma(4.0), 0.4, 0.015);
}

#[test]
fn seeing_is_partially_correlated_between_stars() {
    let sky = SimulatedSky::new(
        SkySimConfig {
            seeing_jitter_arcsec: 1.0,
            seeing_common_fraction: 0.5,
            ..SkySimConfig::default()
        },
        vec![SimStar::new(0.0, 0.0, 8.0), SimStar::new(100.0, 0.0, 8.0)],
    );
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for i in 0..4000 {
        let t = f64::from(i);
        let a = sky.seeing_offset(0, t, t + 1.0).ra;
        let b = sky.seeing_offset(1, t, t + 1.0).ra;
        sab += a * b;
        saa += a * a;
        sbb += b * b;
    }

    assert_approx(sab / (saa * sbb).sqrt(), 0.5, 0.05);
}

#[test]
fn a_slow_seeing_layer_averages_down_only_beyond_its_cells_and_moves_all_stars_together() {
    let config = |layers: Vec<SeeingLayer>| SkySimConfig {
        seeing_jitter_arcsec: 0.8,
        seeing_layers: layers,
        ..SkySimConfig::default()
    };
    let stars = vec![SimStar::new(0.0, 0.0, 8.0), SimStar::new(100.0, 0.0, 8.0)];
    let fast = SimulatedSky::new(config(vec![]), stars.clone());
    let slow = SimulatedSky::new(config(vec![SeeingLayer::new(8.0, 0.3)]), stars.clone());

    // the layer, common to both stars, on top of the unchanged fast motion
    let mut layer = Vec::new();
    for i in 0..4000 {
        let t = f64::from(i);
        let a = slow.seeing_offset(0, t, t + 1.0) - fast.seeing_offset(0, t, t + 1.0);
        let b = slow.seeing_offset(1, t, t + 1.0) - fast.seeing_offset(1, t, t + 1.0);
        assert_approx(b.ra, a.ra, 1e-12);
        assert_approx(b.dec, a.dec, 1e-12);
        layer.push(a.ra);
    }

    let sigma = |exposure: f64| {
        let layer_only = SimulatedSky::new(
            SkySimConfig {
                seeing_jitter_arcsec: 0.0,
                seeing_layers: vec![SeeingLayer::new(8.0, 0.3)],
                ..SkySimConfig::default()
            },
            stars.clone(),
        );
        let mut s2 = 0.0;
        let n = 16000;
        for i in 0..n {
            let o =
                layer_only.seeing_offset(0, f64::from(i) * exposure, f64::from(i + 1) * exposure);
            s2 += o.ra * o.ra + o.dec * o.dec;
        }
        (s2 / f64::from(2 * n)).sqrt()
    };

    // a 1 s mean inside a cell is the cell's value; over four cells the scatter halves
    assert_approx(sigma(1.0), 0.3, 0.015);
    assert_approx(sigma(32.0), 0.15, 0.008);

    // successive 1 s frames share a cell 7 times in 8, where the fast motion leaves them independent
    let mean = layer.iter().sum::<f64>() / layer.len() as f64;
    let (mut c0, mut c1) = (0.0, 0.0);
    for i in 0..layer.len() {
        c0 += (layer[i] - mean) * (layer[i] - mean);
        if i > 0 {
            c1 += (layer[i] - mean) * (layer[i - 1] - mean);
        }
    }
    assert_approx(c1 / c0, 1.0 - 1.0 / 8.0, 0.04);
}

async fn presets_render(scenario: SimulatorScenario) {
    let sim = Simulator::new(scenario);
    let frame = sim.capture(2000.0).await.unwrap();
    assert_eq!(sim.sky.stars.len(), 25);
    let truth = sim.last_frame_truth().unwrap();
    assert_eq!(truth.stars.iter().filter(|s| s.in_frame).count(), 25);
    let bright = sim.brightest_star_index(0.0, 30, 1);
    assert!(bright >= 0);
    let t = truth.stars[bright as usize];
    let c = centroid(&frame, t.x, t.y, 10);
    assert_approx(c.0, t.x, 0.3);
    assert_approx(c.1, t.y, 0.3);
}

macro_rules! preset_test {
    ($name:ident, $ctor:ident) => {
        #[tokio::test]
        async fn $name() {
            presets_render(SimulatorScenario::$ctor()).await;
        }
    };
}

preset_test!(presets_render_good_mount, good_mount);
preset_test!(presets_render_poor_periodic_error, poor_periodic_error);
preset_test!(presets_render_high_seeing, high_seeing);
preset_test!(presets_render_backlash, backlash);
preset_test!(presets_render_clouds, clouds);
preset_test!(presets_render_hot_pixel_heavy, hot_pixel_heavy);
preset_test!(presets_render_harmonic_drive, harmonic_drive);
preset_test!(presets_render_umi20s, umi20s);
preset_test!(presets_render_umi20s_heavy, umi20s_heavy);
preset_test!(presets_render_umi17r, umi17r);

#[test]
fn full_frame_render_is_fast() {
    let sim = Simulator::new(SimulatorScenario::good_mount());
    let _ = sim
        .camera
        .render(0.0, 2000.0, 1, IntRect::EMPTY, 1, None, None); // warm-up
    let start = std::time::Instant::now();
    let n = 5;
    for i in 0..n {
        let _ = sim.camera.render(
            f64::from(i * 3),
            2000.0,
            1,
            IntRect::EMPTY,
            i64::from(i) + 2,
            None,
            None,
        );
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(n);
    println!("1936x1216 render: {ms:.1} ms/frame");
    assert!(ms < 400.0, "{ms} ms/frame");
}

#[tokio::test]
async fn closed_loop_proportional_guiding_beats_unguided() {
    // Minimal controller using the known sky→sensor mapping: proves the loop closes physically.
    let scenario = SimulatorScenario::poor_periodic_error();
    let guided = Simulator::new(scenario.clone());
    let unguided = Simulator::new(scenario.clone());
    let star = guided.brightest_star_index(0.0, 30, 1) as usize;
    let cam = &guided.camera;
    let scale = cam.pixel_scale();
    let th = scenario.camera.camera_angle_deg * std::f64::consts::PI / 180.0;
    let cos_dec = (scenario.mount.declination_deg * std::f64::consts::PI / 180.0).cos();
    let ra_speed = 0.5 * SIDEREAL_ARCSEC_PER_SEC * cos_dec;
    let dec_speed = 0.5 * SIDEREAL_ARCSEC_PER_SEC;
    let ct = CancellationToken::new();

    let f0 = guided.capture(2000.0).await.unwrap();
    let t0 = guided.last_frame_truth().unwrap().stars[star];
    let lock0 = centroid(&f0, t0.x, t0.y, 12);
    let ref0 = guided.last_frame_truth().unwrap().mean_pointing_error; // the lock position corresponds to this pointing
    let (mut sum_g, mut sum_u) = (0.0, 0.0);
    let mut n = 0;
    for i in 0..150 {
        let f = guided.capture(2000.0).await.unwrap();
        let t = guided.last_frame_truth().unwrap().stars[star];
        let c = centroid(&f, t.x, t.y, 12);
        let dx = (c.0 - lock0.0) * scale;
        let dy = (c.1 - lock0.1) * scale;

        // star displacement along East/North (arcsec); star moved East => pointing moved West => pulse East (same for North).
        let east = dx * th.cos() + dy * th.sin();
        let north = -dx * th.sin() + dy * th.cos();
        let ra_ms = ((0.7 * east).abs() / ra_speed * 1000.0).round_ties_even() as i32;
        let dec_ms = ((0.7 * north).abs() / dec_speed * 1000.0).round_ties_even() as i32;
        if ra_ms > 20 {
            let d = if east > 0.0 {
                GuideDirection::East
            } else {
                GuideDirection::West
            };
            guided.mount.pulse(d, ra_ms.min(2500), &ct).await.unwrap();
        }
        if dec_ms > 20 {
            let d = if north > 0.0 {
                GuideDirection::North
            } else {
                GuideDirection::South
            };
            guided.mount.pulse(d, dec_ms.min(2500), &ct).await.unwrap();
        }

        unguided
            .virtual_clock
            .as_ref()
            .unwrap()
            .advance_to(guided.virtual_clock.as_ref().unwrap().elapsed());
        if i < 20 {
            continue;
        }
        let eg = guided.last_frame_truth().unwrap().mean_pointing_error - ref0;
        let eu = unguided.true_pointing_error_now() - ref0;
        sum_g += eg.ra * eg.ra + eg.dec * eg.dec;
        sum_u += eu.ra * eu.ra + eu.dec * eu.dec;
        n += 1;
    }

    let rms_guided = (sum_g / f64::from(n)).sqrt();
    let rms_unguided = (sum_u / f64::from(n)).sqrt();
    println!("true RMS guided {rms_guided:.2}\" unguided {rms_unguided:.2}\"");
    assert!(rms_guided < rms_unguided / 4.0);
    assert!(rms_guided < 1.0);
    let _ = Duration::ZERO;
}
