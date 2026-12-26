// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulator guiding and PHD2 permission checks through the in-process HTTP router.

use std::{net::SocketAddr, sync::Arc, time::Duration};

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
    EventsResponse, GuideFrameDto, GuideStepsDto, GuiderHistoryDto, GuiderSourceDto,
    GuiderStateDto, GuiderStateKind, Image, ImageSummary, Job, JobState, Page, Phd2ConnectionDto,
    Phd2EquipmentDto, Phd2ProfilesDto, Phd2RpcResponse, Problem, ProblemCode, Scope,
    StarSelectionDto,
};
use http_body_util::BodyExt as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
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
        let paths = Roots::under(root.path()).paths("routes-guider");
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
                name: "routes-guider".into(),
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
            .header("prefer", "wait=10")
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

    async fn get<T: DeserializeOwned>(&self, path: &str) -> T {
        decode(
            self.request(Method::GET, path, None, None).await,
            StatusCode::OK,
        )
        .await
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

async fn assert_raw_pixels(response: Response, width: u32, height: u32) {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/vnd.ferrosky.pixels"
    );
    assert_eq!(
        response.headers()["x-width"].to_str().unwrap(),
        width.to_string()
    );
    assert_eq!(
        response.headers()["x-height"].to_str().unwrap(),
        height.to_string()
    );
    assert_eq!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .len(),
        2 * width as usize * height as usize
    );
}

#[tokio::test]
async fn simulator_state_frame_and_image_are_available_through_rest() {
    let rig = Rig::new().await;
    let initial: GuiderStateDto = rig.get("/guider").await;
    assert_eq!(initial.state, GuiderStateKind::Disconnected);
    assert!(initial.source.is_none());
    assert_eq!(rig.get::<GuiderStateDto>("/guider/state").await, initial);

    let connection: Job = decode(
        rig.request(
            Method::POST,
            "/guider/connection",
            Some(json!({"source":"simulator"})),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(connection.kind, "guider.connect");
    assert_eq!(
        connection.state,
        JobState::Succeeded,
        "{:?}",
        connection.error
    );
    assert!(connection.resources.iter().any(|id| id == "guider"));
    let connected: GuiderStateDto = rig.get("/guider/state").await;
    assert_eq!(connected.source, Some(GuiderSourceDto::Simulator));
    assert!(connected.connected);
    assert_eq!(connected.state, GuiderStateKind::Stopped);

    let no_frame: Problem = decode(
        rig.request(Method::GET, "/guider/frame", None, None).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(no_frame.code, ProblemCode::ImageNotFound);

    let looping = rig.request(Method::POST, "/guider/loop", None, None).await;
    assert_eq!(looping.status(), StatusCode::NO_CONTENT);
    let frame: GuideFrameDto = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let response = rig.request(Method::GET, "/guider/frame", None, None).await;
            if response.status() == StatusCode::OK {
                return decode(response, StatusCode::OK).await;
            }
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let id = frame
        .image_id
        .expect("published guide frame has an image id");
    let response = rig
        .request(Method::GET, &format!("/images/{id}/pixels"), None, None)
        .await;
    assert_raw_pixels(response, frame.width, frame.height).await;

    let selected: StarSelectionDto = decode(
        rig.request(Method::POST, "/guider/star", Some(json!({})), None)
            .await,
        StatusCode::OK,
    )
    .await;
    assert!(selected.star.is_primary);
    let crop = rig
        .request(Method::GET, "/guider/star/image?size=32", None, None)
        .await;
    assert_raw_pixels(crop, 32, 32).await;

    let steps: GuideStepsDto = rig.get("/guider/steps?after=7&limit=1").await;
    assert_eq!(steps.last_seq, 7);
    assert_eq!(steps.steps, []);
    let history: GuiderHistoryDto = rig.get("/guider/history?limit=1").await;
    assert_eq!(history.steps, []);
    assert!(history.rms.is_none());

    let events: EventsResponse = rig.get("/events?topics=guider.state").await;
    assert!(
        events
            .events
            .iter()
            .any(|event| event.topic == "guider.state")
    );
    let stopped = rig.request(Method::POST, "/guider/stop", None, None).await;
    assert_eq!(stopped.status(), StatusCode::NO_CONTENT);
    let frame: GuideFrameDto = rig.get("/guider/frame").await;
    let id = frame.image_id.unwrap();
    let image: Image = rig.get(&format!("/images/{id}")).await;
    assert_eq!(image.summary.id, id);
    let images: Page<ImageSummary> = rig.get("/images").await;
    assert_eq!(images.items, []);
    let disconnected = rig
        .request(Method::DELETE, "/guider/connection", None, None)
        .await;
    assert_eq!(disconnected.status(), StatusCode::NO_CONTENT);
    let state: GuiderStateDto = rig.get("/guider/state").await;
    assert_eq!(state.state, GuiderStateKind::Disconnected);
    assert!(!state.connected);
    rig.finish().await;
}

#[tokio::test]
async fn guider_routes_enforce_scope_and_validate_requests_before_starting_jobs() {
    let rig = Rig::new().await;
    let read = rig.tokens.create("read", Scope::Read, None).unwrap();
    let control = rig.tokens.create("control", Scope::Control, None).unwrap();
    let connection: Phd2ConnectionDto = decode(
        rig.request(Method::GET, "/phd2/connection", None, Some(&read))
            .await,
        StatusCode::OK,
    )
    .await;
    assert!(!connection.connected);
    for (path, body, token, required) in [
        ("/guider/connection", json!({}), read.as_str(), "control"),
        ("/phd2/connection", json!({}), control.as_str(), "admin"),
        (
            "/phd2/rpc",
            json!({"method":"get_app_state"}),
            control.as_str(),
            "admin",
        ),
    ] {
        let forbidden: Problem = decode(
            rig.request(Method::POST, path, Some(body), Some(token))
                .await,
            StatusCode::FORBIDDEN,
        )
        .await;
        assert_eq!(forbidden.code, ProblemCode::Forbidden);
        assert_eq!(forbidden.extensions["requiredScope"], required);
    }
    for (path, body, pointer) in [
        ("/guider/dither", json!({"pixels":-1}), "/pixels"),
        (
            "/guider/start",
            json!({"settle":{"pixels":1,"timeS":3,"timeoutS":0}}),
            "/settle/timeoutS",
        ),
        ("/guider/star", json!({"x":1}), "/y"),
        ("/phd2/connection", json!({"port":0}), "/port"),
    ] {
        let invalid: Problem = decode(
            rig.request(Method::POST, path, Some(body), None).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(invalid.code, ProblemCode::ValidationFailed);
        assert_eq!(invalid.extensions["errors"][0]["pointer"], pointer);
    }
    rig.finish().await;
}

async fn serve_mock_phd2(listener: TcpListener) {
    let (socket, _) = listener.accept().await.unwrap();
    let (read, mut write) = socket.into_split();
    write
        .write_all(concat!(
            "{\"Event\":\"Version\",\"PHDVersion\":\"2.6.13\",\"PHDSubver\":\"\",\"MsgVersion\":1}\r\n",
            "{\"Event\":\"AppState\",\"State\":\"Stopped\"}\r\n"
        ).as_bytes())
        .await
        .unwrap();
    let profiles = [
        json!({"id": 1, "name": "Default"}),
        json!({"id": 2, "name": "Simulator"}),
    ];
    let mut profile = 0;
    let mut equipment = false;
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await.unwrap() {
        let request: Value = serde_json::from_str(&line).unwrap();
        let result = match request["method"].as_str().unwrap() {
            "get_profiles" => json!(profiles),
            "get_profile" => profiles[profile].clone(),
            "set_profile" => {
                assert!(!equipment);
                assert_eq!(request["params"], json!([2]));
                profile = 1;
                json!(0)
            }
            "get_connected" => json!(equipment),
            "set_connected" => {
                equipment = request["params"][0].as_bool().unwrap();
                json!(0)
            }
            "get_current_equipment" => json!({
                "camera": {"name": "Simulator", "connected": equipment},
                "mount": {"name": "On-camera", "connected": equipment}
            }),
            "get_pixel_scale" => json!(1.67),
            "get_exposure" => json!(250),
            "get_app_state" => json!("Stopped"),
            "get_calibrated" => json!(false),
            "get_lock_position" => Value::Null,
            "stop_capture" => json!(0),
            method => panic!("unexpected PHD2 method {method}"),
        };
        let response = json!({"jsonrpc":"2.0", "result":result, "id":request["id"]});
        write
            .write_all(format!("{response}\r\n").as_bytes())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn phd2_mock_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let peer = tokio::spawn(serve_mock_phd2(listener));
    let rig = Rig::new().await;
    let job: Job = decode(
        rig.request(
            Method::POST,
            "/phd2/connection",
            Some(json!({"host":"127.0.0.1", "port":port, "launch":false})),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(job.kind, "phd2.connect");
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let connection: Phd2ConnectionDto = rig.get("/phd2/connection").await;
    assert!(connection.connected);
    assert!(connection.equipment_connected);
    assert_eq!(connection.port, port);

    let before: Phd2ProfilesDto = rig.get("/phd2/profiles").await;
    assert_eq!(before.profiles.len(), 2);
    assert_eq!(before.selected.unwrap().name, "Default");
    let after: Phd2ProfilesDto = decode(
        rig.request(
            Method::PUT,
            "/phd2/profiles/selected",
            Some(json!({"name":"Simulator"})),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(after.selected.unwrap().id, 2);

    let equipment: Phd2EquipmentDto = decode(
        rig.request(
            Method::PUT,
            "/phd2/equipment",
            Some(json!({"connected":false})),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(!equipment.connected);
    assert_eq!(equipment.camera.unwrap().name, "Simulator");
    let rpc: Phd2RpcResponse = decode(
        rig.request(
            Method::POST,
            "/phd2/rpc",
            Some(json!({"method":"get_exposure"})),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(rpc.result.unwrap().0, 250);
    assert!(rpc.error.is_none());

    let disconnected = rig
        .request(Method::DELETE, "/phd2/connection", None, None)
        .await;
    assert_eq!(disconnected.status(), StatusCode::NO_CONTENT);
    assert!(
        !rig.get::<Phd2ConnectionDto>("/phd2/connection")
            .await
            .connected
    );
    tokio::time::timeout(Duration::from_secs(5), peer)
        .await
        .unwrap()
        .unwrap();
    rig.finish().await;
}
