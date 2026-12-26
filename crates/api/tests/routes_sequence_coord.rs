// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence items in a dual-rig group over an in-process router (T94, T95). The group is a
//! real coordination service on the simulator: a leader whose expected follower is not
//! connected (its barriers run at once, and the history records them), a follower whose leader
//! is unreachable, or a standalone instance. Followers are scripted through the leader's
//! heartbeat and request calls.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::coord::{Caller, CoordEvent};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, Event, InstanceIdentity, config::DaemonConfig,
    jobs::JobStateKind, logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_coord::config::{OnLeaderLost, PeerRole, PeersConfig};
use ferrosky_coord::participant::GateState;
use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Epoch, Equatorial, PierSide};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_proto::coord::{
    CoordKind, CoordPhase, CoordRequestBody, CoordScope, HoldState, PeerHeartbeat,
};
use ferrosky_proto::{InstanceRole, Job};
use ferrosky_sequencer::runtime::NodeStatus;
use ferrosky_sequencer::{Node, SequenceDoc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(60);

struct Rig {
    _root: tempfile::TempDir,
    flag: PathBuf,
    core: CoreHandle,
    app: Router,
}

impl Rig {
    async fn new(peers: Option<PeersConfig>, kinds: &[DeviceKind]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("rig-a");
        paths.ensure_dirs().unwrap();
        let flag = root.path().join("unsafe.flag");
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({
            "camera": {"width": 320, "height": 240},
            "mount": {"slewRateDegS": 45.0, "flipSeconds": 1.0},
            "safety": {"unsafeFlagFile": flag},
        }));
        config.platesolve = Some(ferrosky_app::config::PlateSolveConfig {
            simulator: true,
            ..Default::default()
        });
        config.peers = peers;
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "rig-a".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        let rig = Self {
            _root: root,
            flag,
            core,
            app,
        };
        for &kind in kinds {
            let job = rig.core.connect_job(kind, None).unwrap();
            rig.wait_job(job.id, JobStateKind::Succeeded).await;
        }
        rig
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_100))));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    async fn wait_job(&self, id: Uuid, expected: JobStateKind) {
        let job = self.core.jobs().wait(id, WAIT).await.unwrap();
        assert_eq!(job.state, expected, "{:?}", job.outcome);
    }

    /// Load `root` and start it; returns the run job.
    async fn run(&self, root: Node) -> Uuid {
        let (status, body) = self
            .call(
                Method::POST,
                "/sequencer/load",
                Some(json!(SequenceDoc::new(root))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = self
            .call(Method::POST, "/sequencer/start", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        serde_json::from_value::<Job>(body).unwrap().id
    }

    async fn node_status(&self, id: Uuid) -> Value {
        let (status, body) = self
            .call(Method::GET, &format!("/sequencer/nodes/{id}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["state"].clone()
    }

    fn released(&self, kind: CoordKind) -> usize {
        self.core
            .coord()
            .history(100)
            .requests
            .iter()
            .filter(|request| request.kind == kind && request.phase == CoordPhase::Released)
            .count()
    }

    async fn stop(self) {
        shutdown(&self.core, Duration::from_secs(3)).await;
    }
}

fn leader() -> PeersConfig {
    PeersConfig {
        group: "duo".into(),
        role: PeerRole::Leader,
        expected: vec!["rig-b".into()],
        ..PeersConfig::default()
    }
}

fn node(kind: &str, params: Value) -> Node {
    let mut node = Node::new(kind);
    if let Value::Object(params) = params {
        node.params = params;
    }
    node
}

fn light(exposure_s: f64) -> Node {
    node(
        "imaging.takeExposure",
        json!({"exposureS": exposure_s, "type": "light", "save": false}),
    )
}

fn sequential(items: Vec<Node>, triggers: Vec<Node>) -> Node {
    let mut root = Node::new("container.sequential");
    root.items = items;
    root.triggers = triggers;
    root
}

async fn until(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !probe() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The scripted follower `rig-b` sends a heartbeat to the leader.
fn follower_beat(rig: &Rig) {
    rig.core
        .coord()
        .heartbeat(
            &Caller::Peer("rig-b".into()),
            &PeerHeartbeat {
                instance: "rig-b".into(),
                id: Uuid::from_u128(0xb),
                session_id: Uuid::from_u128(1),
                sequence: None,
                exposing_until: None,
            },
        )
        .unwrap();
}

#[tokio::test]
async fn dither_trigger_uses_the_barrier() {
    // Without a coalescing window each frame's dither is its own barrier.
    let peers = PeersConfig {
        coalesce_s: 0,
        ..leader()
    };
    let rig = Rig::new(Some(peers), &[DeviceKind::Camera, DeviceKind::Mount]).await;
    rig.core
        .equipment()
        .mount()
        .unwrap()
        .unpark()
        .await
        .unwrap();
    let dither = node("trigger.ditherAfterExposures", json!({"count": 1}));
    let job = rig
        .run(sequential(vec![light(0.1), light(0.1)], vec![dither]))
        .await;
    rig.wait_job(job, JobStateKind::Succeeded).await;
    // No guider: the leader dithered by mount pulses inside a barrier after each frame.
    assert_eq!(rig.released(CoordKind::Dither), 2);
    let history = rig.core.coord().history(100);
    assert!(
        history
            .requests
            .iter()
            .all(|request| request.initiator.instance == "rig-a"),
        "{history:?}"
    );
    assert!(!history.motion.is_empty(), "the pulses are motion windows");
    rig.stop().await;
}

#[tokio::test]
async fn standalone_dither_is_unchanged() {
    let rig = Rig::new(None, &[DeviceKind::Camera, DeviceKind::Mount]).await;
    let dither = node("trigger.ditherAfterExposures", json!({"count": 1}));
    let job = rig.run(sequential(vec![light(0.1)], vec![dither])).await;
    rig.wait_job(job, JobStateKind::Succeeded).await;
    // The standalone trigger still dithers through the guider job (which fails here without a
    // guider) and never involves coordination.
    let coord = rig.core.coord();
    assert_eq!(coord.role(), InstanceRole::Standalone);
    assert_eq!(coord.history(10).requests.len(), 0);
    assert!(
        rig.core
            .jobs()
            .list(None, None)
            .iter()
            .any(|job| job.kind == "guider.dither"),
        "the dither ran as a guider job"
    );
    rig.stop().await;
}

#[tokio::test]
async fn flip_runs_inside_a_barrier() {
    let rig = Rig::new(
        Some(leader()),
        &[
            DeviceKind::Camera,
            DeviceKind::Mount,
            DeviceKind::SafetyMonitor,
        ],
    )
    .await;
    // Point the mount six sidereal minutes past upper transit on the pre-flip side.
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let status = mount.state().status.unwrap();
    let target = Equatorial {
        ra: (status.sidereal_time - Angle::from_deg(1.5)).wrap_0_360(),
        dec: status.site.unwrap().latitude,
        epoch: Epoch::JNow,
    };
    let cancel = CancellationToken::new();
    tokio::time::timeout(WAIT, mount.slew(target, &cancel))
        .await
        .unwrap()
        .unwrap();
    assert!(mount.flip(&cancel).await.unwrap());
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::East);
    let pointing = mount.state().status.unwrap().coordinates_j2000;

    let mut guarded = sequential(vec![light(0.1)], vec![Node::new("trigger.meridianFlip")]);
    guarded.params.clear();
    let mut dso = node(
        "container.deepSkyObject",
        json!({"target": {"raDeg": pointing.ra.deg(), "decDeg": pointing.dec.deg(), "epoch": "j2000"}}),
    );
    dso.items = vec![guarded];
    let job = rig.run(sequential(vec![dso], Vec::new())).await;
    rig.wait_job(job, JobStateKind::Succeeded).await;

    assert_eq!(rig.released(CoordKind::MeridianFlip), 1);
    let flip = rig
        .core
        .coord()
        .history(100)
        .requests
        .into_iter()
        .find(|request| request.kind == CoordKind::MeridianFlip)
        .unwrap();
    let flip_job = rig
        .core
        .jobs()
        .list(Some(JobStateKind::Succeeded), None)
        .into_iter()
        .find(|job| job.kind == "mount.meridianFlip")
        .expect("the flip job ran");
    let executing = flip.executing_at.expect("executing").0;
    let released = flip.released_at.expect("released").0;
    let started = flip_job.started_at.expect("started");
    let finished = flip_job.finished_at.expect("finished");
    assert!(
        executing <= started && finished <= released,
        "{flip:?} {flip_job:?}"
    );
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::West);
    rig.stop().await;
}

#[tokio::test]
async fn autofocus_holds_for_its_duration() {
    let rig = Rig::new(Some(leader()), &[DeviceKind::Camera]).await;
    let mut events = rig.core.bus().subscribe();
    // No focuser: the run fails, and the hold spans exactly the attempt.
    let autofocus = node("autofocus.runAutofocus", json!({}));
    let id = autofocus.id;
    let job = rig.run(sequential(vec![autofocus], Vec::new())).await;
    rig.wait_job(job, JobStateKind::Failed).await;
    assert_eq!(rig.node_status(id).await["status"], "failed");
    let mut created = None;
    let mut released = false;
    while let Ok(stamped) = events.try_recv() {
        if let Event::Coord(event) = &stamped.event
            && let CoordEvent::Hold(ev) = event.as_ref()
        {
            match ev.state {
                HoldState::Created => {
                    assert_eq!(ev.hold.reason, "autofocus");
                    assert!(ev.hold.expires_at.0 > jiff::Timestamp::now());
                    created = Some(ev.hold.id);
                }
                HoldState::Released => {
                    assert_eq!(Some(ev.hold.id), created);
                    released = true;
                }
                HoldState::Expired => panic!("the hold expired instead of being released"),
            }
        }
    }
    assert!(created.is_some(), "the run placed an autofocus hold");
    until("the hold release", || {
        released || rig.core.coord().snapshot().holds.is_empty()
    })
    .await;
    assert_eq!(rig.core.coord().snapshot().holds.len(), 0);
    rig.stop().await;
}

#[tokio::test]
async fn boundary_wait_shows_a_node_detail() {
    let peers = PeersConfig {
        group: "duo".into(),
        role: PeerRole::Follower,
        // Nothing listens here: the link is reported lost after `link_lost_s`.
        leader: Some("http://127.0.0.1:9".into()),
        token: Some("t".into()),
        on_leader_lost: OnLeaderLost::Pause,
        heartbeat_s: 1,
        link_lost_s: 2,
        ..PeersConfig::default()
    };
    let rig = Rig::new(Some(peers), &[]).await;
    until("the leader-lost pause", || {
        rig.core.coord().gate_state() == Some(GateState::LeaderLost(OnLeaderLost::Pause))
    })
    .await;
    let mut events = rig.core.bus().subscribe();
    let note = node("utility.annotation", json!({"text": "after the gate"}));
    let id = note.id;
    let job = rig.run(sequential(vec![note], Vec::new())).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let stamped = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("no waiting detail")
            .unwrap();
        if let Event::SequenceNode { id: node, state } = &stamped.event
            && *node == id
            && state.detail.as_deref() == Some("waiting for group")
        {
            assert_eq!(state.status, NodeStatus::Running);
            break;
        }
    }
    let (status, _) = rig.call(Method::POST, "/sequencer/stop", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    rig.wait_job(job, JobStateKind::Cancelled).await;
    rig.stop().await;
}

#[tokio::test]
async fn unsafe_stops_the_run() {
    let rig = Rig::new(
        Some(leader()),
        &[DeviceKind::Mount, DeviceKind::SafetyMonitor],
    )
    .await;
    rig.core
        .equipment()
        .mount()
        .unwrap()
        .unpark()
        .await
        .unwrap();
    let wait = node("utility.wait", json!({"durationS": 600}));
    let wait_id = wait.id;
    let job = rig.run(sequential(vec![wait], Vec::new())).await;
    let core = rig.core.clone();
    until("the wait to run", || {
        core.jobs()
            .get(job)
            .is_some_and(|job| job.state == JobStateKind::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(&rig.flag, b"unsafe").unwrap();
    rig.wait_job(job, JobStateKind::Cancelled).await;
    assert_ne!(rig.node_status(wait_id).await["status"], "finished");
    until("the safetyUnsafe barrier release", || {
        rig.released(CoordKind::SafetyUnsafe) == 1
    })
    .await;
    let mount = rig.core.equipment().mount().unwrap();
    until("the park", || {
        mount.state().status.is_some_and(|status| status.at_park)
    })
    .await;
    rig.stop().await;
}

#[tokio::test]
async fn wait_for_group_returns_when_expected_peers_are_up() {
    let rig = Rig::new(Some(leader()), &[]).await;
    let wait = node("peer.waitForGroup", json!({"timeoutS": 60}));
    let job = rig.run(sequential(vec![wait], Vec::new())).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rig.core.jobs().get(job).unwrap().state,
        JobStateKind::Running,
        "the run waits for rig-b"
    );
    follower_beat(&rig);
    rig.wait_job(job, JobStateKind::Succeeded).await;
    rig.stop().await;
}

fn signal(name: &str, data: &Value) -> CoordRequestBody {
    CoordRequestBody {
        id: None,
        kind: CoordKind::Custom,
        params: json!({"name": name, "data": data}),
        scope: CoordScope::Group,
        reason: None,
    }
}

#[tokio::test]
async fn signal_reaches_a_waiting_peer() {
    let rig = Rig::new(Some(leader()), &[]).await;
    follower_beat(&rig);
    let wait = node("peer.waitForSignal", json!({"name": "go", "timeoutS": 60}));
    let id = wait.id;
    let job = rig.run(sequential(vec![wait], Vec::new())).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.core
        .coord()
        .request(Caller::Peer("rig-b".into()), signal("go", &json!(1)))
        .await
        .unwrap();
    rig.wait_job(job, JobStateKind::Succeeded).await;
    assert_eq!(rig.node_status(id).await["status"], "finished");

    // The leader's own signal goes out as a `custom` notification.
    let mut events = rig.core.bus().subscribe();
    let send = node(
        "peer.signal",
        json!({"name": "ready", "payload": {"frames": 3}}),
    );
    let job = rig.run(sequential(vec![send], Vec::new())).await;
    rig.wait_job(job, JobStateKind::Succeeded).await;
    let mut seen = false;
    while let Ok(stamped) = events.try_recv() {
        if let Event::Coord(event) = &stamped.event
            && let CoordEvent::Notification(ev) = event.as_ref()
            && ev.kind == CoordKind::Custom
        {
            assert_eq!(ev.payload, json!({"name": "ready", "data": {"frames": 3}}));
            seen = true;
        }
    }
    assert!(seen, "the signal was sent");
    rig.stop().await;
}

#[tokio::test]
async fn latched_signal_is_consumed_once() {
    let rig = Rig::new(Some(leader()), &[]).await;
    follower_beat(&rig);
    rig.core
        .coord()
        .request(Caller::Peer("rig-b".into()), signal("go", &Value::Null))
        .await
        .unwrap();
    let first = node("peer.waitForSignal", json!({"name": "go", "timeoutS": 30}));
    let second = node("peer.waitForSignal", json!({"name": "go", "timeoutS": 1}));
    let (first_id, second_id) = (first.id, second.id);
    let job = rig.run(sequential(vec![first, second], Vec::new())).await;
    rig.wait_job(job, JobStateKind::Failed).await;
    assert_eq!(rig.node_status(first_id).await["status"], "finished");
    let second = rig.node_status(second_id).await;
    assert_eq!(second["status"], "failed");
    assert!(
        second["error"].as_str().unwrap().contains("timed out"),
        "{second}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn timeouts_fail_the_item() {
    let rig = Rig::new(Some(leader()), &[]).await;
    let wait = node("peer.waitForGroup", json!({"timeoutS": 1}));
    let id = wait.id;
    let job = rig.run(sequential(vec![wait], Vec::new())).await;
    rig.wait_job(job, JobStateKind::Failed).await;
    let state = rig.node_status(id).await;
    assert_eq!(state["status"], "failed");
    assert!(
        state["error"].as_str().unwrap().contains("timed out"),
        "{state}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn peer_instructions_require_a_group() {
    let rig = Rig::new(None, &[]).await;
    let wait = node("peer.waitForGroup", json!({"timeoutS": 5}));
    let (status, body) = rig
        .call(
            Method::POST,
            "/sequencer/load",
            Some(json!(SequenceDoc::new(sequential(vec![wait], Vec::new())))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = rig
        .call(Method::POST, "/sequencer/start", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("requires a group"), "{body}");
    let (status, body) = rig
        .call(
            Method::GET,
            "/sequencer/item-types/peer.waitForSignal",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["groupName"], "Group");
    rig.stop().await;
}
