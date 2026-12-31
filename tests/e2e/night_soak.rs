// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A night with one instance in fast motion: many short exposures with autofocus, dithering and
//! a meridian flip trigger, and a camera that disconnects between two runs. The memory of the
//! daemon must level off.
//!
//! The short version runs with the other tests. The long one:
//!
//! ```sh
//! FERROSKY_SOAK_MINUTES=60 cargo test --release -p ferrosky-e2e --test night_soak -- --ignored --nocapture
//! ```

use ferrosky_client::{Client, ClientConfig};
use ferrosky_proto::{DeviceKindDto, ImageListQuery, JobListQuery, JobState};
use ferrosky_sequencer::{Node, SequenceDoc};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(180);
/// Always above the horizon at the latitude of the test site.
const TARGET: [f64; 2] = [100.0, 80.0];
/// Pictures of one round.
const FRAMES: u32 = 30;
/// Growth that the first and the last third of the night may differ by: caches of images and
/// events fill up first, and an allocator keeps some memory.
const GROWTH: f64 = 0.10;
const GROWTH_BYTES: f64 = 24e6;

fn client(daemon: &Daemon) -> Client {
    Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap()
}

fn node(kind: &str, params: Value) -> Node {
    let mut node = Node::new(kind);
    node.params = serde_json::from_value(params).unwrap();
    node
}

fn round() -> SequenceDoc {
    let mut target = node(
        "container.deepSkyObject",
        json!({
            "name": "Soak field",
            "target": {"raDeg": TARGET[0], "decDeg": TARGET[1], "epoch": "j2000"},
        }),
    );
    target.triggers = vec![
        node("trigger.autofocusAfterExposures", json!({"count": 15})),
        node("trigger.ditherAfterExposures", json!({"count": 5})),
        Node::new("trigger.meridianFlip"),
    ];
    target.items = vec![Node::new("mount.slew")];
    target.items.extend((0..FRAMES).map(|_| {
        node(
            "imaging.takeExposure",
            json!({"exposureS": 0.05, "type": "light", "save": true}),
        )
    }));
    let mut root = Node::new("container.sequential");
    root.items = vec![target];
    SequenceDoc::new(root)
}

fn median(values: &[u64]) -> f64 {
    let mut values = values.to_vec();
    values.sort_unstable();
    values[values.len() / 2] as f64
}

async fn connect(api: &Client, kind: DeviceKindDto) {
    let job = api.connect_and_wait(kind, None, WAIT).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{kind:?}: {:?}", job.error);
}

async fn night(length: Duration) {
    let root = tempfile::tempdir().unwrap();
    let options = SpawnOptions {
        port: Some(0),
        sim_sensor: (640, 480),
        deployment: Some("[platesolve]\nsimulator = true\n".to_owned()),
        ..SpawnOptions::default()
    };
    let mut daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        root.path(),
        "night-soak",
        options,
    )
    .await
    .unwrap();
    let api = client(&daemon);
    let profile = api.active_profile().await.unwrap().id;
    let site = json!({"site": {"latitudeDeg": 50.0, "longitudeDeg": 8.0}});
    api.patch_profile_settings(profile, &site).await.unwrap();
    for kind in [
        DeviceKindDto::Camera,
        DeviceKindDto::Mount,
        DeviceKindDto::Focuser,
    ] {
        connect(&api, kind).await;
    }
    api.mount_unpark().await.unwrap();

    let started = Instant::now();
    let mut memory = Vec::new();
    let mut rounds = 0;
    // Three thirds of at least two rounds each.
    while started.elapsed() < length || rounds < 6 {
        api.sequencer_load(&round(), None).await.unwrap();
        let job = api.sequencer_start(false, None).await.unwrap();
        let done = api.wait_job(job.id, WAIT).await.unwrap();
        assert_eq!(done.state, JobState::Succeeded, "{:?}", done.error);
        rounds += 1;
        // Pictures are saved after the run counts them.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let metrics = api.system_metrics().await.unwrap();
        memory.extend(metrics.process_resident_memory_bytes);
        api.disconnect(DeviceKindDto::Camera).await.unwrap();
        connect(&api, DeviceKindDto::Camera).await;
    }
    let focused = api
        .jobs(&JobListQuery {
            kind: Some("autofocus.run".into()),
            ..JobListQuery::default()
        })
        .await
        .unwrap();
    assert!(!focused.items.is_empty(), "no autofocus ran");
    let newest = ImageListQuery {
        limit: Some(1),
        ..ImageListQuery::default()
    };
    let image = &api.images(&newest).await.unwrap().items[0];
    assert!(image.saved, "{image:?}");
    assert_eq!(memory.len(), rounds, "the memory of the daemon is unknown");
    println!(
        "night soak: {rounds} rounds, {} pictures, memory in MB: {:?}",
        rounds * FRAMES as usize,
        memory.iter().map(|b| b / 1_000_000).collect::<Vec<_>>()
    );
    let third = rounds / 3;
    let (middle, end) = (
        median(&memory[third..2 * third]),
        median(&memory[rounds - third..]),
    );
    assert!(
        end <= middle * (1.0 + GROWTH) + GROWTH_BYTES,
        "the memory keeps growing: {:.0} MB, later {:.0} MB",
        middle / 1e6,
        end / 1e6
    );
    daemon.kill().await.unwrap();
}

#[tokio::test]
async fn a_short_night_keeps_its_memory() {
    night(Duration::from_secs(45)).await;
}

#[tokio::test]
#[ignore = "soak test: runs FERROSKY_SOAK_MINUTES (default 60) minutes; run on demand with --ignored"]
async fn a_long_night_keeps_its_memory() {
    let minutes = std::env::var("FERROSKY_SOAK_MINUTES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60);
    night(Duration::from_secs(minutes * 60)).await;
}
