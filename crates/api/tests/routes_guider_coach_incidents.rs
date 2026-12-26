// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T76: Guiding Coach, incident, algorithm and periodic-error routes through the in-process
//! router, against the simulator guider source on the system clock.

use std::io::Read as _;
use std::time::Duration;
use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_proto::{
    CoachReportDto, CoachStartResultDto, CoachStatusDto, EventsResponse, GuideAlgorithmsDto,
    GuideIncidentDto, GuideIncidentImageDto, GuideIncidentListDto, GuideIncidentMarkedDto,
    GuideIncidentsDeletedDto, Job, Problem, ProblemCode, Scope,
};
use http_body_util::BodyExt as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    router: Router,
    tokens: Arc<TokenStore>,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-coach");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig::default();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let tokens = Arc::new(tokens);
        let core = Core::start(CoreOptions::new(
            config,
            paths,
            log,
            tokens.clone(),
            InstanceIdentity {
                name: "routes-coach".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        ))
        .await
        .unwrap();
        let router = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            router,
            tokens,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        token: Option<&str>,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("prefer", "wait=30")
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = if let Some(value) = body {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        } else {
            Body::empty()
        };
        self.router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> T {
        decode(self.request(method, path, body, None).await, expected).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> T {
        self.call(Method::GET, path, None, StatusCode::OK).await
    }

    async fn status(&self, method: Method, path: &str, body: Option<Value>) -> StatusCode {
        self.request(method, path, body, None).await.status()
    }

    async fn problem(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Problem {
        self.call(method, path, body, expected).await
    }

    /// Runs a job route to completion.
    async fn job(&self, path: &str, body: Value) -> Job {
        let response = self.request(Method::POST, path, Some(body), None).await;
        let status = response.status();
        assert!(
            status == StatusCode::OK || status == StatusCode::ACCEPTED,
            "{status}"
        );
        let mut job: Job = decode(response, status).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        while !job.state.is_terminal() {
            assert!(tokio::time::Instant::now() < deadline, "{job:?}");
            tokio::time::sleep(Duration::from_millis(250)).await;
            job = self.get(&format!("/jobs/{}", job.id)).await;
        }
        job
    }

    async fn finish(self) {
        self.core.request_shutdown();
        shutdown(&self.core, Duration::from_secs(5)).await;
    }
}

async fn decode<T: DeserializeOwned>(response: Response, expected: StatusCode) -> T {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    assert_eq!(
        parts.status,
        expected,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

/// Polls `f` every 250 ms until it returns `Some`.
async fn poll<T, F, Fut>(within: Duration, what: &str, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    tokio::time::timeout(within, async {
        loop {
            if let Some(value) = f().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn routes_answer_without_a_connected_native_guider() {
    let rig = Rig::new().await;
    let idle: CoachStatusDto = rig.get("/guider/coach").await;
    assert_eq!(idle.phase, "Idle");
    let history: Vec<CoachReportDto> = rig.get("/guider/coach/history?max=5").await;
    assert_eq!(history.len(), 0);

    // control calls need a connected guider
    for (method, path, body) in [
        (Method::POST, "/guider/coach", Some(json!({}))),
        (Method::POST, "/guider/coach/skip", None),
        (Method::POST, "/guider/coach/cancel", None),
        (
            Method::POST,
            "/guider/coach/actions",
            Some(json!({"ids":["x"]})),
        ),
        (Method::GET, "/guider/coach/hints", None),
        (Method::DELETE, "/guider/coach/hints/x", None),
        (Method::POST, "/guider/incidents/mark", Some(json!({}))),
        (Method::GET, "/guider/algorithms", None),
        (Method::DELETE, "/guider/periodic-error", None),
    ] {
        let problem = rig.problem(method, path, body, StatusCode::CONFLICT).await;
        assert_eq!(problem.code, ProblemCode::NotConnected, "{path}");
    }

    // validation before anything runs
    for (path, body, pointer) in [
        ("/guider/coach", json!({"steps":["Bogus"]}), "/steps/0"),
        (
            "/guider/coach",
            json!({"exposureSeconds":[0.0]}),
            "/exposureSeconds/0",
        ),
        (
            "/guider/coach",
            json!({"framesPerCombination":1}),
            "/framesPerCombination",
        ),
        ("/guider/coach", json!({"driftSeconds":10}), "/driftSeconds"),
        ("/guider/coach/actions", json!({"ids":[]}), "/ids"),
        (
            "/guider/incidents/mark",
            json!({"note":"x".repeat(501)}),
            "/note",
        ),
    ] {
        let problem = rig
            .problem(
                Method::POST,
                path,
                Some(body),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        assert_eq!(problem.code, ProblemCode::ValidationFailed);
        assert_eq!(problem.extensions["errors"][0]["pointer"], pointer);
    }
    let unknown_field = rig
        .status(Method::POST, "/guider/coach", Some(json!({"bogus":1})))
        .await;
    assert_eq!(unknown_field, StatusCode::BAD_REQUEST);

    // incidents are readable without a connection
    let list: GuideIncidentListDto = rig.get("/guider/incidents").await;
    assert_eq!(list.incidents.len(), 0);
    assert!(list.enabled);
    assert!(list.budget_bytes > 0);
    for (method, path, body) in [
        (Method::GET, "/guider/incidents/20260101-000000-Spike", None),
        (
            Method::DELETE,
            "/guider/incidents/20260101-000000-Spike",
            None,
        ),
        (
            Method::PUT,
            "/guider/incidents/20260101-000000-Spike/kept",
            Some(json!({"kept":true})),
        ),
        (
            Method::GET,
            "/guider/incidents/20260101-000000-Spike/archive",
            None,
        ),
        (
            Method::GET,
            "/guider/incidents/20260101-000000-Spike/frames/1/crops",
            None,
        ),
        (
            Method::GET,
            "/guider/incidents/20260101-000000-Spike/frames/1/images/context",
            None,
        ),
        (
            Method::GET,
            "/guider/incidents/20260101-000000-Spike/frames/1/images/bogus",
            None,
        ),
        (Method::GET, "/guider/incidents/..%2F..%2Fsecret", None),
    ] {
        let problem = rig.problem(method, path, body, StatusCode::NOT_FOUND).await;
        assert_eq!(problem.code, ProblemCode::NotFound, "{path}");
    }
    let deleted: GuideIncidentsDeletedDto = rig
        .call(Method::DELETE, "/guider/incidents", None, StatusCode::OK)
        .await;
    assert_eq!(deleted.deleted, 0);

    // scopes
    let read = rig.tokens.create("read", Scope::Read, None).unwrap();
    let forbidden: Problem = decode(
        rig.request(Method::POST, "/guider/coach", Some(json!({})), Some(&read))
            .await,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(forbidden.extensions["requiredScope"], "control");
    let allowed = rig
        .request(Method::GET, "/guider/incidents", None, Some(&read))
        .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    rig.finish().await;
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simulator_coach_session_and_fault_incident() {
    let rig = Rig::new().await;
    let connected = rig
        .job("/guider/connection", json!({"source":"simulator"}))
        .await;
    assert_eq!(connected.state, ferrosky_proto::JobState::Succeeded);

    // ---- a short coach session
    let started: CoachStartResultDto = rig
        .call(
            Method::POST,
            "/guider/coach",
            Some(json!({
                "steps": ["CameraCheck"],
                "exposureSeconds": [0.5],
                "framesPerCombination": 3
            })),
            StatusCode::OK,
        )
        .await;
    assert!(started.accepted);
    assert_eq!(started.status.phase, "Running");
    let busy = rig
        .problem(
            Method::POST,
            "/guider/coach",
            Some(json!({})),
            StatusCode::CONFLICT,
        )
        .await;
    if busy.code == ProblemCode::ResourceBusy {
        assert_eq!(busy.extensions["messageCode"], "coach.busy");
    }
    let done = poll(Duration::from_secs(180), "the coach session", || async {
        let status: CoachStatusDto = rig.get("/guider/coach").await;
        (status.phase != "Running").then_some(status)
    })
    .await;
    assert_eq!(done.phase, "Complete", "{done:?}");
    let report = done.report.expect("a completed session has a report");
    assert!(report.steps.iter().any(|step| step == "CameraCheck"));
    assert_ne!(report.findings.len(), 0, "{report:?}");
    let history: Vec<CoachReportDto> = rig.get("/guider/coach/history?max=5").await;
    assert_eq!(
        history.first().map(|r| r.id.as_str()),
        Some(report.id.as_str())
    );
    let none_running = rig
        .problem(
            Method::POST,
            "/guider/coach/skip",
            None,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(none_running.code, ProblemCode::InvalidState);
    let unknown = rig
        .problem(
            Method::POST,
            "/guider/coach/actions",
            Some(json!({"ids":["no.such.finding"]})),
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(unknown.code, ProblemCode::NotFound);
    let events: EventsResponse = rig.get("/events?topics=guider.coach").await;
    assert!(
        events
            .events
            .iter()
            .any(|event| event.topic == "guider.coach")
    );

    // ---- guiding, algorithms, hints
    let guiding = rig
        .job(
            "/guider/start",
            json!({"settle":{"pixels":2.0,"timeS":0.0,"timeoutS":120.0}}),
        )
        .await;
    assert_eq!(
        guiding.state,
        ferrosky_proto::JobState::Succeeded,
        "{:?}",
        guiding.error
    );
    let algorithms: GuideAlgorithmsDto = rig.get("/guider/algorithms").await;
    assert_eq!(
        algorithms.ra.as_ref().map(|ra| ra.name.as_str()),
        Some("Predictive"),
        "{algorithms:?}"
    );
    let _hints: Vec<ferrosky_proto::CoachFindingDto> = rig.get("/guider/coach/hints").await;
    assert_eq!(
        rig.status(Method::DELETE, "/guider/coach/hints/no-such-hint", None)
            .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rig.status(Method::DELETE, "/guider/periodic-error", None)
            .await,
        StatusCode::NO_CONTENT
    );

    // ---- a simulated fault becomes an incident
    // a fault does not always disturb guiding enough: try the next one
    let mut found = None;
    for fault in ["CameraFailure", "Bump", "Runaway"] {
        let patched = rig
            .status(
                Method::PATCH,
                "/guider/settings",
                Some(json!({"values":{"SimulateFault":fault}})),
            )
            .await;
        assert_eq!(patched, StatusCode::OK);
        found = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let list: GuideIncidentListDto = rig.get("/guider/incidents").await;
                if let Some(id) = list
                    .recording_id
                    .or_else(|| list.incidents.first().map(|i| i.id.clone()))
                {
                    return id;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .ok();
        if found.is_some() {
            break;
        }
    }
    let id = found.expect("a simulated fault starts an incident");
    // the fault may have stopped guiding (star lost): then marking is refused
    let response = rig
        .request(
            Method::POST,
            "/guider/incidents/mark",
            Some(json!({"note":"route test"})),
            None,
        )
        .await;
    if response.status() == StatusCode::OK {
        let marked: GuideIncidentMarkedDto = decode(response, StatusCode::OK).await;
        assert_ne!(marked.id.len(), 0);
    } else {
        let problem: Problem = decode(response, StatusCode::CONFLICT).await;
        assert_eq!(problem.code, ProblemCode::InvalidState);
    }
    assert_eq!(
        rig.status(Method::POST, "/guider/stop", None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        rig.status(Method::DELETE, "/guider/connection", None).await,
        StatusCode::NO_CONTENT
    );

    // ---- the incident through the offline recorder
    let list = poll(Duration::from_secs(60), "the saved incident", || async {
        let list: GuideIncidentListDto = rig.get("/guider/incidents").await;
        let done = list.recording_id.is_none()
            && list
                .incidents
                .iter()
                .any(|i| i.id == id && i.end_reason != "recording");
        done.then_some(list)
    })
    .await;
    let summary = list.incidents.iter().find(|i| i.id == id).unwrap();
    assert!(summary.tags.simulator);
    assert!(list.simulator_used_bytes > 0);

    let incident: GuideIncidentDto = rig.get(&format!("/guider/incidents/{id}")).await;
    assert_eq!(incident.summary.id, id);
    assert_ne!(incident.frames.len(), 0);
    assert_ne!(incident.triggers.len(), 0);
    let with_context = incident
        .frames
        .iter()
        .find(|f| f.has_context)
        .expect("a frame with a context image");
    let response = rig
        .request(
            Method::GET,
            &format!(
                "/guider/incidents/{id}/frames/{}/images/context",
                with_context.frame
            ),
            None,
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    let width: u32 = response.headers()["x-width"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let png = response.into_body().collect().await.unwrap().to_bytes();
    let decoded = image::load_from_memory(&png).unwrap();
    assert_eq!(decoded.width(), width);
    assert!(matches!(decoded, image::DynamicImage::ImageLuma16(_)));
    if let Some(frame) = incident.frames.iter().find(|f| f.crops > 0) {
        let crops: Vec<GuideIncidentImageDto> = rig
            .get(&format!(
                "/guider/incidents/{id}/frames/{}/crops",
                frame.frame
            ))
            .await;
        assert_ne!(crops.len(), 0);
        let crop = &crops[0];
        assert_eq!(
            crop.pixels.len(),
            usize::try_from(crop.width * crop.height).unwrap()
        );
    }

    let response = rig
        .request(
            Method::GET,
            &format!("/guider/incidents/{id}/archive"),
            None,
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
    assert!(
        response.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains(&format!("incident-{id}.zip"))
    );
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
    let mut json = String::new();
    zip.by_name("incident.json")
        .unwrap()
        .read_to_string(&mut json)
        .unwrap();
    assert!(json.contains(&id));

    // keep it, delete the rest, then delete it
    assert_eq!(
        rig.status(
            Method::PUT,
            &format!("/guider/incidents/{id}/kept"),
            Some(json!({"kept":true}))
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let _: GuideIncidentsDeletedDto = rig
        .call(Method::DELETE, "/guider/incidents", None, StatusCode::OK)
        .await;
    let list: GuideIncidentListDto = rig.get("/guider/incidents").await;
    assert_eq!(list.incidents.len(), 1);
    assert!(list.incidents[0].kept);
    assert_eq!(
        rig.status(Method::DELETE, &format!("/guider/incidents/{id}"), None)
            .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        rig.status(Method::GET, &format!("/guider/incidents/{id}"), None)
            .await,
        StatusCode::NOT_FOUND
    );
    // The event log follows the bus in its own task, so the last event may come a little later.
    let mut actions: Vec<String> = Vec::new();
    for _ in 0..200 {
        let events: EventsResponse = rig.get("/events?topics=guider.incident").await;
        actions = events
            .events
            .iter()
            .filter_map(|event| event.data["action"].as_str().map(str::to_owned))
            .collect();
        if actions.iter().any(|action| action == "deleted") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(actions.iter().any(|a| a == "started"), "{actions:?}");
    assert!(actions.iter().any(|a| a == "deleted"), "{actions:?}");
    rig.finish().await;
}
