// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment lifecycle through the in-process HTTP router and simulator camera.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::{DaemonConfig, PlateSolveConfig},
    jobs::JobStateKind,
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::{
    EventsResponse, PolarEndReason, PolarEndedEvent, PolarSessionDto, PolarSessionStatus,
    PolarStep, Uuid,
};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

async fn request(router: &Router, method: Method, path: &str, body: Option<&Value>) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
    let body = match body {
        Some(body) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn session(response: Response, expected: StatusCode) -> PolarSessionDto {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    assert_eq!(parts.status, expected, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

async fn assert_ended_event(router: &Router, id: Uuid) {
    let response = request(
        router,
        Method::GET,
        "/api/v1/events?topics=polar.ended&wait=2",
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let events: EventsResponse = serde_json::from_slice(&bytes).unwrap();
    let event = events
        .events
        .into_iter()
        .find(|event| event.topic == "polar.ended")
        .unwrap();
    let event: PolarEndedEvent = serde_json::from_value(event.data).unwrap();
    assert_eq!(event.session_id, id);
    assert_eq!(event.reason, PolarEndReason::Cancelled);
}

async fn simulator() -> (tempfile::TempDir, CoreHandle) {
    let root = tempfile::tempdir().unwrap();
    let paths = Roots::under(root.path()).paths("routes-polar");
    paths.ensure_dirs().unwrap();
    let config = DaemonConfig {
        platesolve: Some(PlateSolveConfig {
            simulator: true,
            ..PlateSolveConfig::default()
        }),
        ..DaemonConfig::default()
    };
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut options = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "routes-polar".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    options.sim = true;
    let core = Core::start(options).await.unwrap();
    let camera = core.connect_job(DeviceKind::Camera, None).unwrap();
    let camera = core
        .jobs()
        .wait(camera.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(
        camera.state,
        JobStateKind::Succeeded,
        "{:?}",
        camera.outcome
    );
    (root, core)
}

#[tokio::test]
async fn controls_one_polar_session_through_rest() {
    let (_root, core) = simulator().await;
    let router = ferrosky_api::router(core.clone());
    let base = "/api/v1/polar-alignment/sessions";
    let unknown = request(
        &router,
        Method::GET,
        &format!("{base}/{}", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let active = format!("{base}/active");
    let none = request(&router, Method::GET, &active, None).await;
    assert_eq!(none.status(), StatusCode::NOT_FOUND);

    let options = json!({"manualMode": true, "exposureS": 30});
    let response = request(&router, Method::POST, base, Some(&options)).await;
    let location = response.headers().get(header::LOCATION).cloned();
    let created = session(response, StatusCode::CREATED).await;
    let path = format!("{base}/{}", created.id);
    assert_eq!(location.unwrap().to_str().unwrap(), path);
    assert_eq!(created.status, PolarSessionStatus::Running);
    assert_eq!(created.step, PolarStep::Measuring1);
    assert!(core.jobs().get(created.job_id).is_some());

    let other = request(&router, Method::POST, base, Some(&options)).await;
    assert_eq!(other.status(), StatusCode::CONFLICT);
    let current = session(
        request(&router, Method::GET, &path, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(current.id, created.id);
    let current = session(
        request(&router, Method::GET, &active, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(current.id, created.id);

    let paused = request(&router, Method::POST, &format!("{path}/pause"), None).await;
    assert_eq!(paused.status(), StatusCode::NO_CONTENT);
    let current = session(
        request(&router, Method::GET, &path, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(current.status, PolarSessionStatus::Paused);

    let invalid = request(
        &router,
        Method::POST,
        &format!("{path}/reference-star"),
        Some(&json!({"x":-1, "y":20})),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let resumed = request(&router, Method::POST, &format!("{path}/resume"), None).await;
    assert_eq!(resumed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        session(
            request(&router, Method::GET, &path, None).await,
            StatusCode::OK
        )
        .await
        .status,
        PolarSessionStatus::Running
    );

    let stopped = request(&router, Method::DELETE, &path, None).await;
    assert_eq!(stopped.status(), StatusCode::NO_CONTENT);
    let job = core
        .jobs()
        .wait(created.job_id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(job.state, JobStateKind::Cancelled, "{:?}", job.outcome);
    let ended = session(
        request(&router, Method::GET, &path, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(ended.status, PolarSessionStatus::Ended);
    assert_eq!(ended.step, PolarStep::Finished);
    assert_eq!(ended.ended.unwrap().reason, PolarEndReason::Cancelled);
    assert_ended_event(&router, created.id).await;

    shutdown(&core, Duration::from_secs(5)).await;
}

async fn adjuster(router: &Router, method: Method, path: &str, body: Option<&Value>) -> Value {
    let path = format!("/api/v1/polar-alignment/adjuster{path}");
    let response = request(router, method, &path, body).await;
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    value["httpStatus"] = json!(status);
    value
}

async fn finished(core: &CoreHandle, job: &Value) {
    assert_eq!(job["httpStatus"], 202, "{job}");
    let id = job["id"].as_str().unwrap().parse().unwrap();
    let job = core.jobs().wait(id, Duration::from_secs(20)).await.unwrap();
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
}

#[tokio::test]
async fn drives_the_polar_adjuster_through_rest() {
    let (_root, core) = simulator().await;
    let router = ferrosky_api::router(core.clone());
    let post = |path: &'static str, body: Option<Value>| {
        let router = router.clone();
        async move { adjuster(&router, Method::POST, path, body.as_ref()).await }
    };
    let state = adjuster(&router, Method::GET, "", None).await;
    assert_eq!(state["httpStatus"], 200, "{state}");
    assert_eq!(state["kind"], "none");
    assert_eq!(state["connected"], false);
    let kinds: Vec<&str> = state["available"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["kind"].as_str().unwrap())
        .collect();
    let all = [
        "avalonUpa",
        "oapa",
        "mlastroRpa",
        "aapa",
        "external",
        "simulator",
    ];
    assert_eq!(kinds, all);
    let refused = post("/move", Some(json!({"axis": "azimuth", "arcmin": 1}))).await;
    assert_eq!(refused["httpStatus"], 409, "{refused}");
    assert_eq!(refused["reason"], "polar-adjuster-not-connected");
    // Nothing to stop is no error.
    assert_eq!(post("/stop", None).await["httpStatus"], 200);

    // Every kind can be configured, shown with its settings and stored.
    for (kind, address) in [
        ("avalonUpa", "COM99"),
        ("oapa", "10.0.0.7"),
        ("mlastroRpa", ""),
        ("aapa", "10.0.0.7"),
        ("simulator", ""),
    ] {
        let mut body = json!({"kind": kind, "address": address});
        let state = adjuster(&router, Method::PUT, "", Some(&body)).await;
        assert_eq!(state["httpStatus"], 200, "{state}");
        body["settings"] = state["settings"].clone();
        body["settings"]["settleS"] = json!(0.5);
        let state = adjuster(&router, Method::PUT, "", Some(&body)).await;
        assert_eq!(state["httpStatus"], 200, "{state}");
        assert_eq!(state["settings"], body["settings"]);
        assert_eq!(state["kind"], kind);
        let missing = state["gearRatioMissing"].as_array().unwrap().len();
        assert_eq!(missing, if kind == "aapa" { 2 } else { 0 });
    }

    finished(&core, &post("/connect", None).await).await;
    let state = post("/home", None).await;
    assert_eq!(state["connected"], true, "{state}");
    assert_eq!(state["identity"]["name"], "Simulator");
    assert_eq!(state["status"]["home"]["azimuthArcmin"], 0.0);
    let far = post("/move", Some(json!({"axis": "azimuth", "arcmin": 1e6}))).await;
    assert_eq!(far["httpStatus"], 400, "{far}");
    assert_eq!(far["reason"], "polar-adjuster-move-range");
    let near = json!({"axis": "azimuth", "arcmin": 1.5});
    finished(&core, &post("/move", Some(near)).await).await;
    finished(&core, &post("/home/go", None).await).await;
    assert_eq!(post("/calibrate", None).await["httpStatus"], 501);
    let state = post("/disconnect", None).await;
    assert_eq!(state["connected"], false, "{state}");

    let events = "/api/v1/events?topics=polar.adjuster&wait=2";
    let response = request(&router, Method::GET, events, None).await;
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let events: EventsResponse = serde_json::from_slice(&bytes).unwrap();
    let last = events.events.last().unwrap();
    assert_eq!(last.topic, "polar.adjuster");
    assert_eq!(last.data["kind"], "simulator");
    shutdown(&core, Duration::from_secs(5)).await;
}
