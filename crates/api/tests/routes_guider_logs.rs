// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guide log viewer routes (`/guider/logs/*`) through the in-process HTTP router.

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
    GuideLogDto, GuideLogEventKindDto, GuideLogFileDto, GuideLogSamplesDto, GuideLogSectionKindDto,
    GuideLogSourceDto, Problem, ProblemCode, PulseDirectionDto,
};
use http_body_util::BodyExt as _;
use serde::de::DeserializeOwned;
use tower::ServiceExt as _;
use uuid::Uuid;

const NAME: &str = "InternalGuider_GuideLog_2026-09-23.txt";

const LOG: &str = "PHD2 version InternalGuider [Linux], Log version 2.5. Log enabled at 2026-09-23 21:30:00\n\
\n\
Calibration Begins at 2026-09-23 21:30:10\n\
Equipment Profile = Sim profile\n\
Pixel scale = 1.51 arc-sec/px, Binning = 1, Focal length = 800 mm\n\
Mount = Simulated mount, Calibration Step = 750 ms, Calibration Distance = 25 px, Assume orthogonal axes = no\n\
Direction,Step,dx,dy,x,y,Dist\n\
West,1,1.234,-0.567,969.357,606.889,1.358\n\
West calibration complete. Angle = 30.0 deg, Rate = 4.500 px/sec, Parity = Even\n\
Calibration complete, mount = Simulated mount.\n\
\n\
Guiding Begins at 2026-09-23 21:31:00\n\
Equipment Profile = Sim profile\n\
Pixel scale = 1.51 arc-sec/px, Binning = 1, Focal length = 800 mm\n\
X guide algorithm = Hysteresis, Hysteresis = 0.100, Aggression = 0.700, Minimum move = 0.150\n\
RA = 6.00 hr, Dec = 20.0 deg, Hour angle = -1.25 hr, Pier side = East, Rotator pos = N/A, Alt = 45.3 deg, Az = 120.7 deg\n\
Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,ErrorCode\n\
1,2.100,\"Mount\",0.512,-0.221,0.300,0.450,0.210,0.450,47,E,92,N,,,12345,45.67,0\n\
2,4.200,\"Mount\",0.010,0.020,0.015,-0.012,0.000,0.000,0,,0,,,,12001,44.10,0\n\
3,6.300,\"DROP\",,,,,,,,,,,,,11,1.20,2,\"Star lost - low SNR\"\n\
INFO: DITHER by 1.500, -2.250, new lock pos = 969.623, 605.206\n\
INFO: SETTLING STATE CHANGE, Settling started\n\
4,8.400,\"Mount\",1.0,1.0,1.500,-2.000,1.000,-1.500,200,W,300,S,,,12001,44.10,0\n\
INFO: SETTLING STATE CHANGE, Settling complete\n\
Guiding Ends at 2026-09-23 21:33:00\n\
\n\
Log Summary: calcnt:1 gcnt:1 gdur:120 gacnt:0\n\
Log closed at 2026-09-23 21:33:30\n";

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    router: Router,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-guider-logs");
        paths.ensure_dirs().unwrap();
        let logs = paths.data.join("guider").join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join(NAME), LOG).unwrap();
        // not a guide log name: never listed or served
        std::fs::write(logs.join("secret.txt"), "x").unwrap();
        let config = DaemonConfig::default();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let core = Core::start(CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-guider-logs".into(),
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
        }
    }

    async fn get(&self, path: &str) -> Response {
        let request = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))))
            .body(Body::empty())
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn finish(self) {
        self.core.request_shutdown();
        shutdown(&self.core, Duration::from_secs(5)).await;
    }
}

async fn body(response: Response, expected: StatusCode) -> (axum::http::HeaderMap, Vec<u8>) {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes().to_vec();
    assert_eq!(
        parts.status,
        expected,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    (parts.headers, bytes)
}

async fn json<T: DeserializeOwned>(response: Response, expected: StatusCode) -> T {
    let (_, bytes) = body(response, expected).await;
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_parses_samples_and_downloads_guide_logs() {
    let rig = Rig::new().await;

    let list: Vec<GuideLogFileDto> = json(rig.get("/guider/logs").await, StatusCode::OK).await;
    // PHD2 logs of the machine running the test may follow; ours is internal
    let file = list.iter().find(|f| f.name == NAME).expect("listed");
    assert_eq!(file.source, GuideLogSourceDto::Internal);
    assert_eq!(file.night.as_deref(), Some("2026-09-23"));
    assert_eq!(file.size_bytes, LOG.len() as u64);
    assert!(!file.active);
    assert!(list.iter().all(|f| f.name != "secret.txt"));

    let log: GuideLogDto = json(
        rig.get(&format!("/guider/logs/{NAME}")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(log.file.name, NAME);
    assert_eq!(log.skipped_lines, 0);
    assert_eq!(log.sessions.len(), 1);
    let session = &log.sessions[0];
    assert_eq!(session.enabled_at.as_deref(), Some("2026-09-23T21:30:00"));
    let kinds: Vec<_> = session.sections.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            GuideLogSectionKindDto::Calibration,
            GuideLogSectionKindDto::Guiding
        ]
    );
    let cal = &session.sections[0];
    assert_eq!(cal.calibration_steps.len(), 1);
    assert_eq!(cal.calibration_results[0].angle_deg, Some(30.0));
    let guiding = &session.sections[1];
    assert_eq!(guiding.sample_count, 4);
    assert_eq!(guiding.header.pixel_scale_arcsec, Some(1.51));
    assert_eq!(
        guiding
            .header
            .ra_algorithm
            .as_ref()
            .map(|a| a.name.as_str()),
        Some("Hysteresis")
    );
    let stats = guiding.stats.as_ref().expect("stats");
    assert_eq!((stats.frames, stats.included_frames), (3, 2));
    assert_eq!((stats.dropped_frames, stats.dithers), (1, 1));
    assert!((stats.rms_ra_px - 0.1425).abs() < 1e-9);
    assert!((stats.rms_ra_arcsec.unwrap() - 0.1425 * 1.51).abs() < 1e-9);

    // default section: the first guiding section
    let samples: GuideLogSamplesDto = json(
        rig.get(&format!("/guider/logs/{NAME}/sessions/0")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!((samples.section, samples.total_samples), (1, 4));
    assert!(!samples.downsampled);
    assert_eq!(samples.pixel_scale_arcsec, Some(1.51));
    assert_eq!(
        samples.samples[0].ra_direction,
        Some(PulseDirectionDto::East)
    );
    assert!(samples.samples[2].dropped);
    assert!(samples.samples[3].settling);
    let events: Vec<_> = samples.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        events,
        [
            GuideLogEventKindDto::Dither,
            GuideLogEventKindDto::SettleBegin,
            GuideLogEventKindDto::SettleDone
        ]
    );

    let ranged: GuideLogSamplesDto = json(
        rig.get(&format!(
            "/guider/logs/{NAME}/sessions/0?section=1&from=3&to=7&max=10"
        ))
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(ranged.total_samples, 2);
    assert_eq!(ranged.events.len(), 2);

    let (headers, bytes) = body(
        rig.get(&format!("/guider/logs/{NAME}/file")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(bytes, LOG.as_bytes());
    assert!(
        headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains(NAME)
    );
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );

    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_unknown_names_traversal_and_bad_queries() {
    let rig = Rig::new().await;
    for path in [
        "/guider/logs/secret.txt".to_owned(),
        "/guider/logs/InternalGuider_GuideLog_2020-01-01.txt".to_owned(),
        "/guider/logs/..%2F..%2Fconfig.toml".to_owned(),
        "/guider/logs/..%5Csecret.txt/file".to_owned(),
        "/guider/logs/secret.txt/file".to_owned(),
        format!("/guider/logs/{NAME}/sessions/5"),
        format!("/guider/logs/{NAME}/sessions/0?section=9"),
    ] {
        let problem: Problem = json(rig.get(&path).await, StatusCode::NOT_FOUND).await;
        assert_eq!(problem.code, ProblemCode::NotFound, "{path}");
    }
    let problem: Problem = json(
        rig.get(&format!("/guider/logs/{NAME}/sessions/0?from=9&to=1"))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(problem.code, ProblemCode::ValidationFailed);
    let _: Problem = json(
        rig.get(&format!("/guider/logs/{NAME}/sessions/x")).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    rig.finish().await;
}
