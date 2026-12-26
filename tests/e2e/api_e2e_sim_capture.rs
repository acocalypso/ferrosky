// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Acceptance tests through real ferroskyd processes and the public Rust client.

use ferrosky_client::{Client, ClientConfig, EventStream, StreamItem, job_result};
use ferrosky_core::frame::FramePool;
use ferrosky_proto::{
    CaptureRequest, CaptureResult, DeviceKindDto, DeviceStateEvent, EventFrame, EventsResponse,
    Image, JobState, MountStateDto, PreviewQuery, Problem, ProblemCode, SlewRequest,
};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use futures::StreamExt;
use reqwest::{StatusCode, Url};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(10);
const TOPICS: &[&str] = &["device.*", "job.*", "image.*"];
const STABLE_TOPICS: &str = "job.created,job.finished,image.captured,image.saved";

fn client(url: &Url, token: &str) -> Client {
    Client::with_http_builder(
        ClientConfig::new(url.clone()).with_token(token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap()
}

fn capture_request(exposure_s: f64) -> CaptureRequest {
    serde_json::from_value(json!({"exposureS": exposure_s, "type": "light", "save": true})).unwrap()
}

async fn capture(client: &Client, exposure_s: f64) -> (Uuid, Uuid) {
    let job = client
        .capture(&capture_request(exposure_s), Some(WAIT))
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let image = job_result::<CaptureResult>(&job).unwrap().image_id.unwrap();
    (job.id, image)
}

async fn next_event(events: &mut EventStream) -> EventFrame {
    let item = events.next().await.expect("event stream ended").unwrap();
    match item {
        StreamItem::Event(event) => event,
        other => panic!("unexpected event stream state: {other:?}"),
    }
}

async fn next_matching(
    events: &mut EventStream,
    matches: impl Fn(&EventFrame) -> bool,
) -> EventFrame {
    tokio::time::timeout(WAIT, async {
        loop {
            let event = next_event(events).await;
            if matches(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for a matching event")
}

fn saved_event(event: &EventFrame, id: Uuid) -> bool {
    event.topic == "image.saved"
        && event.data["id"]
            .as_str()
            .is_some_and(|value| Uuid::parse_str(value).ok() == Some(id))
}

async fn connect_camera(client: &Client) {
    client
        .connect_and_wait(DeviceKindDto::Camera, Some("sim:camera"), WAIT)
        .await
        .unwrap();
}

async fn connect_mount(client: &Client) {
    client
        .connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), WAIT)
        .await
        .unwrap();
}

async fn wait_for_connected_state(events: &mut EventStream) {
    tokio::time::timeout(WAIT, async {
        let mut camera = false;
        let mut mount = false;
        while !camera || !mount {
            let event = next_event(events).await;
            if event.topic == "device.state" {
                let state: DeviceStateEvent = serde_json::from_value(event.data).unwrap();
                if state.connected {
                    assert!(state.status.is_some());
                    camera |= state.kind == DeviceKindDto::Camera;
                    mount |= state.kind == DeviceKindDto::Mount;
                }
            }
        }
    })
    .await
    .expect("camera and mount state were not delivered over the socket");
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
    let mount: MountStateDto = client.device_state(DeviceKindDto::Mount).await.unwrap();
    assert!(!mount.status.unwrap().slewing);
}

async fn verify_downloads(client: &Client, id: Uuid, root: &Path) {
    let preview = client
        .preview(
            id,
            &PreviewQuery {
                width: Some(128),
                format: Some("jpeg".to_owned()),
                ..PreviewQuery::default()
            },
        )
        .await
        .unwrap();
    let jpeg = image::load_from_memory_with_format(&preview, image::ImageFormat::Jpeg).unwrap();
    assert_eq!(jpeg.width(), 128);

    let path = root.join("download.fits");
    let bytes = client.download_file(id, &path).await.unwrap();
    let (frame, cards) = ferrosky_imageio::read_fits(&path, &FramePool::new(1)).unwrap();
    assert_eq!((frame.width, frame.height), (320, 240));
    assert_eq!(bytes, path.metadata().unwrap().len());
    for key in ["EXPTIME", "DATE-OBS", "INSTRUME", "XBINNING", "CCD-TEMP"] {
        assert!(
            cards.iter().any(|card| card.key == key),
            "missing FITS card {key}"
        );
    }
}

async fn verify_auth(base_url: &Url, daemon: &Daemon) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let denied = http
        .get(base_url.join("api/v1/system/info").unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        denied.headers()[reqwest::header::CONTENT_TYPE],
        "application/problem+json"
    );
    assert_eq!(
        denied.json::<Problem>().await.unwrap().code,
        ProblemCode::Unauthenticated
    );

    let reader = client(base_url, &daemon.read_token);
    assert_eq!(reader.system_info().await.unwrap().product, "Ferrosky");
    let denied = reader
        .capture(&capture_request(1.0), Some(WAIT))
        .await
        .unwrap_err();
    assert_eq!(denied.code(), Some(ProblemCode::Forbidden));
    let denied = denied.problem().unwrap();
    assert_eq!(denied.status, 403);
    assert_eq!(denied.extensions["requiredScope"], "control");
}

async fn test_addresses() -> Vec<IpAddr> {
    let mut addresses = vec![Ipv4Addr::LOCALHOST.into()];
    // Exercise two listeners where available while keeping test traffic on the host.
    if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.is_ok() {
        addresses.push(Ipv6Addr::LOCALHOST.into());
    }
    addresses
}

fn stable_topic(event: &EventFrame) -> bool {
    STABLE_TOPICS.split(',').any(|topic| event.topic == topic)
}

async fn replay_window(
    client: &Client,
    resume_after: u64,
    job_id: Uuid,
    image_id: Uuid,
) -> Vec<EventFrame> {
    tokio::time::timeout(WAIT, async {
        let mut expected = Vec::new();
        let mut cursor = resume_after;
        let mut job_finished = false;
        let mut image_saved = false;
        let job_id = job_id.to_string();
        loop {
            let window: EventsResponse = client
                .get_json(&format!(
                    "/events?after={cursor}&topics={STABLE_TOPICS}&wait=1"
                ))
                .await
                .unwrap();
            assert!(!window.gap);
            cursor = window.last_seq;
            job_finished |= window
                .events
                .iter()
                .any(|event| event.topic == "job.finished" && event.data["id"] == job_id);
            image_saved |= window
                .events
                .iter()
                .any(|event| saved_event(event, image_id));
            expected.extend(window.events);
            if job_finished && image_saved {
                return expected;
            }
        }
    })
    .await
    .expect("image save was not retained in the event journal")
}

async fn verify_replay(client: &Client, resume_after: u64, session_id: Uuid) {
    // Create events while disconnected, then compare the stable replay items with the journal.
    // State and progress topics can be coalesced, so they need not have consecutive global IDs.
    let (job_id, image_id) = capture(client, 0.02).await;
    let expected = replay_window(client, resume_after, job_id, image_id).await;
    assert!(expected.iter().any(|event| event.topic == "job.created"));
    assert!(expected.iter().any(|event| event.topic == "image.captured"));
    let mut replay = client.events(TOPICS, Some(resume_after)).await.unwrap();
    assert_eq!(replay.hello().session_id, session_id);
    let mut last = resume_after;
    for expected in expected {
        let received = next_matching(&mut replay, stable_topic).await;
        assert!(received.seq > last);
        assert_eq!(received, expected);
        last = received.seq;
    }
}

#[tokio::test]
async fn api_e2e_sim_capture() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "capture",
        SpawnOptions {
            bind: test_addresses().await,
            port: Some(0),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let base_url = Url::parse(&format!("http://{}/", daemon.listeners.last().unwrap())).unwrap();
    verify_auth(&base_url, &daemon).await;

    let client = client(&base_url, &daemon.admin_token);
    let mut events = client.events(TOPICS, Some(0)).await.unwrap();
    let info = client.system_info().await.unwrap();
    assert_eq!(events.hello().instance, info.instance);
    let session_id = events.hello().session_id;

    tokio::join!(connect_camera(&client), connect_mount(&client));
    wait_for_connected_state(&mut events).await;
    slew(&client).await;
    let (_, id) = capture(&client, 1.0).await;
    let saved = next_matching(&mut events, |event| saved_event(event, id)).await;
    drop(events);
    verify_downloads(&client, id, temp.path()).await;
    verify_replay(&client, saved.seq, session_id).await;

    daemon.shutdown().await.unwrap();
}

async fn capture_in_instance(daemon: &Daemon) -> Image {
    let client = client(daemon.base_url(), &daemon.admin_token);
    let mut events = client.events(&["image.saved"], Some(0)).await.unwrap();
    connect_camera(&client).await;
    let (_, id) = capture(&client, 0.1).await;
    next_matching(&mut events, |event| saved_event(event, id)).await;
    client.image(id).await.unwrap()
}

async fn select_instance_ports() -> [(Option<u16>, u16); 2] {
    let bind = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    if let Ok(_default_port) = bind(7420).await
        && let Ok(_rig_b_port) = bind(7421).await
    {
        return [(None, 7420), (None, 7421)];
    }

    // A development daemon may already own a well-known port. Reserve two distinct
    // alternatives before launching either instance.
    let first = bind(0).await.unwrap();
    let second = bind(0).await.unwrap();
    let first = first.local_addr().unwrap().port();
    let second = second.local_addr().unwrap().port();
    [(Some(first), first), (Some(second), second)]
}

#[tokio::test]
async fn api_e2e_two_instances() {
    let temp = tempfile::tempdir().unwrap();
    let executable = daemon::binary().await.unwrap();
    let [
        (default_port, expected_default),
        (rig_b_port, expected_rig_b),
    ] = select_instance_ports().await;
    let (default, rig_b) = tokio::try_join!(
        daemon::spawn(
            executable,
            temp.path(),
            "default",
            SpawnOptions {
                port: default_port,
                ..SpawnOptions::default()
            }
        ),
        daemon::spawn(
            executable,
            temp.path(),
            "rig-b",
            SpawnOptions {
                port: rig_b_port,
                ..SpawnOptions::default()
            }
        ),
    )
    .unwrap();

    for (daemon, expected_name, expected_port) in [
        (&default, "default", expected_default),
        (&rig_b, "rig-b", expected_rig_b),
    ] {
        let info = client(daemon.base_url(), &daemon.admin_token)
            .system_info()
            .await
            .unwrap();
        assert_eq!(info.instance.name, expected_name);
        assert_eq!(info.instance.port, expected_port);
        assert_eq!(daemon.listeners[0].port(), expected_port);
        assert_eq!(Path::new(&info.data_dir), daemon.data_dir);
    }
    assert_ne!(default.data_dir, rig_b.data_dir);
    let first = client(default.base_url(), &default.admin_token)
        .system_info()
        .await
        .unwrap();
    let second = client(rig_b.base_url(), &rig_b.admin_token)
        .system_info()
        .await
        .unwrap();
    assert_ne!(first.instance.id, second.instance.id);

    let (image_a, image_b) =
        tokio::join!(capture_in_instance(&default), capture_in_instance(&rig_b));
    assert_ne!(image_a.summary.id, image_b.summary.id);
    for (image, daemon) in [(image_a, &default), (image_b, &rig_b)] {
        assert!(image.summary.saved);
        let path = image.file.unwrap().path;
        let path = Path::new(&path);
        assert!(path.is_file());
        assert!(path.starts_with(&daemon.images_dir));
    }

    let duplicate = tokio::time::timeout(
        WAIT,
        daemon::command(executable, temp.path(), "rig-b")
            .args(["--port", "0", "--sim"])
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        duplicate.status.code(),
        Some(75),
        "{}",
        String::from_utf8_lossy(&duplicate.stderr)
    );

    tokio::try_join!(default.shutdown(), rig_b.shutdown()).unwrap();
}
