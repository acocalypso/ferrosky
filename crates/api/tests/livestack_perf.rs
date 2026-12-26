// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T157: a loop of 200 simulator captures, saved to disk, with and without a running live-stack
//! session. The capture cadence and the p99 of the save latency (capture end to `Saved`) change
//! by at most 10 % (plus 50 ms of absolute slack on the p99: two identical runs without a session differ by
//! more than that on a busy development PC).

#[allow(
    dead_code,
    reason = "shared helper; not every test file uses every item"
)]
mod scheduler_support;
use axum::http::{Method, StatusCode};
use ferrosky_app::Event;
use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::ImageType;
use ferrosky_imaging::{CaptureRequest, ImagingEvent};
use parking_lot::Mutex;
use scheduler_support::Rig;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const FRAMES: usize = 200;

struct Run {
    cadence: Duration,
    p99: Duration,
}

async fn run(rig: &Rig) -> Run {
    let saved: Arc<Mutex<HashMap<Uuid, Instant>>> = Arc::default();
    let mut events = rig.core.bus().subscribe();
    let sink = saved.clone();
    let collector = tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            if let Event::Imaging(ImagingEvent::Saved(record)) = event.event {
                sink.lock().insert(record.id, Instant::now());
            }
        }
    });
    let token = CancellationToken::new();
    let mut ended: HashMap<Uuid, Instant> = HashMap::new();
    let started = Instant::now();
    for _ in 0..FRAMES {
        let mut request = CaptureRequest::new(Duration::from_millis(100), ImageType::Light);
        request.target_name = Some("perf".into());
        let image = rig.core.imaging().capture(request, &token).await.unwrap();
        ended.insert(image.id(), Instant::now());
    }
    let cadence = started.elapsed() / u32::try_from(FRAMES).unwrap();
    rig.core.imaging().flush().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    collector.abort();
    let saved = saved.lock();
    let mut latencies: Vec<Duration> = ended
        .iter()
        .filter_map(|(id, end)| saved.get(id).map(|at| at.saturating_duration_since(*end)))
        .collect();
    assert_eq!(latencies.len(), FRAMES, "every frame was saved");
    latencies.sort_unstable();
    Run {
        cadence,
        p99: latencies[FRAMES * 99 / 100],
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_does_not_slow_the_capture_loop() {
    let rig = Rig::with_config(|config| {
        config.sim =
            Some(json!({"camera": {"width": 1024, "height": 768, "focalLengthMm": 150.0}}));
    })
    .await;
    let job = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(10))
        .await
        .unwrap();

    // The first loop warms the disk cache and the catalogue and is discarded. Each condition is
    // then measured twice, interleaved, and the better run counts: the p99 of 200 frames is two
    // samples and a busy development PC moves it by more than the limit under test.
    let _warm_up = run(&rig).await;
    let mut without = run(&rig).await;
    let (status, created) = rig
        .call(
            Method::POST,
            "/livestack/sessions",
            Some(json!({"binning": 1})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let mut with = run(&rig).await;
    let (status, _) = rig
        .call(
            Method::POST,
            &format!("/livestack/sessions/{id}/stop"),
            None,
        )
        .await;
    assert!(status.is_success());
    let again = run(&rig).await;
    without.cadence = without.cadence.min(again.cadence);
    without.p99 = without.p99.min(again.p99);
    let (status, _) = rig
        .call(
            Method::POST,
            &format!("/livestack/sessions/{id}/start"),
            None,
        )
        .await;
    assert!(status.is_success());
    let again = run(&rig).await;
    with.cadence = with.cadence.min(again.cadence);
    with.p99 = with.p99.min(again.p99);
    let (_, list) = rig.call(Method::GET, "/livestack/sessions", None).await;
    eprintln!(
        "cadence without {:?} with {:?}; p99 without {:?} with {:?}; session {}",
        without.cadence, with.cadence, without.p99, with.p99, list["items"][0]
    );
    assert!(
        with.cadence.as_secs_f64() <= without.cadence.as_secs_f64() * 1.10,
        "cadence {:?} -> {:?}",
        without.cadence,
        with.cadence
    );
    assert!(
        with.p99.as_secs_f64() <= without.p99.as_secs_f64() * 1.10 + 0.05,
        "p99 {:?} -> {:?}",
        without.p99,
        with.p99
    );
}
