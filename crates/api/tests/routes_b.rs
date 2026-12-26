// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera, capture and image routes through the simulator-backed API.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use ferrosky_app::jobs::{JobEvent, JobStateKind};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, Event, InstanceIdentity, config::DaemonConfig, logging,
    paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{frame::FramePool, kind::DeviceKind};
use ferrosky_proto::{CameraStateDto, Job, JobState, Problem, ProblemCode};
use http_body_util::BodyExt;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    core: CoreHandle,
    app: Router,
    dir: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Roots::under(dir.path()).paths("routes-b");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            sim: Some(json!({
                "camera": {"width": 320, "height": 240, "color": true},
                "sky": {"starDensityPerSqDeg": 6000.0, "limitingMag": 10.0},
                "guideCamera": {"width": 160, "height": 120, "maxBin": 2}
            })),
            ..DaemonConfig::default()
        };
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut opts = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-b".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        opts.sim = true;
        let core = Core::start(opts).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self { core, app, dir }
    }

    async fn connect(&self, kind: DeviceKind) {
        let job = self.core.connect_job(kind, None).unwrap();
        let job = self
            .core
            .jobs()
            .wait(job.id, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41_000))));
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        self.app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn capture(&self, body: Value, prefer_wait: bool) -> Response {
        let headers = [("Prefer", "wait=5")];
        self.request(
            Method::POST,
            "/imaging/captures",
            Some(body),
            if prefer_wait { &headers } else { &[] },
        )
        .await
    }

    async fn get(&self, path: &str) -> Response {
        self.request(Method::GET, path, None, &[]).await
    }

    async fn finish(self) {
        shutdown(&self.core, Duration::from_secs(5)).await;
    }
}

async fn decode<T: DeserializeOwned>(response: Response, status: StatusCode) -> T {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    assert_eq!(parts.status, status, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn assert_problem(response: Response, status: StatusCode, code: ProblemCode) {
    let problem: Problem = decode(response, status).await;
    assert_eq!(problem.code, code, "{problem:?}");
}

async fn completed_capture(rig: &Rig, save: bool) -> Uuid {
    let response = rig
        .capture(json!({"exposureS": 0.01, "save": save}), true)
        .await;
    assert_eq!(
        response
            .headers()
            .get("preference-applied")
            .map(|h| h.to_str().unwrap()),
        Some("wait=5")
    );
    let job: Job = decode(response, StatusCode::OK).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    Uuid::parse_str(job.result.unwrap()["imageId"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn captures_route_reports_job_progress_and_validates_requests() {
    let rig = Rig::new().await;
    assert_problem(
        rig.capture(json!({"exposureS": 0.01}), true).await,
        StatusCode::CONFLICT,
        ProblemCode::NotConnected,
    )
    .await;
    rig.connect(DeviceKind::Camera).await;
    assert_problem(
        rig.capture(json!({"exposureS": 0.01, "count": 0}), true)
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        ProblemCode::ValidationFailed,
    )
    .await;

    let mut events = rig.core.bus().subscribe();
    let response = rig
        .capture(json!({"exposureS": 0.3, "count": 3, "save": true}), false)
        .await;
    let location = response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let job: Job = decode(response, StatusCode::ACCEPTED).await;
    assert_eq!(location, format!("/api/v1/jobs/{}", job.id));
    let mut fractions = Vec::new();
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap().event {
                Event::Job(JobEvent::Progress { id, progress, .. }) if id == job.id => {
                    if let Some(fraction) = progress.fraction {
                        fractions.push(fraction);
                    }
                }
                Event::Job(JobEvent::Finished(finished)) if finished.id == job.id => {
                    break finished;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        finished.state,
        JobStateKind::Succeeded,
        "{:?}",
        finished.outcome
    );
    let job: Job = decode(
        rig.get(format!("/jobs/{}", job.id).as_str()).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(job.result.unwrap()["imageIds"].as_array().unwrap().len(), 3);
    assert!(fractions.len() >= 3, "{fractions:?}");
    assert!(
        fractions.windows(2).all(|pair| pair[0] <= pair[1]),
        "{fractions:?}"
    );
    rig.finish().await;
}

#[tokio::test]
async fn saved_images_preview_pixels_range_statistics_and_delete() {
    let rig = Rig::new().await;
    rig.connect(DeviceKind::Camera).await;
    let id = completed_capture(&rig, true).await;
    rig.core.imaging().flush().await;
    let path = format!("/images/{id}");
    let image: Value = decode(rig.get(&path).await, StatusCode::OK).await;
    assert_eq!(image["saved"], true);
    assert_eq!(image["widthPx"], 320);
    assert_eq!(image["heightPx"], 240);
    assert_eq!(image["file"]["format"], "fits");
    let saved_path = PathBuf::from(image["file"]["path"].as_str().unwrap());
    assert!(saved_path.is_file());

    let list: Value = decode(
        rig.get("/images?savedOnly=true&limit=1").await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(list["items"][0]["id"], id.to_string());
    verify_previews(&rig, &path).await;
    verify_judging(&rig, &path).await;

    let response = rig.get(&format!("{path}/pixels")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/vnd.ferrosky.pixels"
    );
    assert_eq!(response.headers()["x-width"], "320");
    assert_eq!(response.headers()["x-height"], "240");
    assert_eq!(response.headers()["x-bayer-offset"], "0,0");
    let pixels = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(pixels.len(), 320 * 240 * 2);

    let stats: Value = decode(
        rig.get(&format!("{path}/stats?bins=32")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(stats["histogram"]["bins"], 32);
    assert_eq!(
        stats["histogram"]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .sum::<u64>(),
        320 * 240
    );

    verify_fits_download(&rig, &path, &pixels).await;

    let deleted = rig
        .request(
            Method::DELETE,
            &format!("{path}?deleteFile=true"),
            None,
            &[],
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert!(!saved_path.exists());
    assert_problem(
        rig.get(&path).await,
        StatusCode::NOT_FOUND,
        ProblemCode::ImageNotFound,
    )
    .await;
    rig.finish().await;
}

async fn verify_judging(rig: &Rig, path: &str) {
    let stars: Value = decode(rig.get(&format!("{path}/stars")).await, StatusCode::OK).await;
    assert_eq!(
        (&stars["widthPx"], &stars["heightPx"]),
        (&json!(320), &json!(240))
    );
    let found = stars["stars"].as_array().unwrap();
    assert_eq!(stars["starCount"], found.len());
    assert!(!found.is_empty(), "the simulated sky has stars");
    assert!(
        found
            .iter()
            .all(|star| star["hfrPx"].as_f64().unwrap() > 0.0)
    );
    let one: Value = decode(
        rig.get(&format!("{path}/stars?limit=1")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(one["stars"], json!([found[0]]));
    assert_eq!(
        one["starCount"], stars["starCount"],
        "the count stays complete"
    );
    for limit in ["0", "4097"] {
        assert_problem(
            rig.get(&format!("{path}/stars?limit={limit}")).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            ProblemCode::ValidationFailed,
        )
        .await;
    }

    let tilt: Value = decode(rig.get(&format!("{path}/tilt")).await, StatusCode::OK).await;
    let zones = tilt["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 9);
    assert_eq!(
        (&zones[5]["row"], &zones[5]["column"]),
        (&json!(1), &json!(2))
    );
    let in_zones: u64 = zones
        .iter()
        .map(|zone| zone["starCount"].as_u64().unwrap())
        .sum();
    assert_eq!(tilt["starCount"], in_zones);

    let crops = rig.get(&format!("{path}/aberration")).await;
    assert_eq!(crops.status(), StatusCode::OK);
    assert_eq!(crops.headers()[header::CONTENT_TYPE], "image/jpeg");
    let etag = crops.headers()[header::ETAG].to_str().unwrap().to_owned();
    let again = rig
        .request(
            Method::GET,
            &format!("{path}/aberration"),
            None,
            &[("If-None-Match", &etag)],
        )
        .await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

    for route in ["stars", "tilt", "aberration"] {
        assert_problem(
            rig.get(&format!("/images/{}/{route}", Uuid::now_v7()))
                .await,
            StatusCode::NOT_FOUND,
            ProblemCode::ImageNotFound,
        )
        .await;
    }
}

async fn verify_fits_download(rig: &Rig, path: &str, pixels: &[u8]) {
    let file_path = format!("{path}/file");
    let response = rig.get(&file_path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/fits");
    let file_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let copy = rig.dir.path().join("download.fits");
    std::fs::write(&copy, &file_bytes).unwrap();
    let (frame, _) = ferrosky_imageio::read_fits(&copy, &FramePool::new(1)).unwrap();
    assert_eq!((frame.width, frame.height), (320, 240));
    assert!(
        frame
            .pixels
            .iter()
            .zip(pixels.as_chunks::<2>().0)
            .all(|(sample, pair)| { *sample == u16::from_le_bytes(*pair) })
    );
    let partial = rig
        .request(Method::GET, &file_path, None, &[("Range", "bytes=7-25")])
        .await;
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        partial.headers()[header::CONTENT_RANGE],
        format!("bytes 7-25/{}", file_bytes.len())
    );
    assert_eq!(
        partial.into_body().collect().await.unwrap().to_bytes(),
        file_bytes.slice(7..26)
    );

    let invalid = rig
        .request(
            Method::GET,
            &file_path,
            None,
            &[("Range", "bytes=9999999-")],
        )
        .await;
    assert_eq!(
        invalid.headers()[header::CONTENT_RANGE],
        format!("bytes */{}", file_bytes.len())
    );
    let problem: Problem = decode(invalid, StatusCode::RANGE_NOT_SATISFIABLE).await;
    assert_eq!(problem.status, 416);
}

async fn verify_previews(rig: &Rig, path: &str) {
    for (format, width, content_type) in [("jpeg", 64, "image/jpeg"), ("png", 320, "image/png")] {
        let response = rig
            .get(&format!("{path}/preview?format={format}&width={width}"))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], content_type);
        let etag = response.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(image::load_from_memory(&bytes).unwrap().width(), width);
        let cached = rig
            .request(
                Method::GET,
                &format!("{path}/preview?format={format}&width={width}"),
                None,
                &[("If-None-Match", &etag)],
            )
            .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
    }
    let thumb = rig.get(&format!("{path}/thumbnail")).await;
    assert_eq!(thumb.status(), StatusCode::OK);
    assert_eq!(thumb.headers()[header::CONTENT_TYPE], "image/jpeg");
    let bytes = thumb.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 256);
    assert_problem(
        rig.get(&format!("{path}/preview?quality=0")).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        ProblemCode::ValidationFailed,
    )
    .await;
}

#[tokio::test]
async fn unsaved_capture_streams_generated_fits() {
    let rig = Rig::new().await;
    rig.connect(DeviceKind::Camera).await;
    let id = completed_capture(&rig, false).await;
    let response = rig.get(&format!("/images/{id}/file")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ACCEPT_RANGES], "none");
    let file = response.into_body().collect().await.unwrap().to_bytes();
    let copy = rig.dir.path().join("generated.fits");
    std::fs::write(&copy, &file).unwrap();
    let (frame, _) = ferrosky_imageio::read_fits(&copy, &FramePool::new(1)).unwrap();
    assert_eq!((frame.width, frame.height), (320, 240));
    rig.finish().await;
}

#[tokio::test]
async fn camera_controls_apply_to_the_selected_slot_and_abort_a_capture() {
    let rig = Rig::new().await;
    rig.connect(DeviceKind::Camera).await;
    rig.connect(DeviceKind::GuideCamera).await;
    let guide_config = "/devices/guide-camera/config";
    let response = rig
        .request(
            Method::PATCH,
            guide_config,
            Some(json!({"gain": 25, "binning": 2})),
            &[],
        )
        .await;
    let state: CameraStateDto = decode(response, StatusCode::OK).await;
    let status = state.status.unwrap();
    assert_eq!(status.gain, Some(25));
    assert_eq!(status.binning, 2);
    assert_problem(
        rig.request(
            Method::PATCH,
            guide_config,
            Some(json!({"binning": 5})),
            &[],
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        ProblemCode::ValidationFailed,
    )
    .await;
    assert_problem(
        rig.request(
            Method::POST,
            "/devices/guide-camera/cooling",
            Some(json!({"targetC": -10, "durationS": 0})),
            &[],
        )
        .await,
        StatusCode::NOT_IMPLEMENTED,
        ProblemCode::NotSupported,
    )
    .await;
    for (operation, body) in [
        ("cooling", json!({"targetC": -10, "durationS": 0})),
        ("warming", json!({"durationS": 0})),
    ] {
        let response = rig
            .request(
                Method::POST,
                &format!("/devices/camera/{operation}"),
                Some(body),
                &[("Prefer", "wait=5")],
            )
            .await;
        let job: Job = decode(response, StatusCode::OK).await;
        assert_eq!(job.kind, format!("camera.{operation}"));
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    }

    verify_abort(&rig).await;
    rig.finish().await;
}

async fn verify_abort(rig: &Rig) {
    let abort_path = "/devices/camera/abort";
    assert_problem(
        rig.request(Method::POST, abort_path, None, &[]).await,
        StatusCode::CONFLICT,
        ProblemCode::InvalidState,
    )
    .await;
    let job: Job = decode(
        rig.capture(json!({"exposureS": 15, "save": false}), false)
            .await,
        StatusCode::ACCEPTED,
    )
    .await;
    let camera = rig.core.equipment().camera().unwrap();
    let mut states = camera.watch();
    tokio::time::timeout(
        Duration::from_secs(5),
        states.wait_for(|state| {
            state
                .status
                .as_ref()
                .is_some_and(|status| status.exposure.is_some())
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let state: Value = decode(rig.get("/imaging").await, StatusCode::OK).await;
    assert_eq!(state["busy"], true);
    assert_eq!(state["currentJobId"], job.id.to_string());
    let state: CameraStateDto = decode(rig.get("/devices/camera").await, StatusCode::OK).await;
    assert_eq!(state.status.unwrap().exposure.unwrap().job_id, Some(job.id));
    assert_problem(
        rig.request(
            Method::PATCH,
            "/devices/camera/config",
            Some(json!({"binning": 2})),
            &[],
        )
        .await,
        StatusCode::CONFLICT,
        ProblemCode::ResourceBusy,
    )
    .await;
    let state: CameraStateDto = decode(
        rig.request(Method::POST, abort_path, None, &[]).await,
        StatusCode::OK,
    )
    .await;
    assert!(state.status.unwrap().exposure.is_none());
    let done = rig
        .core
        .jobs()
        .wait(job.id, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(done.state, JobStateKind::Cancelled);
}
