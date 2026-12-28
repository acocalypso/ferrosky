// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T80: diagnostics bundle routes through the in-process router: preview, zip contents,
//! redaction of secrets, the home directory and the site location, crash reports, the admin
//! scope and the one-bundle-at-a-time limit.

#![allow(
    clippy::unused_async_trait_impl,
    clippy::unnecessary_literal_bound,
    reason = "a mock driver and provider implement the traits' async and &str signatures"
)]

use std::io::{Cursor, Read as _};
use std::path::Path;
use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::config::{DaemonConfig, PlateSolveConfig, WebSolveConfig};
use ferrosky_app::diagnostics::{BuildGuard, crash_dir, panic::write_report};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, logging, paths::Roots, shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::CancellationToken;
use ferrosky_core::error::DeviceResult;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProperty, DeviceProvider, PropertyType,
    SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, spawn_safety_monitor,
};
use ferrosky_proto::{DiagnosticsPreviewDto, Scope};
use futures::future::BoxFuture;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const INSTANCE: &str = "routes-diag";
const SECRET_URL_PASSWORD: &str = "hunter2pw";
const SECRET_ENV: &str = "DIAG_SECRET_ENV_NAME";
const LOG_SECRET: &str = "supersecret123";
const WEATHER_KEY: &str = "owmKey4711abc";
const LOG_FILE: &str = "ferroskyd.2026-12-01.log";
const LATITUDE: f64 = 48.137_154;
const LONGITUDE: f64 = 11.575_382;
const OBSERVER: &str = "Jane Stargazer";
const OBSERVATORY: &str = "Hinterhof Sternwarte";
const DEVICE_ID: &str = "diagtest:safety";

/// A safety monitor that exports INDI-style site properties.
struct SiteSafety;

impl SafetyMonitorDriver for SiteSafety {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<SafetyMonitorCaps> {
        Ok(SafetyMonitorCaps)
    }
    async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
        Ok(SafetyMonitorStatus { safe: Some(true) })
    }
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let property = |name: &str, label: &str, value: Value| DeviceProperty {
            name: name.into(),
            label: label.into(),
            ty: PropertyType::Number,
            value,
            writable: false,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: None,
        };
        Ok(vec![
            property("GEOGRAPHIC_COORD/LAT", "Lat (dd:mm:ss)", json!(LATITUDE)),
            property("GEOGRAPHIC_COORD/LONG", "Lon (dd:mm:ss)", json!(LONGITUDE)),
            property("WEATHER/SKY_TEMP", "Sky", json!(-18.25)),
            property("AUTH/PASSWORD", "Password", json!("device-password")),
        ])
    }
}

struct SiteProvider;

impl DeviceProvider for SiteProvider {
    fn backend(&self) -> &str {
        "diagtest"
    }
    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            Ok(if kind == DeviceKind::SafetyMonitor {
                vec![DeviceDescriptor::new(
                    DEVICE_ID,
                    "Site safety",
                    "diagtest",
                    kind,
                )]
            } else {
                Vec::new()
            })
        })
    }
    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move { Ok(spawn_safety_monitor(SiteSafety, ctx).into()) })
    }
}

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    router: Router,
    tokens: Arc<TokenStore>,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths(INSTANCE);
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            platesolve: Some(PlateSolveConfig {
                astrometry_net: Some(WebSolveConfig {
                    base_url: format!("https://user:{SECRET_URL_PASSWORD}@nova.example/api"),
                    api_key_env: SECRET_ENV.into(),
                    allow_upload: false,
                }),
                ..PlateSolveConfig::default()
            }),
            ..DaemonConfig::default()
        };
        let home = std::env::home_dir()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap();
        std::fs::write(
            paths.logs.join(LOG_FILE),
            format!(
                "2026-12-01T10:00:00Z  INFO request token={LOG_SECRET} file={home}/diag.txt\n\
                 2026-12-01T10:00:01Z  INFO site lat=48.13715 lon=11.57538 observer={OBSERVER}\n"
            ),
        )
        .unwrap();
        write_report(
            &crash_dir(&paths.logs),
            "Ferrosky panic report\nmessage: route test\n",
            jiff::Timestamp::now(),
        )
        .unwrap();
        std::fs::write(
            paths.data.join("sequence-last.json"),
            json!({"name": "Night one", "command": format!("notify --token {LOG_SECRET}")})
                .to_string(),
        )
        .unwrap();
        let reports = paths.data.join("reports");
        std::fs::create_dir_all(&reports).unwrap();
        std::fs::write(reports.join("session-test.json"), "{\"frames\": 3}").unwrap();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let tokens = Arc::new(tokens);
        let core = Core::start(CoreOptions::new(
            config,
            paths,
            log,
            tokens.clone(),
            InstanceIdentity {
                name: INSTANCE.into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        ))
        .await
        .unwrap();
        let active = core.profiles().active().id;
        core.profiles()
            .update_settings(active, |s| {
                s.site.latitude_deg = LATITUDE;
                s.site.longitude_deg = LONGITUDE;
                s.site.observer = OBSERVER.into();
                s.site.observatory = OBSERVATORY.into();
                s.web_weather = Some(ferrosky_profile::settings::WebWeatherSettings {
                    open_weather_map_api_key: WEATHER_KEY.into(),
                    ..Default::default()
                });
            })
            .unwrap();
        core.equipment().register_provider(Arc::new(SiteProvider));
        core.equipment()
            .connect(
                DeviceKind::SafetyMonitor,
                Some(DEVICE_ID),
                &CancellationToken::new(),
            )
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

    async fn bundle(&self, options: Value) -> zip::ZipArchive<Cursor<Vec<u8>>> {
        let response = self
            .request(Method::POST, "/system/diagnostics", Some(options), None)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        zip::ZipArchive::new(Cursor::new(bytes(response).await)).unwrap()
    }
}

async fn bytes(response: Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

fn entry(zip: &mut zip::ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
    let mut text = String::new();
    zip.by_name(name)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .read_to_string(&mut text)
        .unwrap();
    text
}

async fn assert_preview(rig: &Rig) {
    // preview: the defaults and the expected files
    let response = rig
        .request(Method::GET, "/system/diagnostics/preview", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let preview: DiagnosticsPreviewDto = serde_json::from_slice(&bytes(response).await).unwrap();
    assert!(
        preview
            .file_name
            .starts_with(&format!("ferrosky-diagnostics-{INSTANCE}-"))
    );
    assert!(
        Path::new(&preview.file_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    );
    assert_eq!(preview.options.days, Some(3));
    assert_eq!(preview.options.include_guide_logs, Some(true));
    assert_eq!(preview.options.include_incidents, Some(false));
    assert_eq!(preview.options.include_location, Some(false));
    let paths: Vec<&str> = preview.files.iter().map(|f| f.path.as_str()).collect();
    for expected in [
        "summary.json",
        "config.toml",
        "profiles/active.json",
        "profiles/list.json",
        "equipment.json",
        "state.json",
        "logs/ring-buffer.txt",
        "updates.json",
        "sequence.json",
        "reports/session-test.json",
        "incidents/list.json",
        "README.txt",
    ] {
        assert!(paths.contains(&expected), "{expected} in {paths:?}");
    }
    assert!(
        paths.contains(&format!("logs/{LOG_FILE}").as_str()),
        "{paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.starts_with("crash/panic-")
            && Path::new(p)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))),
        "{paths:?}"
    );
    assert_eq!(
        preview.total_bytes,
        preview.files.iter().map(|f| f.size_bytes).sum::<u64>()
    );
    assert!(
        preview
            .redactions
            .iter()
            .any(|rule| rule.contains("tokens.toml"))
    );

    // options are applied and clamped
    let response = rig
        .request(
            Method::GET,
            "/system/diagnostics/preview?days=40&includeGuideLogs=false",
            None,
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let limited: DiagnosticsPreviewDto = serde_json::from_slice(&bytes(response).await).unwrap();
    assert_eq!(limited.options.days, Some(14));
    assert_eq!(limited.options.include_guide_logs, Some(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn bundle_preview_contents_redaction_and_scope() {
    let rig = Rig::new().await;
    assert_preview(&rig).await;

    // a refused request is in the activity log, without its query
    let response = rig
        .request(
            Method::DELETE,
            &format!("/profiles/{}?token={LOG_SECRET}", Uuid::now_v7()),
            None,
            None,
        )
        .await;
    assert!(response.status().is_client_error());

    // the bundle itself
    let response = rig
        .request(Method::POST, "/system/diagnostics", Some(json!({})), None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
    let disposition = response.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        disposition.contains(&format!("ferrosky-diagnostics-{INSTANCE}-")),
        "{disposition}"
    );
    let body = bytes(response).await;
    let mut zip = zip::ZipArchive::new(Cursor::new(body)).unwrap();

    let summary: Value = serde_json::from_str(&entry(&mut zip, "summary.json")).unwrap();
    assert_eq!(summary["product"], "Ferrosky");
    assert_eq!(summary["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(summary["instance"]["name"], INSTANCE);
    assert!(summary["cpuCount"].as_u64().unwrap() >= 1);
    assert!(summary["time"]["utc"].is_string());

    let config = entry(&mut zip, "config.toml");
    assert!(!config.contains(SECRET_URL_PASSWORD), "{config}");
    assert!(!config.contains(SECRET_ENV), "{config}");
    assert!(config.contains("<redacted>"), "{config}");
    assert!(config.contains("nova.example"), "{config}");

    let log = entry(&mut zip, &format!("logs/{LOG_FILE}"));
    assert!(!log.contains(LOG_SECRET), "{log}");
    assert!(log.contains("file=~/diag.txt"), "{log}");

    serde_json::from_str::<Value>(&entry(&mut zip, "updates.json")).unwrap();
    let sequence = entry(&mut zip, "sequence.json");
    assert!(sequence.contains("Night one"), "{sequence}");
    assert!(!sequence.contains(LOG_SECRET), "{sequence}");
    serde_json::from_str::<Value>(&entry(&mut zip, "reports/session-test.json")).unwrap();
    let activity = zip
        .file_names()
        .filter_map(Result::ok)
        .find(|n| n.starts_with("logs/activity."))
        .map(std::borrow::Cow::into_owned)
        .unwrap();
    let activity = entry(&mut zip, &activity);
    assert!(!activity.contains("not included"), "{activity}");
    assert!(activity.contains("DELETE /profiles/"), "{activity}");
    assert!(!activity.contains(LOG_SECRET), "{activity}");

    let crash = zip
        .file_names()
        .filter_map(Result::ok)
        .find(|n| n.starts_with("crash/"))
        .map(std::borrow::Cow::into_owned)
        .unwrap();
    assert!(entry(&mut zip, &crash).contains("message: route test"));

    let equipment: Value = serde_json::from_str(&entry(&mut zip, "equipment.json")).unwrap();
    assert_eq!(equipment["slots"].as_array().unwrap().len(), 12);
    let state: Value = serde_json::from_str(&entry(&mut zip, "state.json")).unwrap();
    assert!(state["guider"]["status"].is_object(), "{state}");
    assert!(state["jobs"].is_array());
    assert!(state["events"].is_array());
    let profile: Value = serde_json::from_str(&entry(&mut zip, "profiles/active.json")).unwrap();
    assert!(profile["settings"]["site"].is_object());
    assert!(!profile.to_string().contains(WEATHER_KEY), "{profile}");
    let readme = entry(&mut zip, "README.txt");
    assert!(readme.contains("Ferrosky diagnostics bundle"));
    assert!(readme.contains("config.toml"));
    serde_json::from_str::<Value>(&entry(&mut zip, "incidents/list.json")).unwrap();

    // an empty body uses the defaults
    let response = rig
        .request(Method::POST, "/system/diagnostics", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(zip::ZipArchive::new(Cursor::new(bytes(response).await)).is_ok());

    // read and control tokens are not enough
    let read = rig.tokens.create("diag-read", Scope::Read, None).unwrap();
    let control = rig
        .tokens
        .create("diag-control", Scope::Control, None)
        .unwrap();
    for token in [&read, &control] {
        for (method, path) in [
            (Method::POST, "/system/diagnostics"),
            (Method::GET, "/system/diagnostics/preview"),
        ] {
            let response = rig.request(method, path, None, Some(token)).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        }
    }

    shutdown(&rig.core, std::time::Duration::from_secs(5)).await;
}

fn property<'a>(equipment: &'a Value, name: &str) -> &'a Value {
    equipment["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|slot| slot["properties"].as_array())
        .flatten()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("{name} in {equipment}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn location_and_site_names_are_masked_unless_requested() {
    let rig = Rig::new().await;

    // default: rounded in the profile and the device properties, masked in the log
    let mut zip = rig.bundle(json!({})).await;
    let profile_text = entry(&mut zip, "profiles/active.json");
    let profile: Value = serde_json::from_str(&profile_text).unwrap();
    let site = &profile["settings"]["site"];
    assert_eq!(site["latitudeDeg"], json!(48.1));
    assert_eq!(site["longitudeDeg"], json!(11.6));
    assert_eq!(site["observer"], "<observer>");
    assert_eq!(site["observatory"], "<observatory>");
    assert!(!profile_text.contains("48.137"), "{profile_text}");
    let equipment_text = entry(&mut zip, "equipment.json");
    let equipment: Value = serde_json::from_str(&equipment_text).unwrap();
    assert_eq!(
        property(&equipment, "GEOGRAPHIC_COORD/LAT")["value"],
        json!(48.1)
    );
    assert_eq!(
        property(&equipment, "GEOGRAPHIC_COORD/LONG")["value"],
        json!(11.6)
    );
    assert_eq!(
        property(&equipment, "WEATHER/SKY_TEMP")["value"],
        json!(-18.25)
    );
    assert_eq!(property(&equipment, "AUTH/PASSWORD")["value"], "<redacted>");
    assert!(!equipment_text.contains("48.137"), "{equipment_text}");
    assert!(!equipment_text.contains("11.575"), "{equipment_text}");
    let log = entry(&mut zip, &format!("logs/{LOG_FILE}"));
    assert!(log.contains("lat=<latitude> lon=<longitude>"), "{log}");
    assert!(log.contains("observer=<observer>"), "{log}");
    assert!(!log.contains("Stargazer"), "{log}");

    // includeLocation and includeSiteNames keep the precision and the names
    let mut zip = rig
        .bundle(json!({"includeLocation": true, "includeSiteNames": true}))
        .await;
    let profile: Value = serde_json::from_str(&entry(&mut zip, "profiles/active.json")).unwrap();
    let site = &profile["settings"]["site"];
    assert_eq!(site["latitudeDeg"], json!(LATITUDE));
    assert_eq!(site["longitudeDeg"], json!(LONGITUDE));
    assert_eq!(site["observer"], OBSERVER);
    assert_eq!(site["observatory"], OBSERVATORY);
    let equipment: Value = serde_json::from_str(&entry(&mut zip, "equipment.json")).unwrap();
    assert_eq!(
        property(&equipment, "GEOGRAPHIC_COORD/LAT")["value"],
        json!(LATITUDE)
    );
    assert_eq!(property(&equipment, "AUTH/PASSWORD")["value"], "<redacted>");
    let log = entry(&mut zip, &format!("logs/{LOG_FILE}"));
    assert!(log.contains("lat=48.13715 lon=11.57538"), "{log}");
    assert!(log.contains(OBSERVER), "{log}");

    // the preview does not read device properties
    let response = rig
        .request(Method::GET, "/system/diagnostics/preview", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    shutdown(&rig.core, std::time::Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn incident_archives_can_be_included() {
    let rig = Rig::new().await;
    let mut zip = rig.bundle(json!({"includeIncidents": true})).await;
    serde_json::from_str::<Value>(&entry(&mut zip, "incidents/list.json")).unwrap();
    let readme = entry(&mut zip, "README.txt");
    assert!(readme.contains("includeIncidents=true"), "{readme}");
    shutdown(&rig.core, std::time::Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_bundle_at_a_time() {
    let rig = Rig::new().await;
    let guard = BuildGuard::try_acquire(&rig.core.paths().data).unwrap();
    let response = rig
        .request(Method::POST, "/system/diagnostics", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let problem: Value = serde_json::from_slice(&bytes(response).await).unwrap();
    assert_eq!(problem["code"], "resource-busy", "{problem}");
    // the preview is not blocked
    let response = rig
        .request(Method::GET, "/system/diagnostics/preview", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    drop(guard);
    rig.bundle(json!({})).await;
    // the finished download released the builder
    rig.bundle(json!({})).await;
    shutdown(&rig.core, std::time::Duration::from_secs(5)).await;
}
