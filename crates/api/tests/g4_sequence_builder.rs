// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! G4 part 1: the sequence builder, plan presets and built-in templates over the API, and a
//! built sequence running on the simulator.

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
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::Job;
use ferrosky_sequencer::{
    SequenceDoc,
    build::{TEMPLATE_LRGB, builtin_templates},
    registry::Registry,
};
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
        let paths = Roots::under(root.path()).paths("g4-builder");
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
                name: "g4-builder".into(),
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

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        if_match: Option<&str>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))));
        if let Some(tag) = if_match {
            request = request.header(header::IF_MATCH, tag);
        }
        let body = body.map_or_else(Body::empty, |body| {
            request = std::mem::take(&mut request).header(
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
            .wait(id, Duration::from_secs(120))
            .await
            .unwrap();
        assert_eq!(job.state, expected, "{:?}", job.outcome);
    }
}

async fn decode(response: Response, status: StatusCode) -> Value {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    assert_eq!(parts.status, status, "{}", String::from_utf8_lossy(&body));
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    }
}

#[tokio::test]
async fn templates_plans_and_item_types_serve_the_builder() {
    let rig = Rig::new().await;

    let templates = decode(
        rig.request(Method::GET, "/sequences/templates", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    let templates = templates.as_array().unwrap();
    assert_eq!(templates.len(), builtin_templates().len());
    assert!(templates.iter().all(|entry| entry["builtIn"] == true));
    let path = format!("/sequences/templates/{TEMPLATE_LRGB}");
    let lrgb = decode(
        rig.request(Method::GET, &path, None, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(lrgb["name"], "Single target, LRGB, park at end");
    let deleted = decode(
        rig.request(Method::DELETE, &path, None, None).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(deleted["code"], "invalid-state");
    // Saving a copy of a built-in template makes an ordinary, editable template.
    let copy = decode(
        rig.request(
            Method::POST,
            "/sequences/templates",
            Some(json!({"name": "My LRGB", "data": lrgb["data"]})),
            None,
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(copy["builtIn"], false);

    // Shipped templates and copies load by their id, like saved sequences.
    let shipped = templates.iter().map(|entry| &entry["id"]);
    for id in shipped.chain([&copy["id"]]) {
        let loaded = decode(
            rig.request(
                Method::POST,
                "/sequencer/load",
                Some(json!({"id": id})),
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(loaded["status"], "ready", "{id}");
    }
    let unknown = decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(json!({"id": "00000000-0000-7000-8000-00000000dead"})),
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(unknown["reason"], "sequence-store-not-found");

    plan_presets_round_trip(&rig).await;

    // The builder reports the offending field.
    let rejected = decode(
        rig.request(
            Method::POST,
            "/sequences/build",
            Some(json!({"targets": [{"name": "M31", "plan": {"rows": []}}]})),
            None,
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(rejected["errors"][0]["pointer"], "/targets/0/plan/rows");

    let kinds = decode(
        rig.request(Method::GET, "/sequencer/item-types", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    let exposure = kinds
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "imaging.takeManyExposures")
        .unwrap();
    assert_eq!(exposure["group"], "imaging");
    assert_eq!(exposure["groupName"], "Imaging");
    assert!(
        exposure["expressionParams"]
            .as_array()
            .unwrap()
            .contains(&json!("exposureS"))
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

/// Plan presets: create, read with an entity tag, conditional replace, delete.
async fn plan_presets_round_trip(rig: &Rig) {
    let created = rig
        .request(
            Method::POST,
            "/sequences/plans",
            Some(json!({"name": "LRGB 60 s", "data": {"rows": [
                {"filter": "L", "exposureS": 60, "count": 20},
                {"filter": "R", "exposureS": 60, "count": 10, "gain": 100, "offset": 20, "binning": 2}
            ]}})),
            None,
        )
        .await;
    let etag = created.headers()[header::ETAG].to_str().unwrap().to_owned();
    let created = decode(created, StatusCode::CREATED).await;
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["data"]["rows"][1]["binning"], 2);
    let invalid = decode(
        rig.request(
            Method::POST,
            "/sequences/plans",
            Some(json!({"name": "Bad", "data": {"rows": [{"exposureS": -1, "count": 1}]}})),
            None,
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(invalid["errors"][0]["pointer"], "/data");
    let member = format!("/sequences/plans/{id}");
    let replacement =
        json!({"name": "L only", "data": {"rows": [{"filter": "L", "exposureS": 30, "count": 5}]}});
    decode(
        rig.request(Method::PUT, &member, Some(replacement.clone()), Some(&etag))
            .await,
        StatusCode::OK,
    )
    .await;
    decode(
        rig.request(Method::PUT, &member, Some(replacement), Some(&etag))
            .await,
        StatusCode::PRECONDITION_FAILED,
    )
    .await;
    let listed = decode(
        rig.request(Method::GET, "/sequences/plans", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(listed[0]["name"], "L only");
    decode(
        rig.request(Method::DELETE, &member, None, None).await,
        StatusCode::NO_CONTENT,
    )
    .await;
}

#[tokio::test]
async fn a_built_sequence_runs_on_the_simulator() {
    let rig = Rig::new().await;
    for kind in [
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::FilterWheel,
    ] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.wait(job.id, JobStateKind::Succeeded).await;
    }
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let position = mount.state().status.unwrap().coordinates_j2000;

    let spec = json!({
        "targets": [{
            "name": "Builder target",
            "coordinates": {
                "raDeg": position.ra.deg().round().rem_euclid(360.0),
                "decDeg": position.dec.deg().round()
            },
            "plan": {"rows": [
                {"filter": "L", "exposureS": 0.1, "count": 2},
                {"filter": "R", "exposureS": 0.1, "count": 1, "binning": 2}
            ]}
        }],
        "options": {
            "solveExposureS": 0.1,
            "parkAtEnd": true,
            "calibration": {"darksMatchingLights": 1}
        }
    });
    let document = decode(
        rig.request(Method::POST, "/sequences/build", Some(spec), None)
            .await,
        StatusCode::OK,
    )
    .await;
    let parsed: SequenceDoc = serde_json::from_value(document.clone()).unwrap();
    parsed.validate().unwrap();
    assert_eq!(Registry::default().lint(&parsed.root), []);

    decode(
        rig.request(Method::POST, "/sequencer/load", Some(document), None)
            .await,
        StatusCode::OK,
    )
    .await;
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.wait(job.id, JobStateKind::Succeeded).await;

    let mut pending = vec![&parsed.root];
    let mut visited = 0;
    while let Some(node) = pending.pop() {
        if node.items.is_empty() && node.kind != "container.startArea" {
            let state = decode(
                rig.request(
                    Method::GET,
                    &format!("/sequencer/nodes/{}", node.id),
                    None,
                    None,
                )
                .await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(state["state"]["status"], "finished", "{state}");
            visited += 1;
        }
        pending.extend(&node.items);
    }
    // Unpark, center, two light rows, park and two darks.
    assert_eq!(visited, 7);
    assert!(mount.state().status.unwrap().at_park);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
