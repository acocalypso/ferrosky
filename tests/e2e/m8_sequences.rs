// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native library, live edits, event replay and capture through an isolated simulator daemon.

use ferrosky_client::{Client, ClientConfig, ClientError, StreamItem};
use ferrosky_proto::{CoverStateDto, ImageListQuery, JobState, ProblemCode, ShutterStateDto};
use ferrosky_sequencer::{
    Node, SequenceDoc,
    editor::{Edit, NodePatch},
    registry::Availability,
    runtime::{NodeStatus, RunStatus},
    store::Collection,
};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use futures::StreamExt as _;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);

fn client(daemon: &Daemon) -> Client {
    Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap()
}

fn node(kind: &str, params: Value) -> Node {
    let Value::Object(params) = params else {
        panic!("fixture parameters must be an object");
    };
    let mut node = Node::new(kind);
    node.params = params;
    node
}

#[tokio::test]
async fn sequences_survive_client_reconnect_and_accept_live_edits() {
    let temp = tempfile::tempdir().unwrap();
    let claims = serde_json::json!(temp.path().join("claims"));
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "m8sequence",
        SpawnOptions {
            port: Some(0),
            deployment: Some(format!(
                "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n"
            )),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let control = client(&daemon);
    check_import(&control).await;

    let mut target = node(
        "container.deepSkyObject",
        json!({"name": "Simulator target"}),
    );
    let connect = node(
        "equipment.connectEquipment",
        json!({"kind":"camera","deviceId":"sim:camera"}),
    );
    let pause = node("utility.wait", json!({"durationS": 600}));
    let capture = node(
        "imaging.takeExposure",
        json!({"exposureS": 0.1, "count": 1}),
    );
    let (pause_id, capture_id) = (pause.id, capture.id);
    target.items.extend([connect, pause, capture]);
    let source = serde_json::to_value(SequenceDoc::new(target)).unwrap();
    let saved = control
        .sequence_library_create(Collection::Sequences, "Simulator lights", &source)
        .await
        .unwrap();
    let loaded = control
        .sequencer_load_saved(saved.value.id, None)
        .await
        .unwrap();
    assert_eq!(control.sequencer_tree().await.unwrap().etag, loaded.etag);
    let run = control.sequencer_start(false, None).await.unwrap();
    wait_until_running(&control, pause_id).await;
    drop(control);

    let connected = client(&daemon);
    edit_exposure_count(&connected, capture_id, &loaded.etag).await;
    connected.sequencer_skip(pause_id).await.unwrap();
    let finished = connected.wait_job(run.id, WAIT).await.unwrap();
    assert_eq!(finished.state, JobState::Succeeded, "{:?}", finished.error);
    assert_eq!(
        connected.sequencer_state().await.unwrap().status,
        RunStatus::Finished
    );
    assert_eq!(
        connected
            .sequencer_node(pause_id)
            .await
            .unwrap()
            .value
            .state
            .unwrap()
            .status,
        NodeStatus::Skipped
    );
    check_saved_frames(&connected).await;
    check_events(&connected).await;
    check_observatory_actions(&connected).await;
    connected
        .sequence_library_delete(Collection::Sequences, saved.value.id, Some(&saved.etag))
        .await
        .unwrap();
    assert_eq!(
        connected
            .sequence_library(Collection::Sequences)
            .await
            .unwrap(),
        []
    );
    daemon.shutdown().await.unwrap();
}

async fn check_saved_frames(client: &Client) {
    let query = ImageListQuery {
        target: Some("Simulator target".into()),
        saved_only: Some(true),
        ..ImageListQuery::default()
    };
    tokio::time::timeout(WAIT, async {
        loop {
            let count = client.images(&query).await.unwrap().items.len();
            if count >= 2 {
                assert_eq!(count, 2);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("both frames must reach the asynchronous save queue");
}

async fn check_observatory_actions(client: &Client) {
    let mut root = Node::new("container.sequential");
    for (kind, device) in [
        ("dome", "sim:dome"),
        ("flat-device", "sim:flat-device"),
        ("rotator", "sim:rotator"),
        ("switch", "sim:switch"),
    ] {
        root.items.push(node(
            "equipment.connectEquipment",
            json!({"kind": kind, "deviceId": device}),
        ));
    }
    root.items.extend([
        Node::new("dome.closeDomeShutter"),
        Node::new("flatDevice.closeCover"),
        node("flatDevice.setBrightness", json!({"brightness": 20})),
        node("rotator.moveRotatorMechanical", json!({"angleDeg": 30})),
        node(
            "switch.setSwitchValue",
            json!({"channel":"power","value":0}),
        ),
    ]);
    client
        .sequencer_load(&SequenceDoc::new(root), None)
        .await
        .unwrap();
    let run = client.sequencer_start(false, None).await.unwrap();
    let finished = client.wait_job(run.id, WAIT).await.unwrap();
    assert_eq!(finished.state, JobState::Succeeded, "{:?}", finished.error);
    assert_eq!(
        client.dome_state().await.unwrap().status.unwrap().shutter,
        Some(ShutterStateDto::Closed)
    );
    let flat = client.flat_device_state().await.unwrap().status.unwrap();
    assert_eq!(flat.cover, Some(CoverStateDto::Closed));
    assert_eq!(flat.brightness, Some(20));
    let angle = client
        .rotator_state()
        .await
        .unwrap()
        .status
        .unwrap()
        .mechanical_position_deg
        .unwrap();
    assert!((angle - 30.0).abs() < 0.1);
    let switches = client.switch_state().await.unwrap().status.unwrap();
    let power = switches
        .channels
        .iter()
        .find(|channel| channel.id == "power")
        .unwrap();
    assert!(power.value.abs() < f64::EPSILON);
}

async fn wait_until_running(client: &Client, id: Uuid) {
    tokio::time::timeout(WAIT, async {
        loop {
            let info = client.sequencer_node(id).await.unwrap();
            if info
                .value
                .state
                .is_some_and(|state| state.status == NodeStatus::Running)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}

async fn edit_exposure_count(client: &Client, id: Uuid, etag: &str) {
    let patch = |expression| {
        Edit::Patch(
            id,
            NodePatch {
                params: Some(
                    [("count".into(), json!({"expr": expression}))]
                        .into_iter()
                        .collect(),
                ),
                ..NodePatch::default()
            },
        )
    };
    let changed = client
        .sequencer_edit(&patch("1 + 1"), Some(etag))
        .await
        .unwrap();
    assert_ne!(changed.etag, etag);
    assert!(matches!(
        client.sequencer_edit(&patch("100"), Some(etag)).await,
        Err(ClientError::Problem(problem)) if problem.code == ProblemCode::PreconditionFailed
    ));
}

async fn check_import(client: &Client) {
    let catalogue = client.sequence_item_types().await.unwrap();
    assert!(catalogue.iter().any(|entry| {
        entry.kind == "imaging.takeExposure" && entry.availability == Availability::Available
    }));
    let source = json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Items": {"$values": [{
            "$type": "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, NINA.Sequencer",
            "ExposureTime": 0.1
        }]}
    });
    let converted = client.sequence_import_nina(&source).await.unwrap();
    let tree: SequenceDoc = serde_json::from_value(converted.document).unwrap();
    assert_eq!(tree.root.items[0].kind, "imaging.takeExposure");
    assert!(
        converted
            .report
            .iter()
            .all(|entry| entry.kind != "unsupported")
    );
}

async fn check_events(client: &Client) {
    let mut stream = client.events(&["sequence.*"], Some(0)).await.unwrap();
    tokio::time::timeout(WAIT, async {
        let mut finished_node = false;
        while let Some(event) = stream.next().await {
            if let StreamItem::Event(event) = event.unwrap() {
                if event.topic == "sequence.node" {
                    finished_node |= event.data["state"]["status"] == "finished";
                }
                if event.topic == "sequence.state" && event.data["status"] == "finished" {
                    assert!(finished_node);
                    return;
                }
            }
        }
        panic!("sequence event stream finished before the run transition");
    })
    .await
    .unwrap();
}

// Run with a real desktop, FERROSKY_GUI_BIN and FERROSKYD_BIN set to absolute
// paths. The only process killed is the workstation spawned by this test.
#[tokio::test]
#[ignore = "requires a desktop and a built ferrosky-gui"]
async fn m13_gui_exit_during_exposure_preserves_the_run() {
    let temp = tempfile::tempdir().unwrap();
    let claims = json!(temp.path().join("claims"));
    let daemon=daemon::spawn(daemon::binary().await.unwrap(),temp.path(),"m13detach",
        SpawnOptions {port:Some(0),deployment:Some(format!(
            "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n"
        )),..SpawnOptions::default()}).await.unwrap();
    let (mut gui, relay) = attached_workstation(&daemon).await;
    let control = client(&daemon);
    let mut target = node(
        "container.deepSkyObject",
        json!({"name":"Simulator target"}),
    );
    target.items.extend([
        node(
            "equipment.connectEquipment",
            json!({"kind":"camera","deviceId":"sim:camera"}),
        ),
        node("imaging.takeExposure", json!({"exposureS":2.0,"count":2})),
    ]);
    control
        .sequencer_load(&SequenceDoc::new(target), None)
        .await
        .unwrap();
    let job = control.sequencer_start(false, None).await.unwrap();
    tokio::time::timeout(WAIT, async {
        while !control
            .camera_state()
            .await
            .unwrap()
            .status
            .is_some_and(|s| s.state == ferrosky_proto::CameraStateKind::Exposing)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("camera exposing");
    assert!(gui.try_wait().unwrap().is_none());
    gui.kill().await.unwrap();
    relay.abort();
    drop(control);
    let reconnected = client(&daemon);
    let finished = reconnected.wait_job(job.id, WAIT).await.unwrap();
    assert_eq!(finished.state, JobState::Succeeded, "{:?}", finished.error);
    assert_eq!(
        reconnected.sequencer_state().await.unwrap().status,
        RunStatus::Finished
    );
    check_saved_frames(&reconnected).await;
    let (mut second, relay) = attached_workstation(&daemon).await;
    check_saved_frames(&reconnected).await;
    second.kill().await.unwrap();
    relay.abort();
    daemon.shutdown().await.unwrap();
}

// A dedicated loopback relay observes the HTTP upgrade response, so a process
// that only reached the connect screen cannot make the test pass.
async fn attached_workstation(
    daemon: &Daemon,
) -> (tokio::process::Child, tokio::task::JoinHandle<()>) {
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::{TcpListener, TcpStream},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let port = daemon.base_url().port_or_known_default().unwrap();
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = ready.clone();
    let relay = tokio::spawn(async move {
        while let Ok((mut downstream, _)) = listener.accept().await {
            let signal = signal.clone();
            tokio::spawn(async move {
                let mut upstream = TcpStream::connect(("127.0.0.1", port)).await?;
                let (mut client_read, mut client_write) = downstream.split();
                let (mut server_read, mut server_write) = upstream.split();
                let responses = async {
                    let mut status = [0; 12];
                    server_read.read_exact(&mut status).await?;
                    client_write.write_all(&status).await?;
                    if &status == b"HTTP/1.1 101" {
                        signal.notify_one();
                    }
                    tokio::io::copy(&mut server_read, &mut client_write).await
                };
                tokio::select! {
                    result=tokio::io::copy(&mut client_read,&mut server_write)=>result,
                    result=responses=>result,
                }
            });
        }
    });
    let binary = std::path::PathBuf::from(std::env::var_os("FERROSKY_GUI_BIN").unwrap());
    assert!(binary.is_absolute() && binary.is_file());
    let mut gui = tokio::process::Command::new(binary)
        .arg("--remote")
        .arg(format!("http://{address}"))
        .env("FERROSKY_TOKEN", &daemon.admin_token)
        .env("NO_PROXY", "127.0.0.1")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::select! {
        result=gui.wait()=>panic!("GUI exited before connecting: {result:?}"),
        result=tokio::time::timeout(WAIT,ready.notified())=>result.expect("GUI WebSocket upgrade"),
    }
    (gui, relay)
}
