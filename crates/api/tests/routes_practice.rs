// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Practising with simulated devices, switched on and off by a client.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

/// A daemon without simulated devices of its own, on the data of the one before it.
async fn start(root: &Path) -> (CoreHandle, String) {
    let paths = Roots::under(root).paths("routes-practice");
    paths.ensure_dirs().unwrap();
    let mut config = DaemonConfig::default();
    config.api.mdns.enabled = false;
    config.ascom.enabled = false;
    config.security.trust_loopback = false;
    config.paths.claim_runtime_dir = Some(root.join("claims"));
    let log = logging::init(&paths, &config.log, false);
    let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
    let identity = InstanceIdentity {
        name: "routes-practice".into(),
        id: Uuid::now_v7(),
        port: 0,
    };
    let options = CoreOptions::new(config, paths, log, Arc::new(tokens), identity);
    (
        Core::start(options).await.unwrap(),
        admin.unwrap_or_default(),
    )
}

async fn call(
    core: &CoreHandle,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))))
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = ferrosky_api::router(core.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn simulated(core: &CoreHandle) -> bool {
    core.equipment()
        .available(DeviceKind::Camera)
        .iter()
        .any(|device| device.backend == "sim")
}

#[tokio::test(flavor = "multi_thread")]
async fn simulated_devices_come_and_go_without_a_change_to_a_file() {
    let root = tempfile::tempdir().unwrap();
    let (core, token) = start(root.path()).await;
    let caps = |core: CoreHandle, token: String| async move {
        let (status, caps) = call(&core, &token, Method::GET, "/system/capabilities", None).await;
        assert_eq!(status, StatusCode::OK);
        (caps["practice"].clone(), caps["simulatorEnabled"].clone())
    };
    assert_eq!(
        caps(core.clone(), token.clone()).await,
        (json!(false), json!(false))
    );
    let on = Some(json!({"enabled": true}));
    let (status, _) = call(&core, "wrong", Method::PUT, "/system/practice", on.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(&core, &token, Method::PUT, "/system/practice", on).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    shutdown(&core, Duration::from_secs(3)).await;

    let (core, _) = start(root.path()).await;
    assert_eq!(
        caps(core.clone(), token.clone()).await,
        (json!(true), json!(true))
    );
    core.equipment().rescan(DeviceKind::Camera).await.unwrap();
    assert!(simulated(&core));
    let job = core.connect_job(DeviceKind::Camera, None).unwrap();
    let done = core.jobs().wait(job.id, Duration::from_secs(20)).await;
    assert!(
        core.equipment().camera().unwrap().is_connected(),
        "{done:?}"
    );
    let off = Some(json!({"enabled": false}));
    let (status, body) = call(&core, &token, Method::PUT, "/system/practice", off).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    shutdown(&core, Duration::from_secs(3)).await;

    // Off again: nothing of it stays in the profile, also not after another start.
    for _ in 0..2 {
        let (core, _) = start(root.path()).await;
        assert_eq!(
            caps(core.clone(), token.clone()).await,
            (json!(false), json!(false))
        );
        assert!(!simulated(&core));
        let devices = &core.profiles().active().settings.devices;
        assert_eq!(devices.get(DeviceKind::Camera).device_id, None);
        shutdown(&core, Duration::from_secs(3)).await;
    }
}
