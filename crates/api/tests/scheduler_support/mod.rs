// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared isolated scheduler router and manual observing clock.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    tokens::TokenStore,
};
use ferrosky_core::clock::ManualClock;
use ferrosky_profile::settings::FilterSettings;
use ferrosky_proto::Scope;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;

use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub struct Rig {
    _root: tempfile::TempDir,
    pub core: CoreHandle,
    clock: Arc<ManualClock>,
    app: Router,
    pub admin: String,
}

impl Rig {
    pub async fn new() -> Self {
        Self::with_config(|_| {}).await
    }

    /// Like [`Rig::new`], after `adjust` changed the daemon configuration.
    pub async fn with_config(adjust: impl FnOnce(&mut DaemonConfig)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("s1-sched-api");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.sim =
            Some(json!({"camera":{"width":128,"height":96},"mount":{"slewRateDegS":45.0}}));
        config.ascom.enabled = false;
        config.security.trust_loopback = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        adjust(&mut config);
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "s1-sched-api".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let clock = Arc::new(ManualClock::new("2027-03-20T22:00:00Z".parse().unwrap()));
        options.clock = clock.clone();
        let core = Core::start(options).await.unwrap();
        let id = core.profiles().active().id;
        core.profiles()
            .update_settings(id, |settings| {
                settings.scheduler.exposure_throttle_percent = 100;
                settings.filters = vec![FilterSettings {
                    id: Uuid::now_v7(),
                    name: "L".into(),
                    slot: 0,
                    focus_offset_steps: 0,
                    autofocus: None,
                }];
            })
            .unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            clock,
            app,
            admin: format!("Bearer {}", admin.unwrap()),
        }
    }

    pub fn token(&self, name: &str, scope: Scope) -> String {
        format!(
            "Bearer {}",
            self.core.tokens().create(name, scope, None).unwrap()
        )
    }

    pub async fn full(
        &self,
        method: Method,
        path: &str,
        auth: &str,
        if_match: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        self.clock.advance(std::time::Duration::from_millis(1));
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, auth)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        if let Some(tag) = if_match {
            request = request.header(header::IF_MATCH, tag);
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
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, headers, value)
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, _, value) = self.full(method, path, &self.admin, None, body).await;
        (status, value)
    }
}

pub fn project(name: &str) -> Value {
    json!({
        "name": name,
        "constraints": {"useHorizon": false},
        "targets": [{
            "name": name,
            "coordinates": {"raDeg": 148.888, "decDeg": 69.065},
            "goals": [{"filter": "L", "exposureS": 120.0, "wanted": 10}]
        }]
    })
}
