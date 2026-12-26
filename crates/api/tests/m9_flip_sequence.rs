// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! M9 exit criterion: a simulated meridian flip completes a full sequence.
//!
//! The simulated mount derives its hour angle from the wall clock, so the test cannot
//! advance time. Instead it slews to a target 1.5 degrees (six sidereal minutes) past
//! upper transit, which is inside the simulator's default flip window of 5 to 10 minutes
//! after the meridian, and then puts the mount on the wrong pier side with `flip`. The
//! sequence captures one light frame outside the trigger's scope, then enters a block with
//! `trigger.meridianFlip` whose first item makes the trigger flip the mount back, recenter
//! on the target and capture twice more.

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
    coords::{Epoch, Equatorial, PierSide},
    kind::DeviceKind,
    units::Angle,
};
use ferrosky_proto::Job;
use ferrosky_sequencer::{Node, SequenceDoc};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{net::SocketAddr, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("m9-flip");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({"camera": {"width": 320, "height": 240}}));
        config.platesolve = Some(ferrosky_app::config::PlateSolveConfig {
            simulator: true,
            ..Default::default()
        });
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            std::sync::Arc::new(tokens),
            InstanceIdentity {
                name: "m9-flip".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            app,
        }
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))));
        let body = body.map_or_else(Body::empty, |body| {
            request = std::mem::take(&mut request).header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            Body::from(body.to_string())
        });
        let request = request.body(body).unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn wait(&self, id: Uuid, expected: JobStateKind) {
        let job = self
            .core
            .jobs()
            .wait(id, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(job.state, expected, "{:?}", job.outcome);
    }
}

async fn decode(response: Response, status: StatusCode) -> Value {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    assert_eq!(parts.status, status, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

fn light() -> Node {
    let mut node = Node::new("imaging.takeExposure");
    node.params.insert("exposureS".into(), json!(0.1));
    node.params.insert("type".into(), json!("light"));
    node.params.insert("save".into(), json!(false));
    node
}

#[tokio::test]
async fn simulated_meridian_flip_completes_a_full_sequence() {
    let rig = Rig::new().await;
    for kind in [
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::SafetyMonitor,
    ] {
        let connection = rig.core.connect_job(kind, None).unwrap();
        rig.wait(connection.id, JobStateKind::Succeeded).await;
    }

    // Park the mount on a deep-sky target six sidereal minutes past upper transit.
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
    let post_transit_side = mount.state().status.unwrap().pier_side;
    assert_eq!(post_transit_side, PierSide::West);
    assert!(mount.flip(&cancel).await.unwrap());
    let before = mount.state().status.unwrap();
    assert_eq!(before.pier_side, PierSide::East);
    let pointing = before.coordinates_j2000;

    let first = light();
    let guarded = [light(), light()];
    let first_id = first.id;
    let guarded_ids = guarded.each_ref().map(|node| node.id);
    let mut guarded_block = Node::new("container.sequential");
    guarded_block
        .triggers
        .push(Node::new("trigger.meridianFlip"));
    guarded_block.items = guarded.into();
    let mut dso = Node::new("container.deepSkyObject");
    dso.params.insert(
        "target".into(),
        json!({"raDeg": pointing.ra.deg(), "decDeg": pointing.dec.deg(), "epoch": "j2000"}),
    );
    dso.items = vec![first, guarded_block];
    let mut root = Node::new("container.sequential");
    root.items = vec![dso];

    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(SequenceDoc::new(root))),
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})))
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;

    // Chronological: capture before the flip, flip, recenter, two captures after.
    let jobs: Vec<_> = rig
        .core
        .jobs()
        .list(Some(JobStateKind::Succeeded), None)
        .into_iter()
        .rev()
        .map(|job| job.kind)
        .filter(|kind| {
            matches!(
                *kind,
                "camera.capture" | "mount.meridianFlip" | "observatory.center"
            )
        })
        .collect();
    assert_eq!(
        jobs,
        [
            "camera.capture",
            "mount.meridianFlip",
            "observatory.center",
            "camera.capture",
            "camera.capture"
        ]
    );
    assert_eq!(mount.state().status.unwrap().pier_side, post_transit_side);

    for id in std::iter::once(first_id).chain(guarded_ids) {
        let item = decode(
            rig.request(Method::GET, &format!("/sequencer/nodes/{id}"), None)
                .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(item["state"]["status"], "finished", "{item}");
    }
    assert!(rig.core.imaging().state().borrow().last_image.is_some());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
