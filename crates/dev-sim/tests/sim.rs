// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulator devices driven through the real actors and handles.

#![allow(
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty
)]

use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide};
use ferrosky_core::error::ErrorKind;
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_dev_sim::camera::{FrameJob, render_frame};
use ferrosky_dev_sim::{SimConfig, SimProvider};
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraConfig, CameraHandle, DeviceProvider, DisconnectReason,
    ExposureRequest, FilterWheelHandle, FocuserHandle, GuideDirection, MountHandle, SubFrame,
    TrackingMode,
};

fn small_cfg() -> SimConfig {
    let mut c = SimConfig::default();
    c.camera.aperture_mm = 200.0;
    c.camera.width = 1200;
    c.camera.height = 800;
    c.guide_camera.width = 640;
    c.guide_camera.height = 480;
    c.mount.slew_rate_deg_s = 200.0;
    c.mount.flip_seconds = 0.2;
    c.focuser.speed_steps_s = 200_000.0;
    c.filter_change_seconds = 0.05;
    c
}

fn nct() -> CancellationToken {
    CancellationToken::new()
}

async fn open(p: &SimProvider, kind: DeviceKind) -> AnyHandle {
    let mut d = p.discover(kind).await.unwrap();
    assert_eq!(d.len(), 1, "{kind:?}");
    let mut ctx = ActorCtx::new(kind, d.remove(0));
    ctx.poll_interval = Duration::from_millis(20);
    let h = p.open(ctx).await.unwrap();
    h.connect(&nct()).await.unwrap();
    h
}

async fn camera(p: &SimProvider, kind: DeviceKind) -> CameraHandle {
    open(p, kind).await.as_camera().unwrap().clone()
}
async fn mount(p: &SimProvider) -> MountHandle {
    open(p, DeviceKind::Mount).await.as_mount().unwrap().clone()
}
async fn focuser(p: &SimProvider) -> FocuserHandle {
    open(p, DeviceKind::Focuser)
        .await
        .as_focuser()
        .unwrap()
        .clone()
}
async fn wheel(p: &SimProvider) -> FilterWheelHandle {
    open(p, DeviceKind::FilterWheel)
        .await
        .as_filter_wheel()
        .unwrap()
        .clone()
}

fn eq_j2000(ra: f64, dec: f64) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra),
        dec: Angle::from_deg(dec),
        epoch: Epoch::J2000,
    }
}

fn stats(f: &RawFrame) -> (f64, f64, u16) {
    let n = f.pixels.len() as f64;
    let mean = f.pixels.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let var = f
        .pixels
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>()
        / n;
    (mean, var.sqrt(), *f.pixels.iter().max().unwrap())
}

/// Local maxima more than `k` sigma above the median-ish mean.
fn count_peaks(f: &RawFrame, k: f64) -> usize {
    let (mean, sd, _) = stats(f);
    let thr = mean + k * sd;
    let (w, h) = (f.width as usize, f.height as usize);
    let mut n = 0;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let v = f64::from(f.pixels[y * w + x]);
            if v > thr
                && f.pixels[y * w + x] >= f.pixels[y * w + x - 1]
                && f.pixels[y * w + x] > f.pixels[y * w + x + 1]
                && f.pixels[y * w + x] >= f.pixels[(y - 1) * w + x]
                && f.pixels[y * w + x] > f.pixels[(y + 1) * w + x]
            {
                n += 1;
            }
        }
    }
    n
}

async fn wait_until(mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(1), "timeout");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn discovery_lists_one_device_per_supported_kind() {
    let p = SimProvider::new(small_cfg());
    assert_eq!(p.backend(), "sim");
    let ids = [
        (DeviceKind::Camera, "sim:camera"),
        (DeviceKind::GuideCamera, "sim:guide-camera"),
        (DeviceKind::Mount, "sim:mount"),
        (DeviceKind::Focuser, "sim:focuser"),
        (DeviceKind::FilterWheel, "sim:filter-wheel"),
        (DeviceKind::Rotator, "sim:rotator"),
        (DeviceKind::Dome, "sim:dome"),
        (DeviceKind::FlatDevice, "sim:flat-device"),
        (DeviceKind::Switch, "sim:switch"),
        (DeviceKind::Weather, "sim:weather"),
        (DeviceKind::SafetyMonitor, "sim:safety-monitor"),
    ];
    for (k, id) in ids {
        let d = p.discover(k).await.unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].id, id);
        assert_eq!(d[0].backend, "sim");
        assert_eq!(d[0].kind, k);
    }
    assert!(p.discover(DeviceKind::Guider).await.unwrap().is_empty());
}

#[tokio::test]
async fn simulated_observatory_controls_publish_terminal_state() {
    let provider = SimProvider::new(small_cfg());
    let cancel = nct();

    let handle = open(&provider, DeviceKind::Rotator).await;
    let rotator = handle.as_rotator().unwrap();
    rotator.move_to(70.0, &cancel).await.unwrap();
    assert_eq!(rotator.state().status.unwrap().position_deg, 70.0);

    let handle = open(&provider, DeviceKind::Dome).await;
    let dome = handle.as_dome().unwrap();
    dome.open_shutter(&cancel).await.unwrap();
    assert_eq!(
        dome.state().status.unwrap().shutter,
        Some(ferrosky_equipment::ShutterState::Open)
    );

    let handle = open(&provider, DeviceKind::FlatDevice).await;
    let flat = handle.as_flat_device().unwrap();
    flat.open_cover(&cancel).await.unwrap();
    flat.set_brightness(90).await.unwrap();
    flat.set_light(true).await.unwrap();
    let state = flat.state().status.unwrap();
    assert_eq!(state.cover, Some(ferrosky_equipment::CoverState::Open));
    assert_eq!(
        state.calibrator,
        Some(ferrosky_equipment::CalibratorState::Ready)
    );
    assert_eq!(state.brightness, Some(90));
}

#[tokio::test]
async fn switch_and_sensor_state_is_scoped_to_the_simulator_provider() {
    let first = SimProvider::new(small_cfg());
    let second = SimProvider::new(small_cfg());
    let first_switch = open(&first, DeviceKind::Switch).await;
    let second_switch = open(&second, DeviceKind::Switch).await;
    let switch = first_switch.as_switch().unwrap();
    switch.set_channel("power", 0.0).await.unwrap();
    assert_eq!(switch.state().status.unwrap().channels[0].value, 0.0);
    assert_eq!(
        second_switch
            .as_switch()
            .unwrap()
            .state()
            .status
            .unwrap()
            .channels[0]
            .value,
        1.0
    );
    assert!(switch.set_channel("voltage", 10.0).await.is_err());

    let weather = open(&first, DeviceKind::Weather).await;
    let status = weather.as_weather().unwrap().state().status.unwrap();
    assert!(status.readings.iter().any(|entry| entry.sensor
        == ferrosky_equipment::WeatherSensor::Temperature
        && entry.value.is_some()));
    let safety = open(&first, DeviceKind::SafetyMonitor).await;
    assert_eq!(
        safety
            .as_safety_monitor()
            .unwrap()
            .state()
            .status
            .unwrap()
            .safe,
        Some(true)
    );
}

#[tokio::test]
async fn camera_renders_stars_with_plausible_statistics() {
    let p = SimProvider::new(small_cfg());
    let cam = camera(&p, DeviceKind::Camera).await;
    let caps = cam.state().capabilities.unwrap();
    assert_eq!((caps.width, caps.height), (1200, 800));
    let f = cam
        .expose(ExposureRequest::light(Duration::from_secs(1)), &nct())
        .await
        .unwrap();
    assert_eq!((f.width, f.height), (1200, 800));
    assert_eq!(f.sensor_type, SensorType::Monochrome);
    assert_eq!(f.pixels.len(), 1200 * 800);
    let (mean, sd, max) = stats(&f);
    assert!(mean > 800.0 && mean < 3000.0, "mean {mean}");
    assert!(sd > 1.0, "sd {sd}");
    assert!(f64::from(max) > mean + 500.0, "brightest star {max}");
    let peaks = count_peaks(&f, 8.0);
    assert!(peaks > 20, "only {peaks} star peaks");
}

#[tokio::test]
async fn dark_frame_has_no_stars_and_low_level() {
    let p = SimProvider::new(small_cfg());
    let cam = camera(&p, DeviceKind::Camera).await;
    let req = ExposureRequest {
        duration: Duration::from_secs(1),
        light: false,
        subframe: None,
    };
    let f = cam.expose(req, &nct()).await.unwrap();
    let (mean, sd, max) = stats(&f);
    assert!((mean - 800.0).abs() < 20.0, "bias {mean}");
    assert!(sd < 20.0, "{sd}");
    assert!(f64::from(max) < mean + 10.0 * sd.max(1.0), "{max}");
}

#[tokio::test]
async fn pointing_focus_filter_and_gain_change_the_image() {
    let p = SimProvider::new(small_cfg());
    let cam = camera(&p, DeviceKind::Camera).await;
    let mnt = mount(&p).await;
    let foc = focuser(&p).await;
    let fw = wheel(&p).await;
    let shot = || async {
        let req = ExposureRequest::light(Duration::from_secs(1));
        cam.expose(req, &nct()).await
    };

    let sharp = shot().await.unwrap();

    // Defocus: same stars, wider, so the peak drops.
    foc.move_to(50_000 + 1500, &nct()).await.unwrap();
    let blurred = shot().await.unwrap();
    // The brightest sharp star spreads out: its peak pixel gets dimmer.
    let peak = sharp
        .pixels
        .iter()
        .enumerate()
        .max_by_key(|(_, v)| **v)
        .unwrap()
        .0;
    assert!(blurred.pixels[peak] < sharp.pixels[peak] / 2);
    foc.move_to(50_000, &nct()).await.unwrap();

    // Narrow-band filter: much less light.
    fw.select(4, &nct()).await.unwrap();
    let ha = shot().await.unwrap();
    assert!(stats(&ha).0 < stats(&sharp).0);
    fw.select(0, &nct()).await.unwrap();

    // Gain raises the noise (in ADU).
    cam.configure(CameraConfig {
        gain: Some(300),
        ..CameraConfig::default()
    })
    .await
    .unwrap();
    let hi = shot().await.unwrap();
    assert!(stats(&hi).1 > stats(&sharp).1);

    // A different sky position gives a different frame.
    mnt.slew(eq_j2000(150.0, -20.0), &nct()).await.unwrap();
    let other = shot().await.unwrap();
    assert_ne!(other.pixels[..2000], sharp.pixels[..2000]);
}

#[tokio::test]
async fn binning_subframe_and_validation() {
    let p = SimProvider::new(small_cfg());
    let cam = camera(&p, DeviceKind::Camera).await;
    cam.configure(CameraConfig {
        binning: Some(2),
        ..CameraConfig::default()
    })
    .await
    .unwrap();
    let f = cam
        .expose(ExposureRequest::light(Duration::from_millis(200)), &nct())
        .await
        .unwrap();
    assert_eq!((f.width, f.height), (600, 400));
    let req = ExposureRequest {
        duration: Duration::from_millis(100),
        light: true,
        subframe: Some(SubFrame {
            x: 100,
            y: 50,
            width: 200,
            height: 100,
        }),
    };
    let f = cam.expose(req, &nct()).await.unwrap();
    assert_eq!((f.width, f.height), (200, 100));
    let bad = ExposureRequest {
        subframe: Some(SubFrame {
            x: 500,
            y: 0,
            width: 200,
            height: 100,
        }),
        ..req
    };
    assert_eq!(
        cam.expose(bad, &nct()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    let e = cam
        .configure(CameraConfig {
            binning: Some(9),
            ..CameraConfig::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn camera_abort_and_pool_reuse() {
    let p = SimProvider::new(small_cfg());
    let cam = camera(&p, DeviceKind::Camera).await;
    let c2 = cam.clone();
    let t = tokio::spawn(async move {
        c2.expose(ExposureRequest::light(Duration::from_secs(30)), &nct())
            .await
    });
    wait_until(|| cam.state().status.is_some_and(|s| s.exposure.is_some())).await;
    cam.abort().await.unwrap();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    for _ in 0..5 {
        let f = cam
            .expose(ExposureRequest::light(Duration::from_millis(50)), &nct())
            .await
            .unwrap();
        drop(f);
    }
}

#[test]
fn render_reuses_pooled_buffers() {
    let cfg = small_cfg();
    let pool = FramePool::new(2);
    let job = job_for(&cfg, false);
    for _ in 0..6 {
        drop(render_frame(&job, &pool));
    }
    assert_eq!(pool.allocations(), 1);
}

fn job_for(cfg: &SimConfig, color: bool) -> FrameJob {
    let mut cam = cfg.camera.clone();
    cam.color = color;
    FrameJob {
        cam,
        sky: cfg.sky.clone(),
        seed: 5,
        noise_seed: 77,
        ra_deg: 83.8,
        dec_deg: -5.4,
        rotation_deg: 0.0,
        focus_error_steps: 0.0,
        filter: cfg.filters[0].clone(),
        temp_c: -10.0,
        gain: 100,
        offset: 30,
        bin: 1,
        readout_mode: 0,
        light: true,
        panel_illumination: None,
        subframe: None,
        duration: Duration::from_secs(10),
        noise_scale: 1.0,
        start: jiff::Timestamp::now(),
    }
}

#[test]
fn color_camera_produces_bayer_frames_with_colour_structure() {
    let cfg = small_cfg();
    let pool = FramePool::new(2);
    let f = render_frame(&job_for(&cfg, true), &pool);
    assert_eq!(f.sensor_type, SensorType::Rggb);
    // Sky background: all channels equal, so the mosaic planes have similar means.
    let w = f.width as usize;
    let mut sums = [0f64; 4];
    for (i, &v) in f.pixels.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        sums[(y & 1) * 2 + (x & 1)] += f64::from(v);
    }
    let r = sums[0] / sums[1];
    assert!((0.9..1.15).contains(&r), "{r}");
}

#[tokio::test]
async fn guide_camera_is_small_and_twelve_bit() {
    let p = SimProvider::new(small_cfg());
    let g = camera(&p, DeviceKind::GuideCamera).await;
    let caps = g.state().capabilities.unwrap();
    assert_eq!((caps.width, caps.height, caps.bit_depth), (640, 480, 12));
    assert!(!caps.can_set_temperature);
    let f = g
        .expose(ExposureRequest::light(Duration::from_secs(1)), &nct())
        .await
        .unwrap();
    assert!(f.pixels.iter().all(|&v| v <= 4095));
    assert_eq!(f.bit_depth, 12);
    assert_eq!(
        g.set_cooler(true).await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
}

#[tokio::test]
async fn guide_pulses_move_the_mount() {
    let p = SimProvider::new(small_cfg());
    let mnt = mount(&p).await;
    let g = camera(&p, DeviceKind::GuideCamera).await;
    let before = mnt.state().status.unwrap().coordinates;
    g.pulse_guide(GuideDirection::North, Duration::from_secs(2), &nct())
        .await
        .unwrap();
    mnt.pulse_guide(GuideDirection::East, Duration::from_secs(2), &nct())
        .await
        .unwrap();
    let after = mnt.state().status.unwrap().coordinates;
    let dec_arcsec = (after.dec.deg() - before.dec.deg()) * 3600.0;
    assert!((dec_arcsec - 15.04).abs() < 0.5, "{dec_arcsec}");
    assert!(after.ra.deg() > before.ra.deg());
}

#[tokio::test]
async fn camera_properties_and_cooling() {
    let mut cfg = small_cfg();
    cfg.camera.cooling_rate_c_s = 200.0;
    let p = SimProvider::new(cfg);
    let cam = camera(&p, DeviceKind::Camera).await;
    let props = cam.properties().await.unwrap();
    assert_eq!(props.len(), 2);
    assert_eq!(props[0].name, "fanSpeed");
    assert_eq!(props[1].name, "noiseLevel");
    let mut m = serde_json::Map::new();
    m.insert("fanSpeed".into(), serde_json::json!(3));
    m.insert("noiseLevel".into(), serde_json::json!(0.5));
    cam.set_properties(m).await.unwrap();
    let props = cam.properties().await.unwrap();
    assert_eq!(props[0].value, serde_json::json!(3));
    assert_eq!(props[1].value, serde_json::json!(0.5));
    for bad in [
        serde_json::json!({"fanSpeed": 9}),
        serde_json::json!({"noiseLevel": "x"}),
        serde_json::json!({"nope": 1}),
    ] {
        let m = bad.as_object().unwrap().clone();
        assert_eq!(
            cam.set_properties(m).await.unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
    }
    // Silent sensor.
    let mut m = serde_json::Map::new();
    m.insert("noiseLevel".into(), serde_json::json!(0.0));
    cam.set_properties(m).await.unwrap();
    let dark = ExposureRequest {
        duration: Duration::from_millis(100),
        light: false,
        subframe: None,
    };
    let f = cam.expose(dark, &nct()).await.unwrap();
    assert_eq!(stats(&f).1, 0.0);

    cam.cool(-15.0, Duration::from_millis(100), &nct())
        .await
        .unwrap();
    wait_until(|| cam.state().status.is_some_and(|s| s.at_target_temperature)).await;
    let s = cam.state().status.unwrap();
    assert!((s.temperature_c.unwrap() + 15.0).abs() < 0.5);
    assert!(s.cooler_on && s.cooler_power_pct.unwrap() > 0.0);
}

#[tokio::test]
async fn mount_slews_tracks_and_reports_j2000() {
    let p = SimProvider::new(small_cfg());
    let m = mount(&p).await;
    let caps = m.state().capabilities.unwrap();
    assert!(caps.can_slew_alt_az && caps.can_set_pier_side);
    m.slew(eq_j2000(88.79, 7.41), &nct()).await.unwrap();
    let s = m.state().status.unwrap();
    assert!(!s.slewing && s.tracking);
    assert!((s.coordinates_j2000.ra.deg() - 88.79).abs() < 0.01);
    assert!((s.coordinates_j2000.dec.deg() - 7.41).abs() < 0.01);
    assert_eq!(s.coordinates.epoch, Epoch::JNow);
    // JNow differs from J2000 by roughly 0.3 degrees in 2026.
    assert!((s.coordinates.ra.deg() - 88.79).abs() > 0.1);
    assert!(s.site.is_some() && s.utc.is_some());
    assert!(s.time_to_meridian_s.unwrap() >= 0.0);

    // Tracking keeps the coordinates, stopping lets RA drift down.
    let ra0 = s.coordinates.ra.deg();
    tokio::time::sleep(Duration::from_millis(300)).await;
    wait_until(|| m.state().status.is_some()).await;
    assert!((m.state().status.unwrap().coordinates.ra.deg() - ra0).abs() < 1e-6);
    m.set_tracking(TrackingMode::Stopped).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let drift = ra0 - m.state().status.unwrap().coordinates.ra.deg();
    assert!(drift > 0.001 && drift < 0.01, "{drift}");
    m.set_tracking(TrackingMode::Sidereal).await.unwrap();
}

#[tokio::test]
async fn mount_alt_az_sync_park_and_flip() {
    let p = SimProvider::new(small_cfg());
    let m = mount(&p).await;
    m.slew_alt_az(
        Horizontal {
            alt: Angle::from_deg(60.0),
            az: Angle::from_deg(120.0),
        },
        &nct(),
    )
    .await
    .unwrap();
    let s = m.state().status.unwrap();
    assert!((s.alt.deg() - 60.0).abs() < 0.2, "{}", s.alt.deg());
    assert!((s.az.deg() - 120.0).abs() < 0.2, "{}", s.az.deg());

    m.sync(eq_j2000(20.0, 30.0)).await.unwrap();
    let s = m.state().status.unwrap();
    assert!((s.coordinates_j2000.ra.deg() - 20.0).abs() < 0.01);

    // Flip changes the pier side and leaves the coordinates alone.
    let before = m.state().status.unwrap();
    assert!(m.flip(&nct()).await.unwrap());
    let after = m.state().status.unwrap();
    assert_ne!(before.pier_side, after.pier_side);
    assert_ne!(after.pier_side, PierSide::Unknown);
    assert!((after.coordinates.ra.deg() - before.coordinates.ra.deg()).abs() < 0.01);

    m.set_park_position().await.unwrap();
    m.park(&nct()).await.unwrap();
    let s = m.state().status.unwrap();
    assert!(s.at_park && !s.tracking);
    assert_eq!(
        m.slew(eq_j2000(1.0, 1.0), &nct()).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    m.unpark().await.unwrap();
    assert!(!m.state().status.unwrap().at_park);
    m.find_home(&nct()).await.unwrap();
    assert!(m.state().status.unwrap().at_home);
}

#[tokio::test]
async fn mount_stop_aborts_slew() {
    let mut cfg = small_cfg();
    cfg.mount.slew_rate_deg_s = 1.0;
    let p = SimProvider::new(cfg);
    let m = mount(&p).await;
    let mm = m.clone();
    let t = tokio::spawn(async move { mm.slew(eq_j2000(200.0, -40.0), &nct()).await });
    wait_until(|| m.state().status.is_some_and(|s| s.slewing)).await;
    m.stop().await.unwrap();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!m.state().status.unwrap().slewing);
}

#[tokio::test]
async fn focuser_moves_and_validates() {
    let p = SimProvider::new(small_cfg());
    let f = focuser(&p).await;
    let caps = f.state().capabilities.unwrap();
    assert!(caps.absolute && caps.has_temperature);
    assert_eq!(f.move_to(42_000, &nct()).await.unwrap(), 42_000);
    let s = f.state().status.unwrap();
    assert_eq!(s.position, 42_000);
    assert!(!s.moving && s.temperature_c.is_some());
    assert_eq!(f.move_relative(500, &nct()).await.unwrap(), 42_500);
    assert_eq!(
        f.move_to(caps.max_step + 1, &nct()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    f.set_temperature_compensation(true).await.unwrap();
    wait_until(|| f.state().status.is_some_and(|s| s.temperature_compensation)).await;
}

#[tokio::test]
async fn focuser_halt_stops_a_slow_move() {
    let mut cfg = small_cfg();
    cfg.focuser.speed_steps_s = 1000.0;
    let p = SimProvider::new(cfg);
    let f = focuser(&p).await;
    let ff = f.clone();
    let t = tokio::spawn(async move { ff.move_to(0, &nct()).await });
    wait_until(|| f.state().status.is_some_and(|s| s.moving)).await;
    f.halt().await.unwrap();
    let r = t.await.unwrap();
    let pos = f.state().status.unwrap().position;
    assert!(pos > 0 && pos < 50_000, "{pos} {r:?}");
}

#[tokio::test]
async fn filter_wheel_selects_slots() {
    let p = SimProvider::new(small_cfg());
    let w = wheel(&p).await;
    let caps = w.state().capabilities.unwrap();
    assert_eq!(caps.names[0], "L");
    assert_eq!(caps.names.len(), caps.focus_offsets.len());
    assert_eq!(w.select(3, &nct()).await.unwrap(), 3);
    let s = w.state().status.unwrap();
    assert_eq!(s.slot, Some(3));
    assert_eq!(s.filter_name.as_deref(), Some("B"));
    assert_eq!(
        w.select(99, &nct()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    w.disconnect(DisconnectReason::User).await.unwrap();
}

#[test]
fn config_parsing() {
    let c = SimConfig::from_value(&serde_json::Value::Null).unwrap();
    assert_eq!(c.camera.width, 6248);
    let c =
        SimConfig::from_value(&serde_json::json!({"camera": {"width": 100}, "seed": 9})).unwrap();
    assert_eq!((c.camera.width, c.camera.height, c.seed), (100, 4176, 9));
    assert!(SimConfig::from_value(&serde_json::json!({"bogus": 1})).is_err());
}

/// Run with `cargo test -p ferrosky-dev-sim --release -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn bench_full_frame_render() {
    let mut cfg = SimConfig::default();
    cfg.camera.width = 6248;
    cfg.camera.height = 4176;
    let pool = FramePool::new(2);
    for color in [false, true] {
        let job = job_for(&cfg, color);
        drop(render_frame(&job, &pool));
        let t = Instant::now();
        let n = 5;
        for _ in 0..n {
            drop(render_frame(&job, &pool));
        }
        println!(
            "render 6248x4176 color={color}: {:.1} ms/frame",
            t.elapsed().as_secs_f64() * 1000.0 / f64::from(n)
        );
    }
}

#[test]
fn panel_reaches_half_well_in_one_second_at_half_output() {
    let cfg = small_cfg();
    let pool = FramePool::new(2);
    let mut job = job_for(&cfg, false);
    job.filter = ferrosky_dev_sim::config::FilterCfg::default();
    job.offset = 0;
    job.noise_scale = 0.0;
    job.duration = Duration::from_secs(1);
    job.panel_illumination = Some(0.5);
    let frame = render_frame(&job, &pool);
    let maximum = f64::from((1u32 << frame.bit_depth) - 1);
    let mean = frame.pixels.iter().map(|&p| f64::from(p)).sum::<f64>() / frame.pixels.len() as f64;
    let fraction = mean / maximum;
    assert!((0.4..0.65).contains(&fraction), "panel fraction {fraction}");
    // The panel hides the sky: no stars, so the frame is flat.
    let spread = frame.pixels.iter().max().unwrap() - frame.pixels.iter().min().unwrap();
    assert!(f64::from(spread) < 0.05 * maximum, "spread {spread}");
}
