// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Taking the framing over from a picture: header coordinates, the solver, uploads and errors.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::{DaemonConfig, PlateSolveConfig},
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_proto::{Job, JobState, Scope, Uuid, framing::FileFraming};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

struct Rig {
    root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    control: String,
}

impl Rig {
    async fn new(solver: bool, max_upload_bytes: u64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let pictures = root.path().join("pictures");
        std::fs::create_dir(&pictures).unwrap();
        let paths = Roots::under(root.path()).paths("routes-framing");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig {
            platesolve: solver.then(|| PlateSolveConfig {
                simulator: true,
                ..PlateSolveConfig::default()
            }),
            ..DaemonConfig::default()
        };
        config.security.trust_loopback = false;
        config.files.max_upload_bytes = max_upload_bytes;
        config.files.roots.insert("images".into(), pictures);
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-framing".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = solver;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        let mut rig = Self {
            root,
            core,
            app,
            control: String::new(),
        };
        rig.control = rig.token(Scope::Control);
        rig
    }

    fn token(&self, scope: Scope) -> String {
        let name = format!("t-{scope:?}");
        let token = self.core.tokens().create(&name, scope, None).unwrap();
        format!("Bearer {token}")
    }

    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.root.path().join("pictures").join(name), data).unwrap();
    }

    async fn post(&self, path: &str, auth: &str, kind: &str, body: Vec<u8>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41_000))))
            .header(header::AUTHORIZATION, auth)
            .header(header::CONTENT_TYPE, kind)
            .header("Prefer", "wait=60")
            .body(Body::from(body))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn frame_root(&self, path: &str) -> Job {
        let body = json!({"root": "images", "path": path}).to_string();
        let (status, job) = self
            .post(
                "/framing/file",
                &self.control,
                "application/json",
                body.into(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{job}");
        serde_json::from_value(job).unwrap()
    }

    async fn frame_upload(&self, data: &[u8]) -> (StatusCode, Value) {
        let kind = "application/octet-stream";
        self.post("/framing/file/upload", &self.control, kind, data.to_vec())
            .await
    }
}

fn framing(job: Job) -> FileFraming {
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(job.kind, "framing.file");
    serde_json::from_value(job.result.unwrap()).unwrap()
}

fn reason(job: &Job) -> &str {
    assert_eq!(job.state, JobState::Failed, "{job:?}");
    job.error.as_ref().unwrap().reason.as_deref().unwrap()
}

/// A floating point picture with a few stars, as stacking programs write it.
fn fits(cards: &[(&str, &str)]) -> Vec<u8> {
    let mut text = String::new();
    let fixed = [
        ("SIMPLE", "T"),
        ("BITPIX", "-32"),
        ("NAXIS", "2"),
        ("NAXIS1", "64"),
        ("NAXIS2", "48"),
    ];
    for (key, value) in fixed.iter().chain(cards) {
        let card = format!("{key:<8}= {value:>20}");
        write!(text, "{card:<80}").unwrap();
    }
    write!(text, "{:<80}", "END").unwrap();
    let mut data = format!("{text:<width$}", width = text.len().div_ceil(2880) * 2880).into_bytes();
    for index in 0..64 * 48 {
        let value = if index % 517 == 0 { 0.9_f32 } else { 0.01 };
        data.extend(value.to_be_bytes());
    }
    data
}

const HEADER: [(&str, &str); 9] = [
    ("OBJECT", "'M 31    '"),
    ("CTYPE1", "'RA---TAN'"),
    ("CTYPE2", "'DEC--TAN'"),
    ("CRVAL1", "10.68"),
    ("CRVAL2", "41.27"),
    ("CRPIX1", "32.5"),
    ("CRPIX2", "24.5"),
    ("CD1_1", "-0.02"),
    ("CD2_2", "0.02"),
];

#[tokio::test(flavor = "multi_thread")]
async fn the_header_decides_and_nothing_stays_behind() {
    // Without a solver: valid coordinates in the header need none.
    let rig = Rig::new(false, 1 << 20).await;
    let picture = fits(&HEADER);
    rig.write("m31.fits", &picture);
    let found = framing(rig.frame_root("m31.fits").await);
    assert!((found.center.ra_deg - 10.68).abs() < 1e-9);
    assert!((found.center.dec_deg - 41.27).abs() < 1e-9);
    // Bottom row first and north up: the camera counts its rows from the top.
    assert!((found.position_angle_deg - 180.0).abs() < 1e-6);
    assert!((found.width_deg - 1.28).abs() < 1e-3 && (found.height_deg - 0.96).abs() < 1e-3);
    assert_eq!(found.object_name.as_deref(), Some("M 31"));
    assert_eq!(found.solver, None);

    let files = |path: &Path| std::fs::read_dir(path).unwrap().count();
    let data = rig.core.paths().data.clone();
    let before = files(&data);
    let (status, job) = rig.frame_upload(&picture).await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(framing(serde_json::from_value(job).unwrap()), found);
    assert_eq!(files(&data), before);

    // Without coordinates a solver would have to look.
    rig.write("plain.fits", &fits(&[]));
    assert_eq!(
        reason(&rig.frame_root("plain.fits").await),
        "framing-file-no-solver"
    );
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_without_coordinates_is_solved() {
    let rig = Rig::new(true, 1 << 20).await;
    rig.write("a.fits", &fits(&[("ROWORDER", "'TOP-DOWN'")]));
    rig.write("b.fits", &fits(&[]));
    let top = framing(rig.frame_root("a.fits").await);
    let bottom = framing(rig.frame_root("b.fits").await);
    for found in [&top, &bottom] {
        assert!(found.solver.is_some());
        assert!((0.0..360.0).contains(&found.position_angle_deg));
        assert!(found.width_deg > 0.0 && found.height_deg > 0.0);
    }
    // The same solution, but the rows of the second file run upwards.
    let turn = (top.position_angle_deg - bottom.position_angle_deg).rem_euclid(360.0);
    assert!((turn - 180.0).abs() < 1.0, "{turn}");
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_have_a_stable_reason() {
    let rig = Rig::new(true, 8 * 1024).await;
    rig.write("text.fits", b"not a picture");
    rig.write("short.fits", &fits(&[])[..4000]);
    for (path, expected) in [
        ("text.fits", "framing-file-not-fits"),
        ("short.fits", "framing-file-unreadable"),
        ("missing.fits", "file-not-found"),
        ("../secret.fits", "framing-file-unreadable"),
        ("//server/share/a.fits", "framing-file-unreadable"),
    ] {
        assert_eq!(reason(&rig.frame_root(path).await), expected, "{path}");
    }
    let (status, problem) = rig.frame_upload(&fits(&[])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["reason"], "framing-file-too-large");
    let (_, job) = rig.frame_upload(b"").await;
    assert_eq!(
        reason(&serde_json::from_value(job).unwrap()),
        "framing-file-not-fits"
    );
    let read = rig.token(Scope::Read);
    for path in ["/framing/file", "/framing/file/upload"] {
        let (status, _) = rig
            .post(path, &read, "application/json", b"{}".into())
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    shutdown(&rig.core, Duration::from_secs(5)).await;
}
