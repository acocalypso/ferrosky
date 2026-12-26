// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequences through the in-process router and an isolated simulator.

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderValue, Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind,
    logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{
    CancellationToken,
    clock::{Clock, ManualClock, SystemClock},
    kind::DeviceKind,
};
use ferrosky_proto::Job;
use ferrosky_sequencer::{ErrorBehavior, Node, SequenceDoc};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

mod dome_acceptance;
mod sequence_acceptance;
mod sequence_resume;

struct Rig {
    root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

impl Rig {
    async fn new(simulate: bool) -> Self {
        Self::with_clock(simulate, Arc::new(SystemClock)).await
    }

    async fn with_clock(simulate: bool, clock: Arc<dyn Clock>) -> Self {
        Self::with_camera(simulate, clock, json!({"width": 320, "height": 240})).await
    }

    async fn with_camera(simulate: bool, clock: Arc<dyn Clock>, camera: Value) -> Self {
        Self::in_root(tempfile::tempdir().unwrap(), simulate, clock, camera).await
    }

    /// A daemon on the files of an earlier one.
    async fn in_root(
        root: tempfile::TempDir,
        simulate: bool,
        clock: Arc<dyn Clock>,
        camera: Value,
    ) -> Self {
        let paths = Roots::under(root.path()).paths("routes-sequence");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({
            "camera": camera,
            "safety": {"unsafeFlagFile": root.path().join("unsafe")},
        }));
        if simulate {
            config.platesolve = Some(ferrosky_app::config::PlateSolveConfig {
                simulator: true,
                ..Default::default()
            });
        }
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-sequence".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = simulate;
        options.clock = clock;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self { root, core, app }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        tag: Option<&HeaderValue>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))));
        if let Some(tag) = tag {
            request = request.header(header::IF_MATCH, tag);
        }
        let body = body.map_or_else(Body::empty, |body| {
            request.headers_mut().unwrap().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            Body::from(body.to_string())
        });
        self.app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn wait(&self, id: Uuid, expected: JobStateKind) {
        let job = self
            .core
            .jobs()
            .wait(id, Duration::from_secs(8))
            .await
            .unwrap();
        assert_eq!(job.state, expected, "{:?}", job.outcome);
    }

    async fn save_template(&self, name: &str, data: SequenceDoc) -> Uuid {
        let response = self
            .request(
                Method::POST,
                "/sequences/templates",
                Some(json!({"name": name, "data": data})),
                None,
            )
            .await;
        serde_json::from_value(decode(response, StatusCode::CREATED).await["id"].clone()).unwrap()
    }

    async fn active_tree(&self) -> (HeaderValue, SequenceDoc) {
        let response = self
            .request(Method::GET, "/sequencer/tree", None, None)
            .await;
        let revision = response.headers()[header::ETAG].clone();
        let tree = serde_json::from_value(decode(response, StatusCode::OK).await).unwrap();
        (revision, tree)
    }
}

#[tokio::test]
async fn imported_nautical_dawn_wait_uses_the_current_observing_night() {
    let clock = Arc::new(ManualClock::new("2026-03-20T03:00:00Z".parse().unwrap()));
    let rig = Rig::with_clock(false, clock.clone()).await;
    let providers = decode(
        rig.request(Method::GET, "/sequencer/time-providers", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert!(
        providers
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "nauticalDawn")
    );
    let imported = decode(rig.request(Method::POST, "/sequences/import/nina", Some(json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Items": [{
            "$type": "NINA.Sequencer.SequenceItem.Utility.WaitForTime, NINA.Sequencer",
            "SelectedProvider": {"$type": "NINA.Sequencer.Utility.DateTimeProvider.NauticalDawnProvider, NINA.Sequencer"},
            "MinutesOffset": 30
        }]
    })), None).await, StatusCode::OK).await;
    let node: Uuid =
        serde_json::from_value(imported["document"]["root"]["items"][0]["id"].clone()).unwrap();
    decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(imported["document"].clone()),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let mut events = rig.core.bus().subscribe();
    let job: Job = serde_json::from_value(
        decode(
            rig.request(Method::POST, "/sequencer/start", Some(json!({})), None)
                .await,
            StatusCode::ACCEPTED,
        )
        .await,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.unwrap().event;
            if matches!(event, ferrosky_app::Event::SequenceNode { id, state }
                if id == node && state.status == ferrosky_sequencer::runtime::NodeStatus::Running)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    clock.set("2026-03-20T08:00:00Z".parse().unwrap());
    rig.wait(job.id, JobStateKind::Succeeded).await;
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn guiding_starts_on_a_mount_that_was_connected_again() {
    let rig = Rig::new(true).await;
    let connect = rig.core.connect_job(DeviceKind::Mount, None).unwrap();
    rig.wait(connect.id, JobStateKind::Succeeded).await;
    let guider = rig.core.guider().clone();
    let cancel = CancellationToken::new();
    guider
        .connect(Some(ferrosky_guiding::GuiderSource::Direct), cancel.clone())
        .await
        .unwrap();
    rig.core
        .equipment()
        .disconnect(DeviceKind::Mount)
        .await
        .unwrap();
    assert!(!rig.core.equipment().is_lost(DeviceKind::Mount));
    let connect = rig.core.connect_job(DeviceKind::Mount, None).unwrap();
    rig.wait(connect.id, JobStateKind::Succeeded).await;
    guider
        .start_guiding(false, None, cancel.clone())
        .await
        .unwrap();
    assert_eq!(
        guider.status().state,
        ferrosky_guiding::GuiderState::Guiding
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn restores_guiding_on_the_simulator_mount_before_a_light_frame() {
    let rig = Rig::new(true).await;
    for kind in [DeviceKind::Camera, DeviceKind::Mount] {
        let connect = rig.core.connect_job(kind, None).unwrap();
        rig.wait(connect.id, JobStateKind::Succeeded).await;
    }
    let guide = rig
        .core
        .guider_job("guider.connect", |guider, cancel| async move {
            guider
                .connect(Some(ferrosky_guiding::GuiderSource::Direct), cancel)
                .await?;
            Ok(Value::Null)
        })
        .unwrap();
    rig.wait(guide.id, JobStateKind::Succeeded).await;

    let mut root = Node::new("container.sequential");
    root.triggers.push(Node::new("trigger.restoreGuiding"));
    let mut light = Node::new("imaging.takeExposure");
    light.params =
        serde_json::from_value(json!({"exposureS":0.1, "type":"light", "save":false})).unwrap();
    root.items.push(light);
    decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(json!(SequenceDoc::new(root))),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let job: Job = serde_json::from_value(
        decode(
            rig.request(Method::POST, "/sequencer/start", Some(json!({})), None)
                .await,
            StatusCode::ACCEPTED,
        )
        .await,
    )
    .unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;
    assert_eq!(
        rig.core.guider().status().state,
        ferrosky_guiding::GuiderState::Guiding
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

async fn decode(response: Response, status: StatusCode) -> Value {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    assert_eq!(parts.status, status, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

fn document(children: Vec<Node>) -> SequenceDoc {
    let mut root = Node::new("container.sequential");
    root.items = children;
    SequenceDoc::new(root)
}

#[tokio::test]
async fn sequence_centers_syncs_and_saves_in_the_simulator() {
    let rig = Rig::new(true).await;
    for kind in [DeviceKind::Camera, DeviceKind::Mount, DeviceKind::Rotator] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.wait(job.id, JobStateKind::Succeeded).await;
    }
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let position = mount.state().status.unwrap().coordinates_j2000;
    let mut target = Node::new("container.deepSkyObject");
    target.params.insert(
        "target".into(),
        json!({
            "raDeg": position.ra.deg().round(), "decDeg": position.dec.deg().round(), "epoch": "j2000"
        }),
    );
    for (kind, angle) in [
        ("plateSolve.center", None),
        ("plateSolve.solveAndSync", None),
        ("plateSolve.centerAndRotate", Some(6.0)),
        ("plateSolve.solveAndRotate", Some(11.0)),
    ] {
        let mut step = Node::new(kind);
        step.params
            .insert("capture".into(), json!({"exposureS": 0.1}));
        if let Some(angle) = angle {
            step.params.insert("positionAngleDeg".into(), json!(angle));
        }
        target.items.push(step);
    }
    let mut save = Node::new("utility.saveSequence");
    save.params
        .insert("name".into(), json!("Saved by sequence"));
    target.items.push(save);
    let ids: Vec<_> = target.items.iter().map(|node| node.id).collect();
    let document = json!(SequenceDoc::new(target));
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(document.clone()),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;
    for id in ids {
        let state = decode(
            rig.request(Method::GET, &format!("/sequencer/nodes/{id}"), None, None)
                .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(state["state"]["status"], "finished", "{state}");
    }
    let library = decode(
        rig.request(Method::GET, "/sequences", None, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(library[0]["name"], "Saved by sequence");
    assert_eq!(library[0]["data"], document);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn sequence_confirmation_uses_the_prompt_api_and_can_stop_the_run() {
    let rig = Rig::new(false).await;
    let mut prompt = Node::new("utility.messageBox");
    prompt
        .params
        .insert("text".into(), json!("Continue this sequence?"));
    prompt.error_behavior = ErrorBehavior::Continue;
    let mut next = Node::new("utility.annotation");
    next.params.insert("text".into(), json!("Continuation"));
    let next_id = next.id;
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(document(vec![prompt, next]))),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    for (answer, expected) in [(0, JobStateKind::Succeeded), (1, JobStateKind::Cancelled)] {
        let started = rig
            .request(Method::POST, "/sequencer/start", Some(json!({})), None)
            .await;
        let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
        let prompt_id = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(prompt) = rig.core.prompts().open().first() {
                    break prompt.id;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let response = rig
            .request(
                Method::POST,
                &format!("/prompts/{prompt_id}/answer"),
                Some(json!({"option":answer})),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        rig.wait(job.id, expected).await;
        let next = decode(
            rig.request(
                Method::GET,
                &format!("/sequencer/nodes/{next_id}"),
                None,
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        if answer == 0 {
            assert_eq!(next["state"]["status"], "finished");
        } else {
            assert_eq!(next["state"]["status"], "skipped");
        }
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn replaces_a_node_in_place_and_rejects_stale_unknown_and_root_replacements() {
    let rig = Rig::new(false).await;
    let mut block = Node::new("container.sequential");
    let wait = Node::new("utility.wait");
    let wait_id = wait.id;
    block.items.push(wait.clone());
    let block_id = block.id;
    let sequence = document(vec![block.clone()]);
    let root_id = sequence.root.id;
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(sequence)), None)
        .await;
    let tag = loaded.headers()[header::ETAG].clone();

    block.params.insert("name".into(), json!("Replaced"));
    block.items[0].params.insert("durationS".into(), json!(3));
    // The path decides which node this is, not the ID in the body.
    block.id = Uuid::now_v7();
    let path = format!("/sequencer/nodes/{block_id}");
    let replaced = rig
        .request(Method::PUT, &path, Some(json!(block)), Some(&tag))
        .await;
    let current = replaced.headers()[header::ETAG].clone();
    let result = decode(replaced, StatusCode::OK).await;
    assert_eq!(result["id"], json!(block_id));
    let child = decode(
        rig.request(
            Method::GET,
            &format!("/sequencer/nodes/{wait_id}"),
            None,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(child["node"]["params"]["durationS"], 3);

    for (id, tag, status) in [
        (block_id, &tag, StatusCode::PRECONDITION_FAILED),
        (Uuid::now_v7(), &current, StatusCode::NOT_FOUND),
        (root_id, &current, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let response = rig
            .request(
                Method::PUT,
                &format!("/sequencer/nodes/{id}"),
                Some(json!(Node::new("utility.wait"))),
                Some(tag),
            )
            .await;
        assert_eq!(response.status(), status);
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

type EventReceiver =
    tokio::sync::broadcast::Receiver<ferrosky_core::bus::Stamped<ferrosky_app::Event>>;

/// The revision that the next `sequence.changed` event reports.
async fn next_revision(events: &mut EventReceiver) -> String {
    loop {
        if let ferrosky_app::Event::SequenceChanged { structure_revision } =
            events.recv().await.unwrap().event.clone()
        {
            return structure_revision;
        }
    }
}

async fn the_profile_stays_during_a_run(rig: &Rig) {
    let other = rig
        .request(
            Method::POST,
            "/profiles",
            Some(json!({"name": "Other rig"})),
            None,
        )
        .await;
    let other = decode(other, StatusCode::CREATED).await;
    assert_eq!(other["siteConfigured"], false);
    let switch = rig
        .request(
            Method::PUT,
            "/profiles/active",
            Some(json!({"id": other["id"]})),
            None,
        )
        .await;
    assert_eq!(
        decode(switch, StatusCode::CONFLICT).await["reason"],
        "sequence-running"
    );
}

#[tokio::test]
async fn rejects_stale_edits_and_cancels_the_claimed_run() {
    let rig = Rig::new(false).await;
    let mut wait = Node::new("utility.wait");
    wait.params
        .insert("durationS".into(), json!({"expr": "10 * 6"}));
    let wait_id = wait.id;
    let sequence = document(vec![wait]);
    let doc = json!(sequence);
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(doc.clone()), None)
        .await;
    let tag = loaded.headers()[header::ETAG].clone();
    let initial = decode(loaded, StatusCode::OK).await;
    let tree = rig
        .request(Method::GET, "/sequencer/tree", None, None)
        .await;
    assert_eq!(tree.headers()[header::ETAG], tag);
    assert_eq!(decode(tree, StatusCode::OK).await, doc);

    let path = format!("/sequencer/nodes/{wait_id}");
    let mut events = rig.core.bus().subscribe();
    let changed = rig
        .request(
            Method::PATCH,
            &path,
            Some(json!({"attempts": 2})),
            Some(&tag),
        )
        .await;
    let new_tag = changed.headers()[header::ETAG].clone();
    assert_ne!(new_tag, tag);
    let changed = decode(changed, StatusCode::OK).await;
    assert_ne!(changed["structureRevision"], initial["structureRevision"]);
    let told = next_revision(&mut events).await;
    assert_eq!(changed["structureRevision"], told);
    let stale = decode(
        rig.request(Method::DELETE, &path, None, Some(&tag)).await,
        StatusCode::PRECONDITION_FAILED,
    )
    .await;
    assert_eq!(stale["currentEtag"], changed["structureRevision"]);

    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let location = started.headers()[header::LOCATION].clone();
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    assert_eq!(location, format!("/api/v1/jobs/{}", job.id));
    let conflict = rig
        .request(Method::POST, "/sequencer/reset", None, None)
        .await;
    assert_eq!(
        decode(conflict, StatusCode::CONFLICT).await["code"],
        "sequence-running"
    );

    the_profile_stays_during_a_run(&rig).await;

    // Stop only when the run has reached the step.
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let nodes = rig
                .request(Method::GET, "/sequencer/nodes", None, None)
                .await;
            let nodes = decode(nodes, StatusCode::OK).await;
            if nodes["nodes"].to_string().contains(&wait_id.to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the step never started");
    let stopped = rig
        .request(Method::POST, "/sequencer/stop", None, None)
        .await;
    assert_eq!(stopped.status(), StatusCode::NO_CONTENT);
    rig.wait(job.id, JobStateKind::Cancelled).await;
    let state = decode(
        rig.request(Method::GET, "/sequencer/state", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert!(matches!(
        state["status"].as_str(),
        Some("stopped" | "ready")
    ));
    // A client that joins now still learns what the steps did.
    let nodes = decode(
        rig.request(Method::GET, "/sequencer/nodes", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert!(nodes["lastSeq"].is_u64(), "{nodes}");
    assert!(
        nodes["nodes"].to_string().contains(&wait_id.to_string()),
        "{nodes}"
    );
    assert_eq!(
        rig.request(Method::POST, "/sequencer/reset", None, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

fn link(template: Uuid) -> Node {
    let mut node = Node::new("container.linkedTemplate");
    node.params.insert("templateId".into(), json!(template));
    node
}

#[tokio::test]
async fn loads_linked_templates_with_stable_ids_and_rejects_a_cycle() {
    let rig = Rig::new(false).await;
    let mut annotation = Node::new("utility.annotation");
    annotation
        .params
        .insert("text".into(), json!("Template note"));
    let source_id = annotation.id;
    let inner = rig.save_template("Inner", document(vec![annotation])).await;
    let outer = rig
        .save_template("Outer", document(vec![link(inner)]))
        .await;
    let mut unresolved_legacy = Node::new("container.linkedTemplate");
    unresolved_legacy.enabled = false;
    let submitted = document(vec![link(outer), link(outer), unresolved_legacy]);
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(submitted)),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let (revision, tree) = rig.active_tree().await;
    let get_annotation = |index: usize| &tree.root.items[index].items[0].items[0].items[0].items[0];
    assert_eq!(get_annotation(0).params["text"], "Template note");
    assert_ne!(get_annotation(0).id, source_id);
    assert_ne!(get_annotation(0).id, get_annotation(1).id);
    assert!(tree.root.items[2].items.is_empty() && !tree.root.items[2].enabled);

    let reloaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(tree)),
            Some(&revision),
        )
        .await;
    assert_eq!(reloaded.status(), StatusCode::OK);
    assert_eq!(reloaded.headers()[header::ETAG], revision);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;

    let cycle = document(vec![link(outer)]);
    let changed = rig
        .request(
            Method::PUT,
            &format!("/sequences/templates/{inner}"),
            Some(json!({"name":"Cycle","data":cycle})),
            None,
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);
    let rejected = decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(json!(submitted)),
            None,
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(
        rejected["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("cycle")
    );
    assert_eq!(rig.active_tree().await, (revision, tree));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn imports_saves_loads_and_executes_a_simulator_capture() {
    let rig = Rig::new(true).await;
    let camera = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    rig.wait(camera.id, JobStateKind::Succeeded).await;

    let nina = json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Triggers": [{
            "$type": "NINA.Sequencer.Trigger.Guider.DitherAfterExposures, NINA.Sequencer",
            "AfterExposures": 0
        }],
        "Items": {
            "$values": [
                {"$type": "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, NINA.Sequencer",
                 "ExposureTime": 0.1, "ImageType": "LIGHT"}
            ],
        }
    });
    let result = decode(
        rig.request(Method::POST, "/sequences/import/nina", Some(nina), None)
            .await,
        StatusCode::OK,
    )
    .await;
    let mut sequence: SequenceDoc = serde_json::from_value(result["document"].clone()).unwrap();
    let capture = &mut sequence.root.items[0];
    assert_eq!(capture.kind, "imaging.takeExposure");
    capture.error_behavior = ErrorBehavior::Abort;
    capture
        .params
        .insert("exposureS".into(), json!({"expr":"0.05 + 0.05"}));
    capture
        .params
        .insert("count".into(), json!({"expr":"2.0 / 2.0"}));
    capture.params.insert("save".into(), json!(false));
    let capture_id = capture.id;
    let mut measurements = Node::new("utility.waitUntil");
    measurements.params.insert(
        "expression".into(),
        json!(concat!(
            "Defined('image.mean') && Between(image.mean,image.min,image.max) ",
            "&& Between(astro.sunAltDeg,-90,90) && Between(astro.moonIlluminationFraction,0,1)"
        )),
    );
    let measurements_id = measurements.id;
    sequence.root.items.push(measurements);
    let saved = rig
        .request(
            Method::POST,
            "/sequences",
            Some(json!({"name":"One exposure","data":sequence})),
            None,
        )
        .await;
    let tag = saved.headers()[header::ETAG].clone();
    let location = saved.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let saved = decode(saved, StatusCode::CREATED).await;
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!({"id":saved["id"]})),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    assert_eq!(
        rig.request(
            Method::GET,
            location.strip_prefix("/api/v1").unwrap(),
            None,
            None
        )
        .await
        .headers()[header::ETAG],
        tag
    );

    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;
    for id in [capture_id, measurements_id] {
        let item = decode(
            rig.request(Method::GET, &format!("/sequencer/nodes/{id}"), None, None)
                .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(item["state"]["status"], "finished", "{item}");
    }
    assert!(rig.core.imaging().state().borrow().last_image.is_some());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn astronomical_waits_inherit_the_target_and_elapsed_conditions_cancel_children() {
    let rig = Rig::new(false).await;
    let mut constant = Node::new("variable.constant");
    constant.params.insert("name".into(), json!("ready"));
    constant.params.insert("expression".into(), json!("true"));
    let mut until = Node::new("utility.waitUntil");
    until.params.insert("expression".into(), json!("ready"));
    let horizon = Node::new("utility.waitUntilAboveHorizon");
    let horizon_id = horizon.id;
    let until_id = until.id;
    let mut target = Node::new("container.deepSkyObject");
    target.params.insert(
        "target".into(),
        json!({"raDeg": 0.0, "decDeg": 90.0, "epoch": "jnow"}),
    );
    target.items = vec![constant, until, horizon];

    let mut limit = Node::new("condition.timeSpan");
    limit.params.insert("durationS".into(), json!(0.5));
    let mut long_wait = Node::new("utility.wait");
    long_wait.params.insert("durationS".into(), json!(60));
    let wait_id = long_wait.id;
    let mut timed = Node::new("container.sequential");
    timed.conditions = vec![limit];
    timed.items = vec![long_wait];
    let sequence = document(vec![target, timed]);

    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(sequence)), None)
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;

    for (id, status) in [
        (until_id, "finished"),
        (horizon_id, "finished"),
        (wait_id, "skipped"),
    ] {
        let item = decode(
            rig.request(Method::GET, &format!("/sequencer/nodes/{id}"), None, None)
                .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(item["state"]["status"], status);
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn meridian_trigger_flips_the_simulator_before_light_acquisition() {
    use ferrosky_core::{
        CancellationToken,
        coords::{Epoch, Equatorial, PierSide},
        units::Angle,
    };

    let rig = Rig::new(true).await;
    for kind in [
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::SafetyMonitor,
    ] {
        let connection = rig.core.connect_job(kind, None).unwrap();
        rig.wait(connection.id, JobStateKind::Succeeded).await;
    }

    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let status = mount.state().status.unwrap();
    let target = Equatorial {
        ra: (status.sidereal_time - Angle::from_deg(1.5)).wrap_0_360(),
        dec: status.site.unwrap().latitude,
        epoch: Epoch::JNow,
    };
    let cancel = CancellationToken::new();
    tokio::time::timeout(Duration::from_secs(35), mount.slew(target, &cancel))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::West);
    assert!(mount.flip(&cancel).await.unwrap());
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::East);

    let capture = |frame_type: &str| {
        let mut node = Node::new("imaging.takeExposure");
        node.params.insert("exposureS".into(), json!(0.1));
        node.params.insert("type".into(), json!(frame_type));
        node.params.insert("save".into(), json!(false));
        node
    };
    let mut sequence = document(vec![capture("dark"), capture("light"), capture("light")]);
    sequence
        .root
        .triggers
        .push(Node::new("trigger.meridianFlip"));
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(sequence)), None)
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;
    let jobs: Vec<_> = rig
        .core
        .jobs()
        .list(Some(JobStateKind::Succeeded), None)
        .into_iter()
        .map(|job| job.kind)
        .filter(|kind| matches!(*kind, "mount.meridianFlip" | "camera.capture"))
        .collect();
    // Newest first: the flip protects every item inside the window, including the dark.
    assert_eq!(
        jobs,
        [
            "camera.capture",
            "camera.capture",
            "camera.capture",
            "mount.meridianFlip"
        ]
    );
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::West);
    assert!(rig.core.imaging().state().borrow().last_image.is_some());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn drift_trigger_solves_the_science_frame_and_centers_before_the_next_exposure() {
    use ferrosky_app::jobs::JobOutcome;

    let rig = Rig::new(true).await;
    for kind in [DeviceKind::Camera, DeviceKind::Mount] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.wait(job.id, JobStateKind::Succeeded).await;
    }

    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let pointing = mount.state().status.unwrap().coordinates_j2000;
    let mut target = Node::new("container.deepSkyObject");
    target.params.insert(
        "target".into(),
        json!({"raDeg": pointing.ra.deg(), "decDeg": pointing.dec.deg() + 0.5}),
    );
    let mut trigger = Node::new("trigger.centerAfterDrift");
    trigger.params.insert("count".into(), json!(1));
    trigger.params.insert("distanceArcmin".into(), json!(5.0));
    trigger
        .params
        .insert("capture".into(), json!({"exposureS": 0.1}));
    target.triggers.push(trigger);
    for _ in 0..2 {
        let mut light = Node::new("imaging.takeExposure");
        light.params.insert("exposureS".into(), json!(0.1));
        light.params.insert("save".into(), json!(false));
        target.items.push(light);
    }

    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(SequenceDoc::new(target))),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;

    let jobs: Vec<_> = rig
        .core
        .jobs()
        .list(Some(JobStateKind::Succeeded), None)
        .into_iter()
        .rev()
        .filter(|job| {
            matches!(
                job.kind,
                "camera.capture" | "platesolve.solve" | "observatory.center"
            )
        })
        .collect();
    assert_eq!(
        jobs.iter().map(|job| job.kind).collect::<Vec<_>>(),
        [
            "camera.capture",
            "platesolve.solve",
            "observatory.center",
            "camera.capture",
            "platesolve.solve"
        ]
    );
    let outcome = |index: usize| match jobs[index].outcome.as_ref() {
        Some(JobOutcome::Succeeded(result)) => result,
        _ => panic!("missing successful result for {}", jobs[index].kind),
    };
    assert_eq!(outcome(0)["imageId"], outcome(1)["imageId"]);
    assert_eq!(outcome(3)["imageId"], outcome(4)["imageId"]);
    assert!(outcome(2)["errorArcsec"].as_f64().unwrap() <= 30.0);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn library_lists_readable_entries_when_one_record_is_damaged() {
    let rig = Rig::new(false).await;
    let saved = decode(
        rig.request(
            Method::POST,
            "/sequences",
            Some(json!({"name": "Good", "data": document(Vec::new())})),
            None,
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let directory = rig.core.paths().sequences.join("documents");
    std::fs::write(
        directory.join(format!("{}.json", Uuid::now_v7())),
        "{ damaged",
    )
    .unwrap();
    let listed = decode(
        rig.request(Method::GET, "/sequences", None, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], saved["id"]);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn catalogue_offers_staged_triggers_and_flats_with_closed_schemas() {
    let rig = Rig::new(false).await;
    for kind in [
        "trigger.customTrigger",
        "trigger.triggerOnUnsafe",
        "trigger.programmableMeridianFlip",
        "flatDevice.autoBrightnessFlat",
        "flatDevice.autoExposureFlat",
        "flatDevice.skyFlat",
        "flatDevice.trainedFlatExposure",
        "flatDevice.trainedDarkFlatExposure",
    ] {
        let item = decode(
            rig.request(
                Method::GET,
                &format!("/sequencer/item-types/{kind}"),
                None,
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(item["availability"]["status"], "available", "{kind}");
        assert_eq!(
            item["paramsSchema"]["additionalProperties"], false,
            "{kind}"
        );
    }
    let staged = decode(
        rig.request(
            Method::GET,
            "/sequencer/item-types/trigger.programmableMeridianFlip",
            None,
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(staged["traits"]["stages"], "around");
    assert_eq!(staged["traits"]["meridianFlip"], true);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn tree_and_node_reads_share_the_cached_revision() {
    let rig = Rig::new(false).await;
    let note = Node::new("utility.annotation");
    let id = note.id;
    decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(json!(document(vec![note]))),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let (tag, tree) = rig.active_tree().await;
    assert_eq!(
        tag.to_str().unwrap().trim_matches('"'),
        tree.revision().unwrap()
    );
    let node = rig
        .request(Method::GET, &format!("/sequencer/nodes/{id}"), None, None)
        .await;
    assert_eq!(node.headers()[header::ETAG], tag);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
