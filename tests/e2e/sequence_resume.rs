// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Kill a daemon in the middle of a sequence and continue the run with a new process. Only
//! simulator equipment.

use ferrosky_client::{Client, ClientConfig};
use ferrosky_proto::{DeviceKindDto, FrameTypeDto, ImageListQuery, JobListQuery, JobState};
use ferrosky_sequencer::{Node, SequenceDoc};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const WAIT: Duration = Duration::from_secs(120);
const INSTANCE: &str = "seq-resume";
const FRAMES: u32 = 14;
/// Always above the horizon at the latitude of the test site.
const TARGET: [f64; 2] = [100.0, 80.0];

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

fn sequence() -> SequenceDoc {
    let mut target = node(
        "container.deepSkyObject",
        json!({
            "name": "Test field",
            "target": {"raDeg": TARGET[0], "decDeg": TARGET[1], "epoch": "j2000"},
        }),
    );
    target.items = vec![
        Node::new("mount.slew"),
        node(
            "imaging.takeExposure",
            json!({"exposureS": 3.0, "type": "light", "count": FRAMES, "save": true}),
        ),
    ];
    let mut root = Node::new("container.sequential");
    root.items = vec![target];
    SequenceDoc::new(root)
}

/// Frames that the file on disk counts as done. The daemon writes it only now and then.
async fn stored_frames(file: &Path) -> u64 {
    let Ok(text) = tokio::fs::read(file).await else {
        return 0;
    };
    let stored: Value = serde_json::from_slice(&text).expect("the file is always complete");
    let progress = stored["checkpoint"]["progress"].as_object();
    progress
        .expect("progress")
        .values()
        .filter_map(|node| node["repetitions"].as_u64())
        .max()
        .unwrap_or(0)
}

/// Light frames, without those that center the target. The last one can still be on its way to
/// the disk when a run ends, so unsaved ones count.
async fn frames(client: &Client) -> usize {
    let query = ImageListQuery {
        type_: Some(FrameTypeDto::Light),
        limit: Some(100),
        ..ImageListQuery::default()
    };
    client.images(&query).await.unwrap().items.len()
}

#[tokio::test]
async fn a_new_process_continues_the_run_of_a_killed_one() {
    let root = tempfile::tempdir().unwrap();
    let binary = daemon::binary().await.unwrap();
    let options = SpawnOptions {
        port: Some(0),
        deployment: Some("[platesolve]\nsimulator = true\n".to_owned()),
        ..SpawnOptions::default()
    };
    let mut first = daemon::spawn(binary, root.path(), INSTANCE, options)
        .await
        .unwrap();
    let api = client(&first);
    let profile = api.active_profile().await.unwrap().id;
    let site = json!({"site": {"latitudeDeg": 50.0, "longitudeDeg": 8.0}});
    api.patch_profile_settings(profile, &site).await.unwrap();
    for kind in [DeviceKindDto::Camera, DeviceKindDto::Mount] {
        let job = api.connect_and_wait(kind, None, WAIT).await.unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    }
    api.mount_unpark().await.unwrap();
    api.sequencer_load(&sequence(), None).await.unwrap();
    api.sequencer_start(false, None).await.unwrap();

    let file = first.data_dir.join("sequence-run.json");
    let done = tokio::time::timeout(WAIT, async {
        loop {
            match stored_frames(&file).await {
                0 => tokio::time::sleep(Duration::from_millis(250)).await,
                done => break done,
            }
        }
    })
    .await
    .expect("progress on disk");
    assert!(done < u64::from(FRAMES), "{done}");
    first.kill().await.unwrap();

    let second = daemon::respawn(
        binary,
        root.path(),
        INSTANCE,
        0,
        true,
        first.admin_token.clone(),
        first.read_token.clone(),
    )
    .await
    .unwrap();
    let api = client(&second);
    let offer = api.sequencer_resume_offer().await.unwrap().expect("offer");
    let next = offer.next.expect("next item");
    assert_eq!(next.kind, "imaging.takeExposure");
    assert_eq!(u64::from(next.completed), done);
    assert_eq!(offer.target_name.as_deref(), Some("Test field"));
    assert!(offer.moves_mount && !offer.earlier_night);
    // The start alone connected nothing and began nothing.
    let jobs = api.jobs(&JobListQuery::default()).await.unwrap();
    assert!(jobs.items.is_empty(), "{:?}", jobs.items);

    // Continuing leaves a parked mount parked and says why.
    api.connect_and_wait(DeviceKindDto::Mount, None, WAIT)
        .await
        .unwrap();
    let park = api.mount_park().await.unwrap();
    api.wait_job(park.id, WAIT).await.unwrap();
    let refused = api.sequencer_resume(None).await.unwrap();
    let refused = api.wait_job(refused.id, WAIT).await.unwrap();
    assert_eq!(refused.state, JobState::Failed);
    let reason = refused.error.unwrap().reason;
    assert_eq!(reason.as_deref(), Some("sequence-resume-parked"));

    api.mount_unpark().await.unwrap();
    let before = frames(&api).await;
    let job = api.sequencer_resume(None).await.unwrap();
    let job = api.wait_job(job.id, WAIT).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let remaining = usize::try_from(FRAMES - next.completed).unwrap();
    assert_eq!(frames(&api).await - before, remaining);
    assert!(api.sequencer_resume_offer().await.unwrap().is_none());
    assert!(!second.data_dir.join("sequence-run.json").exists());
    second.shutdown().await.unwrap();
}
