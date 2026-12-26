// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI settings through the in-process router, with no external server.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::clock::SystemClock;
use ferrosky_profile::ProfileStore;
use ferrosky_proto::{IndiServerDto, IndiServerMode, Uuid};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

async fn request(router: &Router, method: Method, path: &str, body: Option<Value>) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
    let body = body.map_or_else(Body::empty, |value| {
        request.headers_mut().unwrap().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        Body::from(value.to_string())
    });
    router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn status(response: Response) -> IndiServerDto {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    assert_eq!(
        parts.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn server_settings_follow_the_active_profile() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Roots::under(dir.path()).paths("indi-api");
    paths.ensure_dirs().unwrap();
    let profile_dir = paths.profiles.clone();
    let config = DaemonConfig::default();
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let core = Core::start(CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "indi-api".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    ))
    .await
    .unwrap();
    let initial_profile = core.profiles().active().id;
    let router = ferrosky_api::router(core.clone());

    let initial = status(request(&router, Method::GET, "/indi/server", None).await).await;
    assert!(initial.configured.is_none());
    assert!(!initial.running);
    assert_eq!(initial.managed_supported, cfg!(target_os = "linux"));
    let unconfigured = request(&router, Method::POST, "/indi/server/start", None).await;
    assert_eq!(unconfigured.status(), StatusCode::BAD_REQUEST);

    let bad = request(
        &router,
        Method::PUT,
        "/indi/server",
        Some(json!({
            "mode": "managed", "host": "127.0.0.1", "port": 7624, "drivers": ["/usr/bin/sh"]
        })),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let selected = status(
        request(
            &router,
            Method::PUT,
            "/indi/server",
            Some(json!({
                "mode": "remote", "host": "observatory.local", "port": 17624
            })),
        )
        .await,
    )
    .await;
    let configured = selected.configured.as_ref().unwrap();
    assert_eq!(configured.host, "observatory.local");
    assert_eq!(configured.mode, IndiServerMode::Remote);
    assert_eq!(configured.port, 17624);
    assert!(!selected.running);

    let other = core.profiles().create("Another rig", None).unwrap();
    for (id, expected) in [(other.id, None), (initial_profile, selected.configured)] {
        let switched = request(
            &router,
            Method::PUT,
            "/profiles/active",
            Some(json!({ "id": id })),
        )
        .await;
        assert_eq!(switched.status(), StatusCode::OK);
        let current = status(request(&router, Method::GET, "/indi/server", None).await).await;
        assert_eq!(current.configured, expected);
    }

    let stopped = status(request(&router, Method::POST, "/indi/server/stop", None).await).await;
    assert!(stopped.configured.is_some());
    assert!(!stopped.running);
    assert!(stopped.active.is_none());
    let drivers = request(&router, Method::GET, "/indi/drivers", None).await;
    assert_eq!(drivers.status(), StatusCode::OK);
    shutdown(&core, Duration::from_secs(5)).await;
    let reopened = ProfileStore::open(&profile_dir, Arc::new(SystemClock)).unwrap();
    assert_eq!(reopened.active().id, initial_profile);
    let saved = reopened.active().settings.indi_server.clone().unwrap();
    assert_eq!(saved.host, "observatory.local");
    assert_eq!(saved.port, 17624);
}
