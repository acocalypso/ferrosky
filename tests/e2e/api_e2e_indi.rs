// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in acceptance through a dedicated INDI telescope and CCD simulator.

use ferrosky_client::{Client, ClientConfig, job_result};
use ferrosky_core::frame::FramePool;
use ferrosky_proto::{
    CaptureRequest, CaptureResult, DeviceKindDto, IndiVectorDto, JobState, MountStateDto, Page,
    PreviewQuery, SlewRequest,
};
use ferrosky_testkit::daemon::{self, SpawnOptions};
use serde_json::json;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(25);

#[tokio::test]
#[ignore = "requires a dedicated loopback indiserver with indi_simulator_telescope and indi_simulator_ccd"]
async fn real_indi_simulators_slew_and_capture() {
    let endpoint: SocketAddr = std::env::var("FERROSKY_INDI_SIM_ADDR")
        .expect("set FERROSKY_INDI_SIM_ADDR to the dedicated simulator")
        .parse()
        .unwrap();
    assert!(endpoint.ip().is_loopback());
    let dir = tempfile::tempdir().unwrap();
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        dir.path(),
        "indi-sim",
        SpawnOptions {
            sim: false,
            port: Some(0),
            deployment: Some(format!(
                "[indi]\nserver = \"{endpoint}\"\ndiscovery_ms = 750\n"
            )),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let client = Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();
    connect(&client, DeviceKindDto::Mount).await;
    connect(&client, DeviceKindDto::Camera).await;
    let vectors: Page<IndiVectorDto> = client.get_json("/indi/properties").await.unwrap();
    assert!(
        vectors
            .items
            .iter()
            .any(|vector| vector.name == "CCD_EXPOSURE")
    );
    assert!(
        vectors
            .items
            .iter()
            .any(|vector| vector.name == "EQUATORIAL_EOD_COORD")
    );
    slew(&client).await;
    capture(&client, dir.path()).await;
    daemon.shutdown().await.unwrap();
}

async fn connect(client: &Client, kind: DeviceKindDto) {
    let devices = client.rescan(kind).await.unwrap();
    let simulator = devices
        .items
        .iter()
        .find(|device| {
            device.backend == "indi"
                && device
                    .driver_info
                    .as_deref()
                    .is_some_and(|driver| driver.starts_with("indi_simulator_"))
        })
        .unwrap_or_else(|| panic!("INDI simulator is unavailable for {kind:?}"));
    client
        .connect_and_wait(kind, Some(&simulator.id), WAIT)
        .await
        .unwrap();
}

async fn slew(client: &Client) {
    let mount: MountStateDto = client.device_state(DeviceKindDto::Mount).await.unwrap();
    let mut target = mount.status.unwrap().coordinates;
    target.ra_deg = (target.ra_deg + 1.0).rem_euclid(360.0);
    let job = client
        .post_job(
            "/devices/mount/slew",
            &SlewRequest {
                target: Some(target),
                alt_az: None,
                guard: None,
            },
            Some(WAIT),
        )
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
}

async fn capture(client: &Client, directory: &std::path::Path) {
    let request: CaptureRequest = serde_json::from_value(json!({
        "exposureS": 0.5,
        "type": "light",
        "save": true,
        "binning": 1,
        "subframe": {"xPx": 0, "yPx": 0, "widthPx": 64, "heightPx": 48}
    }))
    .unwrap();
    let job = client.capture(&request, Some(WAIT)).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let id = job_result::<CaptureResult>(&job).unwrap().image_id.unwrap();
    let preview = client.preview(id, &PreviewQuery::default()).await.unwrap();
    assert!(!preview.is_empty());
    let path = directory.join("indi-capture.fits");
    let bytes = client.download_file(id, &path).await.unwrap();
    assert_eq!(bytes, path.metadata().unwrap().len());
    let (frame, _) = ferrosky_imageio::read_fits(&path, &FramePool::new(1)).unwrap();
    assert_eq!((frame.width, frame.height), (64, 48));
}

#[tokio::test]
#[ignore = "requires a Raspberry Pi 4 with connected INDI mount and 26 MP camera"]
async fn pi4_mount_p99_during_26mp_camera_downloads() {
    const FRAMES: usize = 10;
    // A real 26 MP camera delivers one frame per second. The INDI CCD simulator needs about
    // 2.2 s per 26 MP frame on a Pi 5, so simulator runs relax the cadence explicitly.
    let cadence = std::env::var("FERROSKY_INDI_PI_FRAME_INTERVAL_MS")
        .ok()
        .map_or(Duration::from_secs(1), |ms| {
            Duration::from_millis(ms.parse().expect("frame interval in milliseconds"))
        });
    let base =
        std::env::var("FERROSKY_INDI_PI_URL").expect("set FERROSKY_INDI_PI_URL to the Pi daemon");
    let token = std::env::var("FERROSKY_INDI_PI_TOKEN")
        .expect("set FERROSKY_INDI_PI_TOKEN to a scoped control token");
    let client = Client::with_http_builder(
        ClientConfig::new(base.parse().unwrap()).with_token(&token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();
    let (finished, mut done) = tokio::sync::oneshot::channel();
    let capture = async {
        let request: CaptureRequest = serde_json::from_value(json!({
            "exposureS": 0.05,
            "type": "light",
            "save": false,
            "binning": 1
        }))
        .unwrap();
        let mut ticks = tokio::time::interval(cadence);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let started = Instant::now();
        for _ in 0..FRAMES {
            ticks.tick().await;
            let job = client.capture(&request, Some(WAIT)).await.unwrap();
            assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
            let id = job_result::<CaptureResult>(&job).unwrap().image_id.unwrap();
            let frame = client.pixels(id).await.unwrap();
            let pixels = u64::from(frame.width) * u64::from(frame.height);
            assert!(
                (25_500_000..=26_500_000).contains(&pixels),
                "expected a 26 MP camera, got {pixels} pixels"
            );
        }
        let _ = finished.send(());
        let elapsed = started.elapsed();
        eprintln!("{FRAMES} frames in {elapsed:?} at a {cadence:?} cadence");
        assert!(
            elapsed <= cadence * u32::try_from(FRAMES).unwrap() + Duration::from_secs(1),
            "camera workload missed its frame cadence"
        );
    };
    let measure = async {
        let mut samples = Vec::new();
        let mut cadence = tokio::time::interval(Duration::from_millis(20));
        cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = &mut done => break,
                _ = cadence.tick() => {
                    let start = Instant::now();
                    let state: MountStateDto = client.device_state(DeviceKindDto::Mount).await.unwrap();
                    assert!(state.connected && state.status.is_some());
                    samples.push(start.elapsed());
                }
            }
        }
        assert!(samples.len() >= 200, "too few mount latency samples");
        samples.sort_unstable();
        let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
        eprintln!("mount p99 {p99:?} from {} requests", samples.len());
        assert!(p99 < Duration::from_millis(50));
    };
    tokio::join!(capture, measure);
}
