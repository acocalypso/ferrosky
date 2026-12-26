// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Import of N.I.N.A. files: preview first, nothing replaced without permission.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    core: CoreHandle,
    app: Router,
    _dir: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Roots::under(dir.path()).paths("nina-import");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig::default();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let identity = InstanceIdentity {
            name: "nina-import".into(),
            id: Uuid::now_v7(),
            port: 0,
        };
        let opts = CoreOptions::new(config, paths, log, Arc::new(tokens), identity);
        let core = Core::start(opts).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            core,
            app,
            _dir: dir,
        }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41_000))));
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn import(&self, step: &str, name: &str, content: &str, overwrite: bool) -> Value {
        let body = json!({"fileName": name, "content": content, "overwrite": overwrite});
        let (status, value) = self
            .call(Method::POST, &format!("/import/nina/{step}"), Some(body))
            .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        value
    }
}

const PROFILE: &str = include_str!("../../nina-import/tests/fixtures/backyard.profile");

#[tokio::test]
async fn a_profile_file_gives_a_new_profile_with_its_trained_flats() {
    let rig = Rig::new().await;
    let active = rig.core.profiles().active().id;

    let preview = rig.import("preview", "a.profile", PROFILE, false).await;
    assert_eq!(preview["kind"], "profile");
    assert_eq!(preview["profileName"], "Backyard 533");
    assert_eq!(
        rig.core.profiles().list().len(),
        1,
        "a preview changes nothing"
    );

    let outcome = rig.import("apply", "a.profile", PROFILE, false).await;
    assert_eq!(outcome["added"], 1);
    let id: Uuid = serde_json::from_value(outcome["profileId"].clone()).unwrap();
    assert_eq!(rig.core.profiles().active().id, active);
    let created = rig.core.profiles().get(id).unwrap();
    assert_eq!(created.settings.filters.len(), 2);
    let flats = rig.core.flat_trained_exposures().await.unwrap();
    assert_eq!(flats[0].profile_id, Some(id));
    assert_eq!(flats[0].camera_id.as_deref(), Some("*"));

    // Again: another profile, never the first one over.
    let again = rig.import("apply", "a.profile", PROFILE, true).await;
    assert_eq!(again["profileName"], "Backyard 533 (2)");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn horizon_and_targets_are_not_replaced_without_permission() {
    let rig = Rig::new().await;
    let first = "0 10\n180 20\n";
    let second = "0 30\n180 40\n";
    assert_eq!(rig.import("apply", "a.hrz", first, false).await["added"], 2);
    let preview = rig.import("preview", "b.hrz", second, false).await;
    assert_eq!(preview["lines"][0]["status"], "replace");
    assert_eq!(rig.import("apply", "b.hrz", second, false).await["kept"], 1);
    let horizon = || rig.core.profiles().active().settings.site.horizon.clone();
    assert!((horizon()[0].altitude_deg - 10.0).abs() < 1e-9);
    assert_eq!(
        rig.import("apply", "b.hrz", second, true).await["replaced"],
        1
    );
    assert!((horizon()[0].altitude_deg - 30.0).abs() < 1e-9);

    let list = "name,ra,dec\nM 31,10.7,41.3\nm 31,1,1\n";
    let moved = "name,ra,dec\nM 31,11,42\n";
    let added = rig.import("apply", "a.csv", list, false).await;
    assert_eq!(
        (added["added"].clone(), added["kept"].clone()),
        (1.into(), 0.into())
    );
    let preview = rig.import("preview", "a.csv", moved, false).await;
    assert_eq!(preview["lines"][0]["status"], "keep");
    assert_eq!(rig.import("apply", "a.csv", moved, false).await["kept"], 1);
    let saved = || {
        rig.core
            .profiles()
            .active()
            .settings
            .target_favorites
            .clone()
    };
    assert!((saved()[0].ra_deg - 10.7).abs() < 1e-9);
    assert_eq!(
        rig.import("apply", "a.csv", moved, true).await["replaced"],
        1
    );
    assert_eq!(saved().len(), 1);
    assert!((saved()[0].ra_deg - 11.0).abs() < 1e-9);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn sequencer_xml_previews_a_sequence_and_bad_files_have_a_reason() {
    let rig = Rig::new().await;
    let set = include_str!("../../nina-import/tests/fixtures/targets.ninaTargetSet");
    let preview = rig.import("preview", "t.ninaTargetSet", set, false).await;
    assert_eq!(
        preview["sequence"]["document"]["format"],
        "ferrosky.sequence"
    );
    let (status, problem) = rig
        .call(
            Method::POST,
            "/import/nina/preview",
            Some(json!({"fileName": "a.txt", "content": "hello"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["reason"], "nina-import-unknown-format");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
