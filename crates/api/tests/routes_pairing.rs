// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The one-time pairing flow through the public and authenticated router paths.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use ferrosky_app::config::{DaemonConfig, SecurityConfig};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, logging, paths::Roots, shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_proto::{PairedClientDto, PairingCodeDto, Scope};
use http_body_util::BodyExt as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const CODE_PATH: &str = "/system/pairing/code";
const REDEEM_PATH: &str = "/system/pairing/redeem";
const ALLOWED: [u8; 4] = [192, 0, 2, 55];
const DENIED: [u8; 4] = [198, 51, 100, 55];

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    router: Router,
    admin: String,
}

impl Rig {
    async fn new(read_only: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("pairing-test");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            security: SecurityConfig {
                allow_from: vec![
                    "192.0.2.0/24".parse().unwrap(),
                    "192.168.7.0/24".parse().unwrap(),
                ],
                trust_loopback: false,
                read_only,
                ..SecurityConfig::default()
            },
            ..DaemonConfig::default()
        };
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let core = Core::start(CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "pairing-test".into(),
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
            admin: admin.unwrap(),
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        token: Option<&str>,
        peer: [u8; 4],
    ) -> Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from((peer, 42001))));
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = if let Some(json) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(json.to_string())
        } else {
            Body::empty()
        };
        self.router
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, body: Value, token: Option<&str>, peer: [u8; 4]) -> Response {
        self.request(Method::POST, path, Some(body), token, peer)
            .await
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> T {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn pairing_respects_admin_network_and_control_scope() {
    let rig = Rig::new(false).await;
    let response = rig.post(CODE_PATH, json!({}), None, ALLOWED).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = rig
        .request(Method::POST, CODE_PATH, None, Some(&rig.admin), ALLOWED)
        .await;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let code: PairingCodeDto = decode(
        rig.post(CODE_PATH, json!({}), Some(&rig.admin), ALLOWED)
            .await,
    )
    .await;

    let claim = json!({"code": code.code, "clientName": "Pi operator"});
    let response = rig.post(REDEEM_PATH, claim.clone(), None, DENIED).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = rig
        .post(
            REDEEM_PATH,
            json!({"code": code.code, "clientName": ""}),
            None,
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let credential: PairedClientDto =
        decode(rig.post(REDEEM_PATH, claim.clone(), None, ALLOWED).await).await;
    assert_eq!(credential.scope, Scope::Control);
    let response = rig.post(REDEEM_PATH, claim, None, ALLOWED).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = rig
        .request(
            Method::GET,
            "/system/info",
            None,
            Some(&credential.token),
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = rig
        .post(CODE_PATH, json!({}), Some(&credential.token), ALLOWED)
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn public_pairing_gate_cannot_bypass_read_only() {
    let rig = Rig::new(true).await;
    let code = rig
        .core
        .tokens()
        .issue_pairing_code(&ferrosky_app::tokens::PairingIdentity {
            instance_id: rig.core.instance().id,
            tls_fingerprint: None,
        })
        .unwrap();
    let response = rig
        .post(
            REDEEM_PATH,
            json!({"code": code.code, "clientName": "Remote GUI"}),
            None,
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn codes_are_bound_failures_are_limited_and_paired_tokens_revoke_themselves() {
    let rig = Rig::new(false).await;
    let health = rig
        .request(Method::GET, "/system/health", None, None, ALLOWED)
        .await;
    assert_eq!(health.status(), StatusCode::OK);
    let bytes = health.into_body().collect().await.unwrap().to_bytes();
    let health: Value = serde_json::from_slice(&bytes).unwrap();
    let instance_id = rig.core.instance().id;
    assert_eq!(health["instanceId"], json!(instance_id));

    let code: PairingCodeDto = decode(
        rig.post(CODE_PATH, json!({}), Some(&rig.admin), ALLOWED)
            .await,
    )
    .await;
    assert_eq!(code.instance_id, instance_id);
    assert!(code.tls_fingerprint.is_none());
    let typed = ferrosky_proto::pairing::PairingInput::parse(&code.code).unwrap();
    assert_eq!(typed.verify(Some(instance_id), None), Ok(()));
    assert!(typed.verify(Some(Uuid::now_v7()), None).is_err());
    let linked = ferrosky_proto::pairing::PairingInput::parse(&code.link).unwrap();
    assert_eq!(linked.instance_id, Some(instance_id));

    let attacker = [192, 0, 2, 66];
    for _ in 0..ferrosky_app::tokens::MAX_FAILURES {
        let response = rig
            .post(
                REDEEM_PATH,
                json!({"code": "2222-3333-4444-5555", "clientName": "guess"}),
                None,
                attacker,
            )
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let claim = json!({"code": code.code, "clientName": "Pi operator"});
    let response = rig.post(REDEEM_PATH, claim.clone(), None, attacker).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.headers().contains_key(header::RETRY_AFTER));

    let credential: PairedClientDto =
        decode(rig.post(REDEEM_PATH, claim, None, ALLOWED).await).await;
    let response = rig
        .request(
            Method::DELETE,
            "/system/pairing/token",
            None,
            Some(&rig.admin),
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = rig
        .request(
            Method::DELETE,
            "/system/pairing/token",
            None,
            Some(&credential.token),
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = rig
        .request(
            Method::GET,
            "/system/info",
            None,
            Some(&credential.token),
            ALLOWED,
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn an_admin_lists_creates_and_revokes_scoped_tokens() {
    let rig = Rig::new(false).await;
    let admin = Some(rig.admin.as_str());
    let body = |name: &str, scope: &str| json!({"name": name, "scope": scope, "expiresInDays": 30});
    let created: PairedClientDto = decode(
        rig.post("/system/tokens", body("phone 1", "read"), admin, ALLOWED)
            .await,
    )
    .await;
    assert_eq!(created.scope, Scope::Read);
    assert!(created.expires_at.is_some());
    let reader = Some(created.token.as_str());

    // The new token works within its scope only.
    for (path, status) in [
        ("/devices", StatusCode::OK),
        ("/system/tokens", StatusCode::FORBIDDEN),
    ] {
        let response = rig.request(Method::GET, path, None, reader, ALLOWED).await;
        assert_eq!(response.status(), status, "{path}");
    }
    for (request, status) in [
        (body("phone 1", "read"), StatusCode::CONFLICT),
        (body(" ", "read"), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({"name": "x", "scope": "read", "expiresInDays": 0}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = rig.post("/system/tokens", request, admin, ALLOWED).await;
        assert_eq!(response.status(), status);
    }
    let list = rig
        .request(Method::GET, "/system/tokens", None, admin, ALLOWED)
        .await;
    let bytes = list.into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&bytes).contains(&created.token));
    let list: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list.len(), 2);

    let revoke = async |name: &str| {
        rig.request(
            Method::DELETE,
            &format!("/system/tokens/{name}"),
            None,
            admin,
            ALLOWED,
        )
        .await
        .status()
    };
    assert_eq!(revoke("phone%201").await, StatusCode::NO_CONTENT);
    assert_eq!(revoke("phone%201").await, StatusCode::NOT_FOUND);
    let response = rig
        .request(Method::GET, "/devices", None, reader, ALLOWED)
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // The daemon stays administrable.
    assert_eq!(revoke("admin").await, StatusCode::CONFLICT);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn the_first_device_sets_the_password_and_others_sign_in_with_it() {
    const STATUS: &str = "/system/access";
    const SETUP: &str = "/system/access/setup";
    const LOGIN: &str = "/system/access/login";
    let home = [192, 168, 7, 20];
    let rig = Rig::new(false).await;
    let status = async |rig: &Rig, peer| {
        let response = rig.request(Method::GET, STATUS, None, None, peer).await;
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    assert_eq!(
        status(&rig, home).await,
        json!({"passwordSet": false, "setupOpen": true})
    );
    let claim = |password: &str| json!({"password": password, "clientName": "iPhone"});

    let response = rig.post(LOGIN, claim("sternklar"), None, home).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = rig.post(SETUP, claim("kurz"), None, home).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let first: PairedClientDto =
        decode(rig.post(SETUP, claim("sternklar"), None, home).await).await;
    assert_eq!(first.scope, Scope::Admin);
    assert_eq!(
        status(&rig, home).await,
        json!({"passwordSet": true, "setupOpen": false})
    );
    for (path, password) in [(SETUP, "wolkenlos"), (LOGIN, "wolkenlos")] {
        let response = rig.post(path, claim(password), None, home).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }

    let second: PairedClientDto =
        decode(rig.post(LOGIN, claim("sternklar"), None, home).await).await;
    let put = async |password: &str, token: Option<&str>| {
        let body = Some(json!({"password": password}));
        rig.request(Method::PUT, "/system/access/password", body, token, home)
            .await
            .status()
    };
    assert_eq!(put("wolkenlos", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        put("wolkenlos", Some(&second.token)).await,
        StatusCode::NO_CONTENT
    );
    let response = rig.post(LOGIN, claim("wolkenlos"), None, home).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Signing out needs no admin help.
    let response = rig
        .request(
            Method::DELETE,
            "/system/pairing/token",
            None,
            Some(&second.token),
            home,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn the_setup_stays_closed_for_public_addresses_and_read_only_daemons() {
    let claim = json!({"password": "sternklar", "clientName": "iPhone"});
    for read_only in [false, true] {
        let rig = Rig::new(read_only).await;
        // 192.0.2.0/24 is not a private network.
        let response = rig
            .post("/system/access/setup", claim.clone(), None, ALLOWED)
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        shutdown(&rig.core, Duration::from_secs(3)).await;
    }
}
