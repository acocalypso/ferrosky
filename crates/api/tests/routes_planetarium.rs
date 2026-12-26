// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/planetarium/target`, `/planetarium/site` and `POST /site/sync` with source `planetarium`
//! over an in-process router, a catalogue pack with M42 and fake planetarium servers on
//! `127.0.0.1:0` that replay recorded answers.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    tokens::TokenStore,
};
use ferrosky_catalog::{PackManifest, build_pack};
use ferrosky_profile::settings::PlanetariumKind;
use ferrosky_proto::Scope;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    _dir: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    admin: String,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("packs");
        std::fs::create_dir_all(&packs).unwrap();
        let source = dir.path().join("deep.json");
        std::fs::write(
            &source,
            json!({
                "meta": {"name": "Deep", "license": "CC-BY-SA-4.0", "attribution": "Test"},
                "objects": [
                    {"id": "M42", "name": "Orion Nebula", "aliases": ["NGC 1976"], "type": "Nebula",
                     "raDeg": 83.8221, "decDeg": -5.3911, "mag": 4.0, "major": 85.0},
                    {"id": "HIP 26220", "name": "Star near M42", "type": "Star",
                     "raDeg": 83.8210, "decDeg": -5.3911, "mag": 6.0},
                    {"id": "M31", "name": "Andromeda Galaxy", "type": "Galaxy",
                     "raDeg": 10.68, "decDeg": 41.27, "mag": 3.4, "major": 190.0}
                ]
            })
            .to_string(),
        )
        .unwrap();
        build_pack(
            &source,
            &packs.join("deep.fskpack"),
            &PackManifest {
                id: "deep".into(),
                ..PackManifest::default()
            },
        )
        .unwrap();
        let paths = Roots::under(dir.path()).paths("planetarium-routes");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig {
            catalog_dir: Some(packs),
            ..DaemonConfig::default()
        };
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.security.trust_loopback = false;
        config.paths.claim_runtime_dir = Some(dir.path().join("claims"));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "planetarium-routes".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _dir: dir,
            core,
            app,
            admin: format!("Bearer {}", admin.unwrap()),
        }
    }

    fn token(&self, name: &str, scope: Scope) -> String {
        format!(
            "Bearer {}",
            self.core.tokens().create(name, scope, None).unwrap()
        )
    }

    async fn full(
        &self,
        method: Method,
        path: &str,
        auth: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        if let Some(auth) = auth {
            request = request.header(header::AUTHORIZATION, auth);
        }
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
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.full(method, path, Some(&self.admin.clone()), body)
            .await
    }

    async fn finish(&self, job: &Value) -> Value {
        let id = job["id"].as_str().unwrap().to_owned();
        for _ in 0..400 {
            let (_, current) = self.call(Method::GET, &format!("/jobs/{id}"), None).await;
            if matches!(
                current["state"].as_str(),
                Some("succeeded" | "failed" | "cancelled")
            ) {
                return current;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("job did not finish");
    }

    /// Point the profile at fake programs.
    fn configure(&self, change: impl FnOnce(&mut ferrosky_profile::settings::PlanetariumSettings)) {
        let id = self.core.profiles().active().id;
        self.core
            .profiles()
            .update_settings(id, |settings| change(&mut settings.planetarium))
            .unwrap();
    }
}

/// How a fake planetarium answers.
enum Reply {
    Text(String),
    Http(u16, String),
    Silent,
}

/// A fake server; `handler` maps the question (HTTP: the request path) to the answer.
async fn fake(http: bool, handler: impl Fn(&str) -> Reply + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 2048];
                loop {
                    let Ok(n) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    received.extend_from_slice(&buffer[..n]);
                    if !http || received.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let question = String::from_utf8_lossy(&received).into_owned();
                let question = if http {
                    question
                        .lines()
                        .next()
                        .and_then(|line| line.split(' ').nth(1))
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    question
                };
                let (status, body) = match handler(&question) {
                    Reply::Silent => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    Reply::Text(body) => (200, body),
                    Reply::Http(status, body) => (status, body),
                };
                let answer = if http {
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    body
                };
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    port
}

/// A Stellarium with M42 selected, like the real plug-in answers.
async fn stellarium_with_m42(ocular: bool) -> u16 {
    fake(true, move |route| {
        let property = if ocular {
            r#"{"Oculars.enableCCD":{"value":true},"Oculars.selectedCCDRotationAngle":{"value":-246}}"#
        } else {
            r#"{"Oculars.enableCCD":{"value":false}}"#
        };
        if route.starts_with("/api/stelproperty/list") {
            Reply::Text(property.into())
        } else if route.starts_with("/api/objects/info") {
            Reply::Text(r#"{"found":true,"name":"M42","localized-name":"Orion Nebula","raJ2000":83.8221,"decJ2000":-5.3911}"#.into())
        } else if route == "/api/main/view" {
            Reply::Text(r#"{"j2000":"[0.1, 0.9, 0.1]"}"#.into())
        } else if route == "/api/main/status" {
            Reply::Text(r#"{"location":{"altitude":12,"latitude":33.0287,"longitude":-117.0846}}"#.into())
        } else {
            Reply::Http(404, String::new())
        }
    })
    .await
}

fn use_stellarium(rig: &Rig, port: u16, preferred: bool) {
    rig.configure(|p| {
        p.stellarium.host = "127.0.0.1".into();
        p.stellarium.port = port;
        if preferred {
            p.preferred = Some(PlanetariumKind::Stellarium);
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_capability_and_the_unconfigured_state() {
    let rig = Rig::new().await;
    let (status, _) = rig
        .full(Method::GET, "/planetarium/target", None, None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let read = rig.token("r", Scope::Read);
    let (status, problem) = rig
        .full(Method::GET, "/planetarium/target", Some(&read), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "planetarium-not-configured");
    let (status, problem) = rig
        .full(Method::GET, "/planetarium/site", Some(&read), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "planetarium-not-configured");
    let (status, _) = rig
        .full(
            Method::GET,
            "/planetarium/target?source=nonsense",
            Some(&read),
            None,
        )
        .await;
    assert!(status.is_client_error());
    let (_, caps) = rig.call(Method::GET, "/system/capabilities", None).await;
    assert_eq!(
        caps["planetariumSources"],
        json!(["stellarium", "cartesDuCiel", "theSkyX", "hnsky", "c2a"])
    );
    // Site sync needs a program too, and answers at once.
    let (status, problem) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "planetarium"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "planetarium-not-configured");
}

#[tokio::test(flavor = "multi_thread")]
async fn stellarium_set_to_m42_gives_the_catalogue_object() {
    let rig = Rig::new().await;
    use_stellarium(&rig, stellarium_with_m42(false).await, false);
    let (status, target) = rig
        .call(Method::GET, "/planetarium/target?source=stellarium", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{target}");
    assert_eq!(target["source"], "stellarium");
    assert_eq!(target["name"], "Orion Nebula");
    assert_eq!(target["coordinates"]["raDeg"], 83.8221);
    assert_eq!(target["coordinates"]["decDeg"], -5.3911);
    assert_eq!(target["coordinates"]["epoch"], "j2000");
    assert_eq!(target["canGetRotation"], true);
    assert!(target.get("rotationDeg").is_none());
    // The planetarium's own name picks M42 over the star that is nearer.
    assert_eq!(target["catalogObjectId"], "M42", "{target}");
    assert_eq!(target["catalogObjectName"], "Orion Nebula");
    assert!(target["catalogSeparationArcmin"].as_f64().unwrap() < 0.01);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preferred_program_is_used_and_the_rotation_is_reported() {
    let rig = Rig::new().await;
    use_stellarium(&rig, stellarium_with_m42(true).await, true);
    let (status, target) = rig.call(Method::GET, "/planetarium/target", None).await;
    assert_eq!(status, StatusCode::OK, "{target}");
    assert_eq!(target["rotationDeg"], 246.0);
    // With the ocular frame active Stellarium reports the view centre, which is nowhere near.
    assert!(target.get("catalogObjectId").is_none(), "{target}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_selection_a_silent_program_a_dead_port_and_garbage_have_their_reasons() {
    let rig = Rig::new().await;
    let nothing = fake(false, |_| Reply::Text("Failed!".into())).await;
    let silent = fake(false, |_| Reply::Silent).await;
    let garbage = fake(false, |_| Reply::Text("lorem;ipsum;dolor".into())).await;
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    rig.configure(|p| {
        for (endpoint, port) in [
            (&mut p.cartes_du_ciel, nothing),
            (&mut p.hnsky, silent),
            (&mut p.c2a, garbage),
            (&mut p.the_sky_x, dead),
        ] {
            endpoint.host = "127.0.0.1".into();
            endpoint.port = port;
        }
    });
    let started = std::time::Instant::now();
    let (nothing_call, silent_call, garbage_call, dead_call) = tokio::join!(
        rig.call(Method::GET, "/planetarium/target?source=cartesDuCiel", None),
        rig.call(Method::GET, "/planetarium/target?source=hnsky", None),
        rig.call(Method::GET, "/planetarium/target?source=c2a", None),
        rig.call(Method::GET, "/planetarium/site?source=theSkyX", None),
    );
    let (status, problem) = nothing_call;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "planetarium-no-selection");
    let (status, problem) = silent_call;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{problem}");
    assert_eq!(problem["reason"], "planetarium-timeout");
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(problem["reasonArgs"]["seconds"], "5");
    let (status, problem) = garbage_call;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{problem}");
    assert_eq!(problem["reason"], "planetarium-bad-answer");
    let (status, problem) = dead_call;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{problem}");
    assert_eq!(problem["reason"], "planetarium-unreachable");
    assert!(
        problem["reasonArgs"]["address"]
            .as_str()
            .unwrap()
            .starts_with("127.0.0.1:")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_planetarium_site_is_read_and_can_sync_the_site() {
    let rig = Rig::new().await;
    use_stellarium(&rig, stellarium_with_m42(false).await, false);
    let (status, site) = rig
        .call(Method::GET, "/planetarium/site?source=stellarium", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{site}");
    assert_eq!(site["source"], "stellarium");
    assert_eq!(site["latitudeDeg"], 33.0287);
    assert_eq!(site["longitudeDeg"], -117.0846);
    assert_eq!(site["elevationM"], 12.0);

    // The default site is far from San Diego: the move needs confirmation, like every source.
    let request = json!({"source": "planetarium", "planetarium": "stellarium"});
    let (status, job) = rig
        .call(Method::POST, "/site/sync", Some(request.clone()))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = rig.finish(&job).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(
        done["error"]["reason"], "site-far-move-unconfirmed",
        "{done}"
    );

    let mut confirmed = request;
    confirmed["confirm"] = json!(true);
    let (status, job) = rig.call(Method::POST, "/site/sync", Some(confirmed)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = rig.finish(&job).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["planetarium"], "stellarium");
    assert_eq!(done["result"]["latitudeDeg"], 33.0287);
    let (_, after) = rig.call(Method::GET, "/site", None).await;
    assert_eq!(after["latitudeDeg"], 33.0287);
    assert_eq!(after["longitudeDeg"], -117.0846);
    assert_eq!(after["elevationM"], 12.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_sync_from_a_dead_planetarium_fails_with_its_reason() {
    let rig = Rig::new().await;
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    use_stellarium(&rig, dead, true);
    let (status, job) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "planetarium"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = rig.finish(&job).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["reason"], "planetarium-unreachable", "{done}");
}
