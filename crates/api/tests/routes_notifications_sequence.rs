// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Acceptance of the notification wave on the simulator: a two-filter run produces one report
//! whose counts match `GET /images` and one delivery with a preview, and a failing run produces
//! exactly one delivery.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri, header};
use axum::routing::any;
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind,
    logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::Job;
use ferrosky_sequencer::{Node, SequenceDoc};
use http_body_util::BodyExt as _;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    admin: String,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-notify-seq");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({"camera": {"width": 320, "height": 240}}));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-notify-seq".into(),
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
            admin: format!("Bearer {}", admin.unwrap()),
        }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, &self.admin)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))));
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
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    async fn connect(&self, kinds: &[DeviceKind]) {
        for kind in kinds {
            let job = self.core.connect_job(*kind, None).unwrap();
            let done = self
                .core
                .jobs()
                .wait(job.id, Duration::from_secs(8))
                .await
                .unwrap();
            assert_eq!(done.state, JobStateKind::Succeeded, "{kind:?}");
        }
    }

    async fn run(&self, doc: SequenceDoc) -> JobStateKind {
        let (status, _) = self
            .call(Method::POST, "/sequencer/load", Some(json!(doc)))
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, job) = self
            .call(Method::POST, "/sequencer/start", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let job: Job = serde_json::from_value(job).unwrap();
        self.core
            .jobs()
            .wait(job.id, Duration::from_secs(20))
            .await
            .unwrap()
            .state
    }
}

#[derive(Clone, Debug)]
struct Hit {
    method: Method,
    title: String,
    body: Bytes,
}

async fn fake() -> (String, Arc<Mutex<Vec<Hit>>>) {
    let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
    let sink = hits.clone();
    let app = Router::new().fallback(any(
        move |method: Method, _uri: Uri, headers: HeaderMap, body: Bytes| {
            let sink = sink.clone();
            async move {
                sink.lock().push(Hit {
                    method,
                    title: headers
                        .get("title")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                    body,
                });
                StatusCode::OK
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (url, hits)
}

fn light(exposure_s: f64) -> Node {
    let mut node = Node::new("imaging.takeExposure");
    node.params.insert("exposureS".into(), json!(exposure_s));
    node.params.insert("type".into(), json!("light"));
    node
}

fn slot(slot: u32) -> Node {
    let mut node = Node::new("filterWheel.switchFilter");
    node.params.insert("slot".into(), json!(slot));
    node
}

async fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..400 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn channel(rig: &Rig, url: &str, rules: &[&str]) {
    let (status, body) = rig
        .call(
            Method::POST,
            "/notifications/channels",
            Some(json!({
                "name": "Phone",
                "rules": rules,
                "settings": {"kind": "ntfy", "server": url, "topic": "astro"}
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_filter_run_creates_one_report_and_one_delivery() {
    let rig = Rig::new().await;
    let (url, hits) = fake().await;
    channel(&rig, &url, &["sessionReport"]).await;
    rig.connect(&[DeviceKind::Camera, DeviceKind::FilterWheel])
        .await;
    let mut root = Node::new("container.sequential");
    root.items = vec![slot(0), light(0.1), light(0.1), slot(1), light(0.2)];
    assert_eq!(
        rig.run(SequenceDoc::new(root)).await,
        JobStateKind::Succeeded
    );

    wait_for("the report", || !hits.lock().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hits.lock().len(), 1, "exactly one delivery");
    let hit = hits.lock()[0].clone();
    assert_eq!(hit.method, Method::PUT, "the preview rides along");
    assert!(hit.body.starts_with(&[0xFF, 0xD8]), "a JPEG");
    assert_ne!(hit.title, "");

    let (status, report) = rig
        .call(Method::GET, "/notifications/reports/latest", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let (_, images) = rig.call(Method::GET, "/images?limit=100", None).await;
    let items = images["items"].as_array().unwrap();
    let lights: Vec<_> = items.iter().filter(|i| i["type"] == "light").collect();
    assert_eq!(report["totals"]["lights"], lights.len());
    assert_eq!(report["totals"]["lights"], 3);
    let exposure: f64 = lights
        .iter()
        .map(|i| i["exposureS"].as_f64().unwrap())
        .sum();
    let reported = report["totals"]["exposureS"].as_f64().unwrap();
    assert!(
        (reported - exposure).abs() < 1e-6,
        "{reported} vs {exposure}"
    );
    let filters: f64 = report["targets"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|t| t["filters"].as_array().unwrap())
        .map(|f| f["exposureS"].as_f64().unwrap())
        .sum();
    assert!((filters - exposure).abs() < 1e-6);

    let (_, page) = rig.call(Method::GET, "/notifications/reports", None).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_run_notifies_exactly_once() {
    let rig = Rig::new().await;
    let (url, hits) = fake().await;
    channel(&rig, &url, &["sequenceFailed"]).await;
    // No camera is connected, so the exposure fails.
    let mut root = Node::new("container.sequential");
    root.items = vec![light(0.1)];
    assert_eq!(rig.run(SequenceDoc::new(root)).await, JobStateKind::Failed);
    wait_for("the delivery", || !hits.lock().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(hits.lock().len(), 1, "exactly one delivery");
    let (_, page) = rig
        .call(Method::GET, "/notifications/deliveries", None)
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["outcome"], "delivered");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
