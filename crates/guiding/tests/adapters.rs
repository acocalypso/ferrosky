// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T57 host adapters against the simulator devices.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_sim::{SimConfig, SimProvider};
use ferrosky_equipment::{
    ActorCtx, CameraHandle, DeviceProvider, ExposureRequest, MountHandle, RotatorHandle,
};
use ferrosky_guide_engine::core::{
    CameraSource, CaptureRequest, GuideCameraError, GuideDirection, MountState, PierSide,
    PulseError, PulseOutput,
};
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use ferrosky_guiding::internal::guide_camera_source::GuideCameraSource;
use ferrosky_guiding::internal::mount_adapters::{
    CameraSt4PulseOutput, FerroskyMountState, MountPulseOutput, MountStateOptions,
};

/// The capture block is keyed by device id, which every simulator shares.
static BLOCK_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn cfg() -> SimConfig {
    let mut c = SimConfig::default();
    c.guide_camera.width = 320;
    c.guide_camera.height = 240;
    c
}

async fn open(p: &SimProvider, kind: DeviceKind) -> ferrosky_equipment::AnyHandle {
    let mut d = p.discover(kind).await.unwrap();
    let mut ctx = ActorCtx::new(kind, d.remove(0));
    ctx.poll_interval = Duration::from_millis(20);
    let h = p.open(ctx).await.unwrap();
    h.connect(&CancellationToken::new()).await.unwrap();
    h
}

async fn guide_camera(p: &SimProvider) -> CameraHandle {
    open(p, DeviceKind::GuideCamera)
        .await
        .as_camera()
        .unwrap()
        .clone()
}
async fn mount(p: &SimProvider) -> MountHandle {
    let h = open(p, DeviceKind::Mount).await;
    let m = h.as_mount().unwrap().clone();
    m.unpark().await.ok();
    m
}
async fn rotator(p: &SimProvider) -> RotatorHandle {
    open(p, DeviceKind::Rotator)
        .await
        .as_rotator()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn captures_a_guide_frame_and_holds_the_block() {
    let _serial = BLOCK_TESTS.lock().await;
    let p = SimProvider::new(cfg());
    let cam = guide_camera(&p).await;
    let src = GuideCameraSource::new(cam.clone());
    let ct = CancellationToken::new();

    assert!(src.is_connected());
    assert_eq!((src.sensor_width(), src.sensor_height()), (320, 240));
    assert!(src.pixel_size_um() > 0.0);
    assert!(src.name().contains("sim:guide-camera"));
    assert!(src.gain_range().is_some());

    // not reserved yet
    let err = src
        .capture(CaptureRequest::new(100.0), &ct)
        .await
        .unwrap_err();
    assert!(matches!(err, GuideCameraError::Failed(m) if m.contains("not reserved")));

    src.acquire().unwrap();
    // a second source of the same camera cannot take the block
    let other = GuideCameraSource::new(cam.clone());
    assert!(other.acquire().is_err());

    let f = src.capture(CaptureRequest::new(100.0), &ct).await.unwrap();
    assert_eq!((f.width, f.height), (320, 240));
    assert_eq!(f.pixels.len(), 320 * 240);
    assert_eq!(f.binning, 1);
    assert!((f.exposure_ms - 100.0).abs() < 1e-9);
    assert!(f.subframe.is_empty());
    assert!(f.pixels.iter().any(|&v| v > 0));

    // binning goes through the camera configuration
    let mut req = CaptureRequest::new(50.0);
    req.binning = 2;
    let f2 = src.capture(req, &ct).await.unwrap();
    assert_eq!((f2.width, f2.height, f2.binning), (160, 120, 2));

    // reconnect never touches the camera; release frees the block, the camera stays connected
    src.reconnect(&ct).await.unwrap();
    src.release();
    assert!(cam.is_connected());
    assert!(other.acquire().is_ok());
}

#[tokio::test]
async fn capture_can_be_cancelled() {
    let _serial = BLOCK_TESTS.lock().await;
    let p = SimProvider::new(cfg());
    let src = GuideCameraSource::new(guide_camera(&p).await);
    src.acquire().unwrap();
    let ct = CancellationToken::new();
    let c2 = ct.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        c2.cancel();
    });
    let started = Instant::now();
    let err = src
        .capture(CaptureRequest::new(5000.0), &ct)
        .await
        .unwrap_err();
    assert_eq!(err, GuideCameraError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));
    // usable again
    let ok = src
        .capture(CaptureRequest::new(50.0), &CancellationToken::new())
        .await;
    assert!(ok.is_ok());
}

#[tokio::test]
async fn mount_pulse_moves_the_mount_and_is_logged() {
    let p = SimProvider::new(cfg());
    let m = mount(&p).await;
    let out = MountPulseOutput::new(m.clone());
    let ct = CancellationToken::new();
    assert!(out.is_connected());
    assert!(!out.supports_simultaneous_pulses());

    let before = m.state().status.unwrap().coordinates;
    let started = Instant::now();
    out.pulse(GuideDirection::North, 400, &ct).await.unwrap();
    let after = m.state().status.unwrap().coordinates;
    assert!(started.elapsed() >= Duration::from_millis(390));
    assert!(after.dec.deg() > before.dec.deg(), "north pulse raised Dec");

    out.pulse(GuideDirection::West, 200, &ct).await.unwrap();
    // zero-length pulses are not sent
    out.pulse(GuideDirection::East, 0, &ct).await.unwrap();

    let log = out.pulse_log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].direction, GuideDirection::North);
    assert_eq!(log[0].commanded_ms, 400);
    assert!(log[0].ok);
    assert!(log[0].returned >= log[0].issued);
    assert!(log[0].round_trip_ms() >= 390.0);
    // the pulse path adds little on top of the pulse in the simulator
    assert!(
        log[0].overrun_ms() < 150.0,
        "overrun {}",
        log[0].overrun_ms()
    );

    // IsPulseGuiding is true while the pulse runs
    let out2 = Arc::new(MountPulseOutput::new(m.clone()));
    let o = out2.clone();
    let t = tokio::spawn(async move {
        o.pulse(GuideDirection::South, 600, &CancellationToken::new())
            .await
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    // the world's mount reports IsPulseGuiding while the pulse runs (the actor's snapshot is
    // only refreshed between pulses)
    assert!(p.world().mount.lock().status().pulse_guiding);
    t.await.unwrap().unwrap();
    assert!(!p.world().mount.lock().status().pulse_guiding);
    // the lean pulse refreshes the snapshot right after its reply
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!m.state().status.unwrap().pulse_guiding);
}

#[tokio::test]
async fn mount_pulse_errors() {
    let p = SimProvider::new(cfg());
    let m = mount(&p).await;
    let out = MountPulseOutput::new(m.clone());
    let ct = CancellationToken::new();
    m.park(&ct).await.unwrap();
    let e = out
        .pulse(GuideDirection::North, 100, &ct)
        .await
        .unwrap_err();
    assert!(matches!(e, PulseError::Failed(msg) if msg.contains("parked")));

    m.unpark().await.unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let e = out
        .pulse(GuideDirection::North, 500, &cancelled)
        .await
        .unwrap_err();
    assert_eq!(e, PulseError::Cancelled);
}

#[tokio::test]
async fn st4_pulse_is_accepted_during_an_exposure() {
    let p = SimProvider::new(cfg());
    let cam = guide_camera(&p).await;
    let out = CameraSt4PulseOutput::new(cam.clone());
    assert!(out.is_connected());
    assert!(!out.supports_simultaneous_pulses());
    // the simulator's ST4 port moves the shared world mount
    let m = mount(&p).await;
    let before = m.state().status.unwrap().coordinates;

    let c2 = cam.clone();
    let exposure = tokio::spawn(async move {
        c2.expose(
            ExposureRequest::light(Duration::from_millis(1500)),
            &CancellationToken::new(),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = Instant::now();
    out.pulse(GuideDirection::North, 300, &CancellationToken::new())
        .await
        .expect("ST4 pulse while exposing");
    assert!(t.elapsed() < Duration::from_millis(1000));
    let frame = exposure
        .await
        .unwrap()
        .expect("exposure survives the pulse");
    assert_eq!(frame.width, 320);

    let after = m.state().status.unwrap().coordinates;
    assert!(after.dec.deg() > before.dec.deg());
    let log = out.pulse_log();
    assert_eq!(log.len(), 1);
    assert!(log[0].ok);
}

#[tokio::test]
async fn mount_state_snapshot() {
    let p = SimProvider::new(cfg());
    let m = mount(&p).await;
    let rot = rotator(&p).await;
    let clock = Arc::new(VirtualClock::new(None));
    let state = FerroskyMountState::with_options(
        Some(m.clone()),
        Some(rot.clone()),
        MountStateOptions::default(),
        clock.clone(),
    );
    let s = state.snapshot();
    let st = m.state().status.unwrap();
    assert!(s.is_connected);
    assert!(!s.is_parked);
    assert!(s.is_tracking);
    assert!((s.declination_deg.unwrap() - st.coordinates.dec.deg()).abs() < 1e-6);
    assert!((s.right_ascension_hours.unwrap() - st.coordinates.ra.hours()).abs() < 1e-6);
    assert!(
        s.sidereal_time_hours
            .is_some_and(|t| (0.0..24.0).contains(&t))
    );
    assert_eq!(
        s.pier_side,
        match st.pier_side {
            ferrosky_core::coords::PierSide::East => PierSide::East,
            ferrosky_core::coords::PierSide::West => PierSide::West,
            ferrosky_core::coords::PierSide::Unknown => PierSide::Unknown,
        }
    );
    assert_ne!(s.pier_side, PierSide::Unknown);
    assert!(s.guide_rate_ra.is_some_and(|r| r > 0.0));
    assert!(s.guide_rate_dec.is_some_and(|r| r > 0.0));
    assert!(s.rotator_angle_deg.is_some());
    assert!(!s.rotator_turning);

    // rotator turning rule: a change seen between two reads counts as turning for the settle
    // time, then ends
    let ct = CancellationToken::new();
    let before = s.rotator_angle_deg.unwrap();
    rot.move_mechanical((before + 30.0).rem_euclid(360.0), &ct)
        .await
        .unwrap();
    clock.advance(Duration::from_secs(2));
    let s = state.snapshot();
    assert!(s.rotator_turning, "angle just changed");
    clock.advance(Duration::from_secs(5));
    assert!(!state.snapshot().rotator_turning, "settled");

    // without a mount: unknown, or optional for ST4
    let none = FerroskyMountState::new(None, None);
    assert!(!none.snapshot().is_connected);
    let opts = MountStateOptions {
        mount_optional: true,
        ..MountStateOptions::default()
    };
    let optional = FerroskyMountState::with_options(None, None, opts, clock);
    let s = optional.snapshot();
    assert!(s.is_connected && s.is_tracking && s.pier_side == PierSide::Unknown);

    // parked
    m.park(&ct).await.unwrap();
    assert!(state.snapshot().is_parked);
}
