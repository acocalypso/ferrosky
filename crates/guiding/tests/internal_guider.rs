// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T59: the internal guider over the dev-sim world (guide camera, mount).

use std::path::Path;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_sim::{SimConfig, SimProvider};
use ferrosky_equipment::{
    ActorCtx, CameraHandle, DeviceProvider, DisconnectReason, MountHandle, TrackingMode,
};
use ferrosky_guiding::internal::guide_camera_source::GuideCameraSource;
use ferrosky_guiding::internal::internal_guider::{InternalGuider, InternalGuiderConfig};
use ferrosky_guiding::{
    DitherSpec, Guider, GuiderError, GuiderNotification, GuiderSource, GuiderState, SettleSpec,
};
use jiff::Timestamp;
use tokio::sync::broadcast;

/// The capture block is keyed by device id, which every simulator shares.
static BLOCK_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const FOCAL_LENGTH_MM: f64 = 800.0;

fn sim_cfg() -> SimConfig {
    let mut c = SimConfig::default();
    c.guide_camera.width = 640;
    c.guide_camera.height = 480;
    c.guide_camera.focal_length_mm = FOCAL_LENGTH_MM;
    // f/4: bright enough for 0.5 s guide frames
    c.guide_camera.aperture_mm = 200.0;
    c
}

async fn open(p: &SimProvider, kind: DeviceKind) -> ferrosky_equipment::AnyHandle {
    let mut d = p.discover(kind).await.unwrap();
    let mut ctx = ActorCtx::new(kind, d.remove(0));
    ctx.poll_interval = Duration::from_millis(50);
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
    let m = open(p, DeviceKind::Mount).await.as_mount().unwrap().clone();
    m.unpark().await.ok();
    m.set_tracking(TrackingMode::Sidereal).await.ok();
    m
}

fn config(
    dir: &Path,
    cam: Option<CameraHandle>,
    mount: Option<MountHandle>,
) -> InternalGuiderConfig {
    let mut cfg = InternalGuiderConfig::new(dir, "test-profile");
    cfg.profile_name = "Test".into();
    cfg.guide_camera = cam;
    cfg.mount = mount;
    cfg.phd2_dark_directories = Some(Vec::new());
    cfg.options.exposure_s = 0.5;
    cfg.options.focal_length_mm = FOCAL_LENGTH_MM;
    cfg
}

/// Waits for the first notification matching `f`.
async fn wait_for(
    rx: &mut broadcast::Receiver<GuiderNotification>,
    within: Duration,
    mut f: impl FnMut(&GuiderNotification) -> bool,
) -> GuiderNotification {
    tokio::time::timeout(within, async {
        loop {
            match rx.recv().await {
                Ok(n) if f(&n) => return n,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("notifications closed"),
            }
        }
    })
    .await
    .expect("notification within the time limit")
}

#[tokio::test]
async fn connect_needs_a_connected_guide_camera() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    cam.disconnect(DisconnectReason::User).await.unwrap();
    let g = InternalGuider::new(config(dir.path(), Some(cam.clone()), None));
    let e = g.connect(&CancellationToken::new()).await.unwrap_err();
    assert!(matches!(e, GuiderError::Failed(m) if m.contains("not connected")));
    assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
    // no capture block left behind
    assert!(GuideCameraSource::new(cam).acquire().is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_holds_the_camera_until_disconnect() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    let g = InternalGuider::new(config(dir.path(), Some(cam.clone()), None));
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    let st = g.status().borrow().clone();
    assert!(st.connected);
    assert_eq!(st.state, GuiderState::Stopped);
    assert_eq!(st.source, GuiderSource::Internal);
    assert!(
        st.camera_name
            .as_deref()
            .unwrap()
            .contains("sim:guide-camera")
    );
    let scale = st.pixel_scale_arcsec.unwrap();
    assert!(
        (scale - 206.264_806 * 3.75 / FOCAL_LENGTH_MM).abs() < 1e-3,
        "{scale}"
    );
    // connecting again is a no-op
    g.connect(&ct).await.unwrap();
    // the guider holds the capture block
    let other = GuideCameraSource::new(cam.clone());
    assert!(other.acquire().is_err());
    // without a mount guiding is refused before anything moves
    assert!(matches!(
        g.start_guiding(false, SettleSpec::default(), &ct).await,
        Err(GuiderError::InvalidState(_))
    ));
    g.disconnect().await.unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
    assert!(other.acquire().is_ok(), "the camera block is released");
    assert!(cam.is_connected(), "the guide camera stays connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lease_is_dropped_with_the_session() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    let g = InternalGuider::new(config(dir.path(), Some(cam), None));
    let lease = std::sync::Arc::new(());
    g.connect_with_lease(Box::new(lease.clone()), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(std::sync::Arc::strong_count(&lease), 2);
    g.disconnect().await.unwrap();
    assert_eq!(std::sync::Arc::strong_count(&lease), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loops_and_publishes_frames() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    let g = InternalGuider::new(config(dir.path(), Some(cam), None));
    g.connect(&CancellationToken::new()).await.unwrap();
    let mut rx = g.notifications();
    g.start_looping().await.unwrap();
    wait_for(&mut rx, Duration::from_secs(30), |n| {
        matches!(n, GuiderNotification::FrameAvailable { .. })
    })
    .await;
    let f = g.latest_frame().expect("a frame");
    assert_eq!((f.width, f.height), (640, 480));
    assert_eq!(f.pixels.len(), 640 * 480);
    assert!(g.status().borrow().state.is_capturing());
    g.stop_looping().await.unwrap();
    assert!(!g.status().borrow().state.is_capturing());
    g.disconnect().await.unwrap();
}

/// connect → loop → auto-select → calibrate → guide → dither with settle → stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guides_the_dev_sim_world() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    let m = mount(&p).await;
    let g = InternalGuider::new(config(dir.path(), Some(cam.clone()), Some(m)));
    let ct = CancellationToken::new();
    let flow = async {
        g.connect(&ct).await.unwrap();
        let mut rx = g.notifications();
        g.start_looping().await.unwrap();
        g.auto_select_star().await.unwrap();
        assert!(g.status().borrow().lock_position.is_some());

        let settle = SettleSpec {
            pixels: 1.5,
            time_s: 2.0,
            timeout_s: 60.0,
        };
        let started = Timestamp::now();
        let r = match g.start_guiding(true, settle, &ct).await {
            Ok(r) => r,
            Err(e) => panic!("{e}; alerts {:#?}", g.advanced().unwrap().recent_alerts(10)),
        };
        assert!(r.duration_s > 0.0);
        let cal = g.calibration().expect("calibrated");
        assert!(cal.ra_rate_px_per_s > 0.0);
        assert!(cal.ra_steps > 0);
        assert!(g.status().borrow().calibrated);
        assert_eq!(g.status().borrow().state, GuiderState::Guiding);

        // a few guide steps
        for _ in 0..4 {
            wait_for(&mut rx, Duration::from_secs(20), |n| {
                matches!(n, GuiderNotification::Step(_))
            })
            .await;
        }
        let r = g
            .dither(
                DitherSpec {
                    pixels: 3.0,
                    ra_only: false,
                    settle,
                },
                &ct,
            )
            .await
            .unwrap();
        assert!(r.total_frames > 0);
        for _ in 0..2 {
            wait_for(&mut rx, Duration::from_secs(20), |n| {
                matches!(n, GuiderNotification::Step(_))
            })
            .await;
        }

        let steps = g.steps_after(0, 10_000);
        assert!(steps.len() >= 6, "{} steps", steps.len());
        assert!(steps.windows(2).all(|w| w[1].seq > w[0].seq));
        let last = steps.last().unwrap().seq;
        assert_eq!(g.steps_after(last, 10).len(), 0);
        let rms = g.rms_window(started, Timestamp::now()).expect("rms");
        assert!(rms.total_px.is_finite() && rms.total_arcsec > 0.0);
        assert!(!g.pulse_log().is_empty(), "pulses were logged");
        let adv = g.advanced().unwrap().advanced_status();
        assert!(adv.window_stats.is_some());

        g.stop_guiding().await.unwrap();
        assert!(!g.status().borrow().state.is_capturing());
        g.disconnect().await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(300), flow)
        .await
        .expect("the flow finishes within 5 minutes");

    // camera released, calibration stored, guide log written
    assert!(GuideCameraSource::new(cam).acquire().is_ok());
    assert!(dir.path().join("calibrations.json").exists());
    let logs: Vec<_> = std::fs::read_dir(dir.path().join("logs"))
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(logs.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn builds_and_uses_a_dark_library() {
    let _serial = BLOCK_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let p = SimProvider::new(sim_cfg());
    let cam = guide_camera(&p).await;
    let g = InternalGuider::new(config(dir.path(), Some(cam.clone()), None));
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    g.advanced()
        .unwrap()
        .build_dark_library(0.1, 0.2, 2, &ct)
        .await
        .unwrap();
    let darks = std::fs::read_dir(dir.path().join("darks")).unwrap().count();
    assert_eq!(darks, 1);
    let status = g.advanced().unwrap().advanced_status();
    assert!(
        status
            .dark_library
            .as_deref()
            .unwrap()
            .contains("(2 darks)"),
        "{:?}",
        status.dark_library
    );
    g.disconnect().await.unwrap();
    assert!(GuideCameraSource::new(cam).acquire().is_ok());
}
