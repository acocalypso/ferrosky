// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plate-solver status and the Skyshot index install job through the HTTP router. Downloads
//! come from a local server that stalls; nothing contacts skyshot.app.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::{DaemonConfig, PlateSolveConfig, SkyshotConfig},
    jobs::JobStateKind,
    logging,
    paths::Roots,
    tokens::TokenStore,
};
use ferrosky_proto::{
    EventsResponse, Job, JobState, PlateSolver, PlateSolverStatus, Scope, SolverPackageId,
    SolverState, Uuid,
};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tower::ServiceExt as _;

/// Serves the pinned release record and an archive that stalls after 4 KiB.
async fn stalling_mirror() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mirror/", listener.local_addr().unwrap());
    let total: u64 = 16_574_921;
    let release = json!({
        "artifacts": [{
            "bundle_id": "skyshot-wide-lgq-2026.10.17.2",
            "archive": "skyshot-wide-lgq-2026.10.17.2.tar.gz",
            "bytes": total,
            "sha256": "ef9b7a7ae9f24597558303b81ae977715852499403141bbbb93ee0f5eb2dad23",
        }]
    })
    .to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let release = release.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if socket.read(&mut byte).await.unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                if String::from_utf8_lossy(&head).contains("release.json") {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{release}",
                        release.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    return;
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&[0u8; 4096]).await;
                let _ = socket.flush().await;
                tokio::time::sleep(Duration::from_secs(120)).await;
            });
        }
    });
    url
}

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

impl Rig {
    async fn new(mirror: Option<String>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-platesolvers");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig {
            platesolve: Some(PlateSolveConfig {
                simulator: true,
                skyshot: Some(SkyshotConfig {
                    mirror,
                    ..SkyshotConfig::default()
                }),
                ..PlateSolveConfig::default()
            }),
            ..DaemonConfig::default()
        };
        config.security.trust_loopback = false;
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-platesolvers".into(),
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

    fn token(&self, scope: Scope) -> String {
        format!(
            "Bearer {}",
            self.core
                .tokens()
                .create(&format!("t-{scope:?}"), scope, None)
                .unwrap()
        )
    }

    async fn call(&self, method: Method, path: &str, auth: &str, body: Option<Value>) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, auth)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        self.app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn status(&self, auth: &str) -> PlateSolverStatus {
        let response = self
            .call(Method::GET, "/platesolve/solvers", auth, None)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        json_body(response).await
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(response: Response) -> T {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        panic!("{error}: {}", String::from_utf8_lossy(&bytes));
    })
}

#[tokio::test]
async fn reports_skyshot_state_and_guards_index_changes() {
    let rig = Rig::new(None).await;
    let read = rig.token(Scope::Read);
    let control = rig.token(Scope::Control);
    let admin = rig.token(Scope::Admin);

    let status = rig.status(&read).await;
    assert_eq!(status.configured, [PlateSolver::Simulator]);
    let skyshot = &status.solvers[0];
    assert_eq!(skyshot.kind, PlateSolver::Skyshot);
    assert_eq!(skyshot.state, SolverState::NotInstalled);
    let packages: Vec<_> = skyshot
        .available_packages
        .iter()
        .map(|package| (package.package, package.download_bytes))
        .collect();
    assert_eq!(
        packages,
        [
            (SolverPackageId::Full, 838_495_827),
            (SolverPackageId::Wide, 16_574_921),
            (SolverPackageId::Deep, 4_087_236_192),
        ]
    );
    assert_eq!(
        skyshot.data_licence.as_ref().unwrap().text_key,
        "skyshot-data-noncommercial"
    );

    let install = "/platesolve/solvers/skyshot/install";
    let body = Some(json!({"package": "wide"}));
    for auth in [&read, &control] {
        let response = rig.call(Method::POST, install, auth, body.clone()).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = rig
            .call(
                Method::DELETE,
                "/platesolve/solvers/skyshot/packages/wide",
                auth,
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let deep = rig
        .call(
            Method::POST,
            install,
            &admin,
            Some(json!({"package": "deep"})),
        )
        .await;
    assert_eq!(deep.status(), StatusCode::CONFLICT);
    let bogus = rig
        .call(
            Method::POST,
            install,
            &admin,
            Some(json!({"package": "lite"})),
        )
        .await;
    assert!(bogus.status().is_client_error());
    for package in ["full", "bogus"] {
        let response = rig
            .call(
                Method::DELETE,
                &format!("/platesolve/solvers/skyshot/packages/{package}"),
                &admin,
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{package}");
    }
}

#[tokio::test]
async fn install_job_reports_progress_and_cancels_through_the_job_api() {
    let rig = Rig::new(Some(stalling_mirror().await)).await;
    let admin = rig.token(Scope::Admin);
    let response = rig
        .call(
            Method::POST,
            "/platesolve/solvers/skyshot/install",
            &admin,
            Some(json!({"package": "wide"})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job: Job = json_body(response).await;
    assert_eq!(job.kind, "platesolve.skyshot.install");

    // Wait until the stalled download reports its first bytes.
    let mut downloading = false;
    for _ in 0..200 {
        let status = rig.status(&admin).await;
        if let SolverState::Installing { job_id, bytes, .. } = status.solvers[0].state {
            assert_eq!(job_id, job.id);
            if bytes >= 4096 {
                downloading = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(downloading, "the install job never reported progress");
    let busy = rig
        .call(
            Method::POST,
            "/platesolve/solvers/skyshot/install",
            &admin,
            Some(json!({"package": "full"})),
        )
        .await;
    assert_eq!(busy.status(), StatusCode::CONFLICT);

    let cancel = rig
        .call(Method::DELETE, &format!("/jobs/{}", job.id), &admin, None)
        .await;
    assert!(cancel.status().is_success());
    let finished = rig
        .core
        .jobs()
        .wait(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(finished.state, JobStateKind::Cancelled);
    let status = rig.status(&admin).await;
    let skyshot = &status.solvers[0];
    assert_eq!(skyshot.state, SolverState::NotInstalled);
    assert_eq!(skyshot.available_packages[1].partial_bytes, 4096);

    let events = rig
        .call(
            Method::GET,
            "/events?topics=platesolve.solversChanged",
            &admin,
            None,
        )
        .await;
    let events: EventsResponse = json_body(events).await;
    assert!(
        events
            .events
            .iter()
            .any(|event| event.topic == "platesolve.solversChanged"),
        "a state change event was published"
    );

    let removed = rig
        .call(
            Method::DELETE,
            "/platesolve/solvers/skyshot/packages/wide",
            &admin,
            None,
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let status = rig.status(&admin).await;
    assert_eq!(status.solvers[0].available_packages[1].partial_bytes, 0);
}

#[tokio::test]
async fn survey_inventory_is_local_and_changes_are_admin_only() {
    let rig = Rig::new(None).await;
    let read = rig.token(Scope::Read);
    let admin = rig.token(Scope::Admin);
    for (url, expected) in [
        ("/landscapes", StatusCode::OK),
        ("/landscapes/absent/properties", StatusCode::NOT_FOUND),
        ("/landscapes/custom/tiles/0/12", StatusCode::NOT_FOUND),
        ("/surveys/sources", StatusCode::OK),
        ("/surveys/dss2-color/properties", StatusCode::OK),
        ("/surveys/unknown/allsky", StatusCode::NOT_FOUND),
        ("/surveys/unknown/properties", StatusCode::NOT_FOUND),
        ("/surveys/2mass-color/properties", StatusCode::OK),
        (
            "/surveys/nsns-halpha/allsky?offline=true",
            StatusCode::NOT_FOUND,
        ),
        // Every survey has its own finest order.
        (
            "/surveys/nsns-halpha/tiles/7/0/1.jpg",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/surveys/panstarrs-color/tiles/11/0/1.jpg?offline=true",
            StatusCode::NOT_FOUND,
        ),
        (
            "/surveys/dss2-color/allsky?offline=true",
            StatusCode::NOT_FOUND,
        ),
        (
            "/surveys/dss2-color/tiles/0/0/1.jpg?offline=true",
            StatusCode::NOT_FOUND,
        ),
        (
            "/surveys/dss2-color/tiles/0/0/12.jpg",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/surveys/dss2-color/tiles/9/1/1.jpg",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(
            rig.call(Method::GET, url, &read, None).await.status(),
            expected,
            "{url}"
        );
    }
    let sources: Vec<ferrosky_proto::SurveySource> =
        json_body(rig.call(Method::GET, "/surveys/sources", &read, None).await).await;
    assert_eq!(sources[0].id, "dss2-color");
    assert_eq!(sources.iter().filter(|source| source.offline).count(), 1);
    let path = "/surveys/downloads";
    let response = rig.call(Method::GET, path, &read, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let inventory: ferrosky_proto::SurveyStatus = json_body(response).await;
    assert_eq!(inventory.bytes, 0);
    assert_eq!(inventory.levels[3].total, 1021);
    for scope in [read, rig.token(Scope::Control)] {
        assert_eq!(
            rig.call(Method::POST, "/landscapes/custom", &scope, None)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        for method in [Method::POST, Method::DELETE] {
            let response = rig
                .call(method, path, &scope, Some(json!({"order":6})))
                .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }
    for body in [
        json!({"order":6}),
        json!({"order":0,"url":"http://localhost/"}),
    ] {
        let response = rig.call(Method::POST, path, &admin, Some(body)).await;
        assert!(response.status().is_client_error());
    }
}

#[tokio::test]
async fn survey_and_landscape_jobs_can_be_waited_for() {
    let rig = Rig::new(None).await;
    let admin = rig.token(Scope::Admin);
    let path = "/surveys/downloads";
    let response = rig.call(Method::DELETE, path, &admin, None).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job: Job = json_body(response).await;
    assert_eq!(job.kind, "surveys.delete");

    // With `Prefer: wait` the answer is the finished job; an unreadable panorama fails in it.
    let first = format!("/jobs/{}", job.id);
    for (method, path, body, state) in [
        (Method::GET, first.as_str(), "", JobState::Succeeded),
        (Method::DELETE, path, "", JobState::Succeeded),
        (
            Method::POST,
            "/landscapes/custom",
            "no picture",
            JobState::Failed,
        ),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, &admin)
            .header("prefer", "wait=30")
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        let request = request.body(Body::from(body)).unwrap();
        let response = rig.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()["preference-applied"], "wait=30");
        let job: Job = json_body(response).await;
        assert_eq!(job.state, state, "{path}");
    }
}

#[tokio::test]
async fn framing_mosaic_preview_and_atomic_favourites() {
    let rig = Rig::new(None).await;
    let read = rig.token(Scope::Read);
    let control = rig.token(Scope::Control);
    let train = json!({"widthPx":3000,"heightPx":2000,"pixelUm":3.76,"focalMm":500.0});
    let q = json!({"name":"M42","raDeg":83.818_666_666_666_64,"decDeg":-5.389_666_666_666_667,"rotationDeg":-12.0,"rows":2,"columns":3,"overlap":0.2,"train":train});
    let field: Value = json_body(
        rig.call(
            Method::POST,
            "/framing/fov",
            &read,
            Some(json!({"train":train})),
        )
        .await,
    )
    .await;
    assert!((field["widthDeg"].as_f64().unwrap() - 1.2925).abs() < 0.001);
    let preview: Value = json_body(
        rig.call(Method::POST, "/framing/mosaic", &read, Some(q.clone()))
            .await,
    )
    .await;
    assert_eq!(preview["panels"].as_array().unwrap().len(), 6);
    assert_eq!(preview["panels"][0]["rotationDeg"], 348.);
    let save = "/framing/mosaic/targets";
    assert_eq!(
        rig.call(Method::POST, save, &read, Some(q.clone()))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut invalid = q.clone();
    invalid["columns"] = json!(u32::MAX);
    assert!(
        rig.call(Method::POST, save, &control, Some(invalid))
            .await
            .status()
            .is_client_error()
    );
    assert_eq!(
        rig.core.profiles().active().settings.target_favorites.len(),
        0
    );
    let saved: Value = json_body(rig.call(Method::POST, save, &control, Some(q)).await).await;
    assert_eq!(saved, preview);
    let targets: Value = json_body(rig.call(Method::GET, "/targets", &read, None).await).await;
    assert_eq!(targets.as_array().unwrap().len(), 6);
    for (index, target) in targets.as_array().unwrap().iter().enumerate() {
        for key in ["name", "raDeg", "decDeg", "rotationDeg"] {
            assert_eq!(target[key], saved["panels"][index][key]);
        }
    }
}
