// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! File routes through the assembled API: scopes, root confinement and image decoding.
//!
//! Set `FERROSKY_LIBRAW` to a `LibRaw` library to run the RAW route tests.

// Each test walks every files route in one table-driven body.
#![allow(clippy::too_many_lines)]

use std::{fmt::Write as _, sync::Arc, time::Duration};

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
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{FitsWriteOptions, write_fits};
use ferrosky_proto::Scope;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &[u8] = b"outside-the-root";

struct Rig {
    tmp: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

impl Rig {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let files = tmp.path().join("files");
        std::fs::create_dir_all(files.join("sub")).unwrap();
        std::fs::write(tmp.path().join("secret.txt"), SECRET).unwrap();
        std::fs::write(files.join("note.txt"), b"hello").unwrap();
        let paths = Roots::under(&data).paths("files-test");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.files.roots.insert("images".to_owned(), files);
        config.files.raw_library = std::env::var_os("FERROSKY_LIBRAW").map(Into::into);
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "files-test".to_owned(),
                id: Uuid::now_v7(),
                port: 7420,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self { tmp, core, app }
    }

    fn files(&self) -> std::path::PathBuf {
        self.tmp.path().join("files")
    }

    fn token(&self, scope: Scope) -> String {
        format!(
            "Bearer {}",
            // Token names must be unique per store.
            self.core
                .tokens()
                .create(&format!("t-{scope:?}"), scope, None)
                .unwrap()
        )
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        auth: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{uri}"))
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                42_000,
            ))));
        if let Some(auth) = auth {
            req = req.header(header::AUTHORIZATION, auth);
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        self.app
            .clone()
            .oneshot(
                req.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn upload(&self, uri: &str, auth: Option<&str>, bytes: &'static [u8]) -> Response {
        let mut req = Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/v1{uri}"))
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                42_000,
            ))));
        if let Some(auth) = auth {
            req = req.header(header::AUTHORIZATION, auth);
        }
        self.app
            .clone()
            .oneshot(req.body(Body::from(bytes)).unwrap())
            .await
            .unwrap()
    }

    /// Nothing outside the files root changed.
    fn assert_untouched(&self, context: &str) {
        assert_eq!(
            std::fs::read(self.tmp.path().join("secret.txt")).unwrap(),
            SECRET,
            "{context}"
        );
        let mut top: Vec<_> = std::fs::read_dir(self.tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        top.sort();
        assert_eq!(top, ["data", "files", "secret.txt"], "{context}");
        assert_eq!(
            std::fs::read(self.files().join("note.txt")).unwrap(),
            b"hello",
            "{context}"
        );
    }
}

async fn body_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn frame(width: u32, height: u32) -> RawFrame {
    let pool = FramePool::new(1);
    let mut pixels = pool.acquire((width * height) as usize);
    for (index, value) in pixels.as_mut_slice().iter_mut().enumerate() {
        *value = u16::try_from(index % 60_000).unwrap() + 100;
    }
    RawFrame {
        width,
        height,
        bit_depth: 16,
        pixels: pixels.freeze(),
        sensor_type: SensorType::Monochrome,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: Duration::from_secs(2),
    }
}

fn pct(path: &str) -> String {
    path.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
        out
    })
}

#[tokio::test]
async fn scopes_gate_every_files_route() {
    let rig = Rig::new().await;
    let read = rig.token(Scope::Read);
    let control = rig.token(Scope::Control);
    let admin = rig.token(Scope::Admin);
    write_fits(
        &rig.files().join("a.fits"),
        &frame(8, 4),
        &ImageMetadata::default(),
        &FitsWriteOptions { sync: false },
    )
    .unwrap();
    let get = |uri: &'static str| (Method::GET, uri);
    let reads = [
        get("/files"),
        get("/files/images/list"),
        get("/files/images/stat?path=note.txt"),
        get("/files/images/download?path=note.txt"),
        get("/files/images/preview?path=a.fits"),
        get("/files/images/pixels?path=a.fits"),
        get("/files/images/header?path=a.fits"),
    ];
    for (method, uri) in &reads {
        for token in [&read, &control, &admin] {
            let status = rig
                .call(method.clone(), uri, Some(token), None)
                .await
                .status();
            assert_eq!(status, StatusCode::OK, "{uri}");
        }
        let status = rig.call(method.clone(), uri, None, None).await.status();
        assert_eq!(status, StatusCode::OK, "loopback without token {uri}");
        let status = rig
            .call(method.clone(), uri, Some("Bearer bogus"), None)
            .await
            .status();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "invalid token {uri}");
    }
    // Writes need admin: read and control are refused before anything touches the disk.
    for token in [&read, &control] {
        let mkdir = rig
            .call(
                Method::POST,
                "/files/images/mkdir",
                Some(token),
                Some(json!({"path": "made"})),
            )
            .await;
        assert_eq!(mkdir.status(), StatusCode::FORBIDDEN);
        let rename = rig
            .call(
                Method::POST,
                "/files/images/rename",
                Some(token),
                Some(json!({"from": "note.txt", "to": "renamed.txt"})),
            )
            .await;
        assert_eq!(rename.status(), StatusCode::FORBIDDEN);
        let delete = rig
            .call(
                Method::DELETE,
                "/files/images/entry?path=note.txt",
                Some(token),
                None,
            )
            .await;
        assert_eq!(delete.status(), StatusCode::FORBIDDEN);
        let upload = rig
            .upload("/files/images/upload?path=up.bin", Some(token), b"x")
            .await;
        assert_eq!(upload.status(), StatusCode::FORBIDDEN);
    }
    assert!(!rig.files().join("made").exists());
    assert!(!rig.files().join("renamed.txt").exists());
    assert!(!rig.files().join("up.bin").exists());
    assert!(rig.files().join("note.txt").exists());
    // Admin may do all of them.
    let made = rig
        .call(
            Method::POST,
            "/files/images/mkdir",
            Some(&admin),
            Some(json!({"path": "made"})),
        )
        .await;
    assert_eq!(made.status(), StatusCode::NO_CONTENT);
    let uploaded = rig
        .upload(
            "/files/images/upload?path=made/up.bin",
            Some(&admin),
            b"xyz",
        )
        .await;
    assert_eq!(uploaded.status(), StatusCode::NO_CONTENT);
    let renamed = rig
        .call(
            Method::POST,
            "/files/images/rename",
            Some(&admin),
            Some(json!({"from": "made/up.bin", "to": "made/moved.bin"})),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read(rig.files().join("made/moved.bin")).unwrap(),
        b"xyz"
    );
    let removed = rig
        .call(
            Method::DELETE,
            "/files/images/entry?path=made/moved.bin",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn hostile_paths_are_refused_by_every_route() {
    let rig = Rig::new().await;
    let admin = rig.token(Scope::Admin);
    let paths = [
        "..",
        "../secret.txt",
        "sub/../../secret.txt",
        "..\\secret.txt",
        "/secret.txt",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "C:/Windows/win.ini",
        "\\\\server\\share\\x",
        "//server/share/x",
        "\\\\?\\C:\\Windows",
        "NUL",
        "con.fits",
        "note.txt:stream",
        "note.txt::$DATA",
        "note.txt.",
        "note.txt ",
        "a\0b",
        "a\nb",
        "sub//x",
        "./note.txt",
        "sub/.",
        "...",
    ];
    for path in paths {
        let q = pct(path);
        for route in ["stat", "download", "preview", "pixels", "header", "list"] {
            let uri = format!("/files/images/{route}?path={q}");
            let response = rig.call(Method::GET, &uri, Some(&admin), None).await;
            let status = response.status();
            assert!(status.is_client_error(), "{route} {path:?} -> {status}");
            assert_ne!(status, StatusCode::UNAUTHORIZED);
        }
        let delete = rig
            .call(
                Method::DELETE,
                &format!("/files/images/entry?path={q}"),
                Some(&admin),
                None,
            )
            .await;
        assert!(delete.status().is_client_error(), "delete {path:?}");
        let mkdir = rig
            .call(
                Method::POST,
                "/files/images/mkdir",
                Some(&admin),
                Some(json!({"path": path})),
            )
            .await;
        assert!(mkdir.status().is_client_error(), "mkdir {path:?}");
        let rename_from = rig
            .call(
                Method::POST,
                "/files/images/rename",
                Some(&admin),
                Some(json!({"from": path, "to": "stolen.txt"})),
            )
            .await;
        assert!(
            rename_from.status().is_client_error(),
            "rename from {path:?}"
        );
        let rename_to = rig
            .call(
                Method::POST,
                "/files/images/rename",
                Some(&admin),
                Some(json!({"from": "note.txt", "to": path})),
            )
            .await;
        assert!(rename_to.status().is_client_error(), "rename to {path:?}");
        let upload = rig
            .upload(
                &format!("/files/images/upload?path={q}"),
                Some(&admin),
                b"evil",
            )
            .await;
        assert!(upload.status().is_client_error(), "upload {path:?}");
        rig.assert_untouched(&format!("{path:?}"));
    }
    // Percent-encoded separators reach the store decoded exactly once.
    for raw in [
        "%2e%2e%2fsecret.txt",
        "..%2fsecret.txt",
        "%2e%2e/secret.txt",
        "%252e%252e%252fsecret.txt",
        "..%5csecret.txt",
        "%00",
        "sub%2f..%2f..%2fsecret.txt",
    ] {
        for route in ["stat", "download", "pixels", "header", "list"] {
            let uri = format!("/files/images/{route}?path={raw}");
            let status = rig
                .call(Method::GET, &uri, Some(&admin), None)
                .await
                .status();
            assert!(status.is_client_error(), "{route} {raw} -> {status}");
        }
        let delete = rig
            .call(
                Method::DELETE,
                &format!("/files/images/entry?path={raw}"),
                Some(&admin),
                None,
            )
            .await;
        assert!(delete.status().is_client_error(), "delete {raw}");
        rig.assert_untouched(raw);
    }
    // Unknown, differently-cased and malformed root aliases.
    for root in [
        "IMAGES",
        "Images",
        "..",
        "%2e%2e",
        "images%2f..",
        "root",
        "images%00",
        "C%3A",
    ] {
        for uri in [
            format!("/files/{root}/list"),
            format!("/files/{root}/stat?path=note.txt"),
            format!("/files/{root}/download?path=note.txt"),
        ] {
            let status = rig
                .call(Method::GET, &uri, Some(&admin), None)
                .await
                .status();
            assert!(status.is_client_error(), "{uri} -> {status}");
        }
        let mkdir = rig
            .call(
                Method::POST,
                &format!("/files/{root}/mkdir"),
                Some(&admin),
                Some(json!({"path": "x"})),
            )
            .await;
        assert!(mkdir.status().is_client_error(), "mkdir in {root}");
    }
    rig.assert_untouched("aliases");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn upload_limits_and_listing_arguments_are_validated() {
    let rig = Rig::new().await;
    for limit in ["0", "1001", "-1", "abc"] {
        let status = rig
            .call(
                Method::GET,
                &format!("/files/images/list?limit={limit}"),
                None,
                None,
            )
            .await
            .status();
        assert!(status.is_client_error(), "limit {limit}");
    }
    let status = rig
        .call(Method::GET, "/files/images/list?after=..%2Fx", None, None)
        .await
        .status();
    assert!(status.is_client_error());
    let (status, listing) = body_json(
        rig.call(Method::GET, "/files/images/list", None, None)
            .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listing["entries"][0]["name"], "note.txt");
    // Roots never reveal host paths.
    let (_, roots) = body_json(rig.call(Method::GET, "/files", None, None).await).await;
    assert_eq!(roots, json!({"roots": ["images"]}));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn fits_preview_pixels_and_header() {
    let rig = Rig::new().await;
    write_fits(
        &rig.files().join("sub/a.fits"),
        &frame(16, 8),
        &ImageMetadata::default(),
        &FitsWriteOptions { sync: false },
    )
    .unwrap();
    let pixels = rig
        .call(
            Method::GET,
            "/files/images/pixels?path=sub/a.fits",
            None,
            None,
        )
        .await;
    assert_eq!(pixels.status(), StatusCode::OK);
    assert_eq!(pixels.headers()["x-width"], "16");
    assert_eq!(pixels.headers()["x-height"], "8");
    let bytes = pixels.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes.len(), 16 * 8 * 2);
    assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 100);
    let preview = rig
        .call(
            Method::GET,
            "/files/images/preview?path=sub/a.fits",
            None,
            None,
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let header = rig
        .call(
            Method::GET,
            "/files/images/header?path=sub/a.fits",
            None,
            None,
        )
        .await;
    let (status, cards) = body_json(header).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        cards
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["key"] == "NAXIS1" && card["value"] == 16)
    );
    // Not an image: client-visible failure, not an internal error.
    let text = rig
        .call(
            Method::GET,
            "/files/images/pixels?path=note.txt",
            None,
            None,
        )
        .await;
    assert!(text.status().is_client_error() || text.status() == StatusCode::NOT_IMPLEMENTED);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn raw_files_decode_through_the_files_routes() {
    let rig = Rig::new().await;
    let dng = include_bytes!("../../raw/tests/data/synthetic-bayer.dng");
    std::fs::write(rig.files().join("shot.dng"), dng).unwrap();
    let pixels = rig
        .call(
            Method::GET,
            "/files/images/pixels?path=shot.dng",
            None,
            None,
        )
        .await;
    // Without FERROSKY_LIBRAW the daemon still finds a LibRaw installed on the system (as on
    // the Ubuntu runners); only a host without one answers 501.
    if std::env::var_os("FERROSKY_LIBRAW").is_none() && pixels.status() != StatusCode::OK {
        eprintln!("SKIPPED RAW decode: no LibRaw found; checking the unconfigured error only");
        assert_eq!(pixels.status(), StatusCode::NOT_IMPLEMENTED);
        shutdown(&rig.core, Duration::from_secs(3)).await;
        return;
    }
    assert_eq!(pixels.status(), StatusCode::OK);
    assert_eq!(pixels.headers()["x-width"], "32");
    assert_eq!(pixels.headers()["x-height"], "32");
    let bytes = pixels.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes.len(), 32 * 32 * 2);
    assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 64);
    let (status, cards) = body_json(
        rig.call(
            Method::GET,
            "/files/images/header?path=shot.dng",
            None,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cards = cards.as_array().unwrap();
    let find = |key: &str| cards.iter().find(|card| card["key"] == key);
    assert_eq!(find("BAYERPAT").unwrap()["value"], "RGGB");
    assert_eq!(
        find("INSTRUME").unwrap()["value"],
        "Ferrosky Synthetic RGGB"
    );
    let preview = rig
        .call(
            Method::GET,
            "/files/images/preview?path=shot.dng",
            None,
            None,
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/jpeg");
    // Truncated RAW fails as a client-visible error.
    std::fs::write(rig.files().join("cut.dng"), &dng[..200]).unwrap();
    let cut = rig
        .call(Method::GET, "/files/images/pixels?path=cut.dng", None, None)
        .await;
    assert!(cut.status().is_client_error() || cut.status() == StatusCode::NOT_IMPLEMENTED);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
