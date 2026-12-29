// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Foundation tests: problems, extractors, auth, CORS, contracts and WebSocket sessions.

#![allow(clippy::result_large_err)]

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use ferrosky_api::auth::{
    AuthConfig, Principal, Scope, TokenInfo, TokenVerifier, auth_layer, cors_layer, require,
};
use ferrosky_api::docs::{asyncapi, check_routes, openapi, openapi_with};
use ferrosky_api::extract::{IfMatch, Json, MergePatch, PreferWait};
use ferrosky_api::problem::{ApiProblem, ApiResult, from_kind};
use ferrosky_api::route;
use ferrosky_api::server::{ApiStack, RouteTable, assemble, job_reply};
use ferrosky_api::ws::{
    EventSource, ReplayGap, SessionConfig, TopicFilter, WsCommandHandler, ws_route_with,
};
use ferrosky_core::error::ErrorKind;
use ferrosky_proto::{
    ClientCommand, EventFrame, InstanceInfo, InstanceRole, Job, JobProgress, JobState, Problem,
    ProblemCode, Timestamp,
};
use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use tower::ServiceExt;
use uuid::Uuid;

// ---------------------------------------------------------------- HTTP harness

struct Tokens;
impl TokenVerifier for Tokens {
    fn verify(&self, token: &str) -> Option<TokenInfo> {
        match token {
            "rtoken" => Some(TokenInfo {
                name: "reader".into(),
                scope: Scope::Read,
            }),
            "ctoken" => Some(TokenInfo {
                name: "controller".into(),
                scope: Scope::Control,
            }),
            _ => None,
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Body1 {
    exposure_s: f64,
}

#[utoipa::path(get, path = "/read", operation_id = "readThing",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "ok", body = Job),
              (status = 401, description = "no", body = Problem, content_type = "application/problem+json")))]
async fn read_h() -> Json<Value> {
    Json(json!({"ok": true}))
}

#[utoipa::path(post, path = "/ctl", operation_id = "ctlThing",
    security(("bearer" = ["control"])),
    responses((status = 202, description = "ok", body = Job),
              (status = 409, description = "busy", body = Problem, content_type = "application/problem+json")))]
async fn ctl_h(wait: PreferWait) -> Response {
    job_reply(&sample_job(JobState::Succeeded), &wait)
}

#[utoipa::path(get, path = "/system/health", operation_id = "health", security(()),
    responses((status = 200, description = "ok"),
              (status = 503, description = "down", body = Problem, content_type = "application/problem+json")))]
async fn health_h() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn echo_h(Json(b): Json<Body1>) -> Json<Body1> {
    Json(b)
}
async fn patch_h(m: IfMatch, MergePatch(v): MergePatch) -> ApiResult<Json<Value>> {
    m.check("v1")?;
    Ok(Json(v))
}
async fn busy_h() -> ApiResult<Json<Value>> {
    Err(from_kind(ErrorKind::Busy, "camera is used").with("blockingJobId", "abc"))
}
async fn admin_h(p: Principal) -> ApiResult<Json<Value>> {
    require(Scope::Admin)(&p)?;
    Ok(Json(json!({})))
}

fn sample_job(state: JobState) -> Job {
    Job {
        id: Uuid::nil(),
        kind: "camera.capture".into(),
        state,
        progress: JobProgress::default(),
        resources: vec!["camera".into()],
        created_at: Timestamp::now(),
        started_at: None,
        finished_at: None,
        result: None,
        error: None,
    }
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(read_h, ctl_h, health_h))]
struct TestPaths;

fn table() -> RouteTable {
    let t = RouteTable::new();
    let t = route!(t, GET "/read" => read_h, Scope::Read);
    let t = route!(t, POST "/ctl" => ctl_h, Scope::Control);
    let t = route!(t, POST "/echo" => echo_h, Scope::Control);
    let t = route!(t, PATCH "/patch" => patch_h, Scope::Admin);
    let t = route!(t, POST "/busy" => busy_h, Scope::Control);
    let t = route!(t, GET "/admin" => admin_h, Scope::Read);
    ferrosky_api::route_public!(t, GET "/system/health" => health_h)
}

fn app(auth: AuthConfig, cors: Vec<String>) -> Router {
    let (router, _) = table().into_parts();
    let src = Arc::new(FakeSource::new(0));
    assemble(
        router,
        openapi_with([<TestPaths as utoipa::OpenApi>::openapi()]),
        ws_route_with(src, Arc::new(NoCommands), SessionConfig::default()),
        ApiStack {
            auth,
            verifier: Arc::new(Tokens),
            cors_origins: cors,
        },
    )
}

fn lan_auth() -> AuthConfig {
    AuthConfig {
        trust_loopback: true,
        allow_from: vec![],
        read_only: false,
        trusted_origins: vec![],
    }
}

fn req(method: Method, uri: &str, peer: &str) -> axum::http::request::Builder {
    let _ = peer;
    Request::builder().method(method).uri(uri)
}

async fn send(
    app: &Router,
    mut r: Request<Body>,
    peer: &str,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let addr: SocketAddr = format!("{peer}:50000").parse().unwrap();
    r.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.clone().oneshot(r).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (parts.status, parts.headers, v)
}

fn ct(h: &axum::http::HeaderMap) -> String {
    h.get(header::CONTENT_TYPE)
        .map_or_else(String::new, |v| v.to_str().unwrap().to_owned())
}

// ---------------------------------------------------------------- problems

#[tokio::test]
async fn problem_rendering_and_request_id() {
    let app = app(lan_auth(), vec![]);
    let r = req(Method::POST, "/api/v1/busy", "127.0.0.1")
        .header("x-request-id", "req-42")
        .body(Body::empty())
        .unwrap();
    let (status, h, v) = send(&app, r, "127.0.0.1").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(ct(&h), "application/problem+json");
    assert_eq!(h["x-request-id"], "req-42");
    assert_eq!(v["code"], "resource-busy");
    assert_eq!(v["status"], 409);
    assert_eq!(v["type"], "https://ferrosky.org/problems/resource-busy");
    assert_eq!(v["blockingJobId"], "abc");
    assert_eq!(v["instance"], "urn:request:req-42");
    // generated request id when the client sends none
    let r = req(Method::POST, "/api/v1/busy", "127.0.0.1")
        .body(Body::empty())
        .unwrap();
    let (_, h, v) = send(&app, r, "127.0.0.1").await;
    let id = h["x-request-id"].to_str().unwrap().to_owned();
    assert!(Uuid::parse_str(&id).is_ok());
    assert_eq!(v["instance"], format!("urn:request:{id}"));
}

#[tokio::test]
async fn unknown_route_and_method_are_problems() {
    let app = app(lan_auth(), vec![]);
    let r = req(Method::GET, "/api/v1/nope", "127.0.0.1")
        .body(Body::empty())
        .unwrap();
    let (s, h, v) = send(&app, r, "127.0.0.1").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(ct(&h), "application/problem+json");
    assert_eq!(v["code"], "not-found");
    let r = req(Method::DELETE, "/api/v1/read", "127.0.0.1")
        .body(Body::empty())
        .unwrap();
    let (s, h, v) = send(&app, r, "127.0.0.1").await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(ct(&h), "application/problem+json");
    assert_eq!(v["code"], "method-not-allowed");
}

#[test]
fn api_problem_builder() {
    let p = ApiProblem::new(ProblemCode::ValidationFailed, "bad").with("errors", json!([1]));
    assert_eq!(p.0.status, 422);
    assert_eq!(p.0.extensions["errors"], json!([1]));
}

// ---------------------------------------------------------------- extractors

#[tokio::test]
async fn json_rejections_are_problems() {
    let app = app(lan_auth(), vec![]);
    let post = |ctype: Option<&str>, body: &str| {
        let mut b = req(Method::POST, "/api/v1/echo", "127.0.0.1");
        if let Some(c) = ctype {
            b = b.header(header::CONTENT_TYPE, c);
        }
        b.body(Body::from(body.to_owned())).unwrap()
    };
    let (s, h, v) = send(
        &app,
        post(Some("application/json"), "{\"exposureS\": 1.5}"),
        "127.0.0.1",
    )
    .await;
    assert_eq!(
        (s, ct(&h).as_str(), v["exposureS"].as_f64()),
        (StatusCode::OK, "application/json", Some(1.5))
    );

    let (s, h, v) = send(
        &app,
        post(Some("application/json"), "{not json"),
        "127.0.0.1",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(ct(&h), "application/problem+json");
    assert_eq!(v["code"], "bad-request");

    let (s, _, v) = send(
        &app,
        post(Some("application/json"), "{\"exposureS\": \"x\"}"),
        "127.0.0.1",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid-argument");
    assert_eq!(v["errors"][0]["pointer"], "/exposureS");
    assert_eq!(v["errors"][0]["reason"], "value-invalid");

    let (s, _, v) = send(
        &app,
        post(Some("application/json"), "{\"exposureS\": 1} x"),
        "127.0.0.1",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "bad-request");

    let (s, h, v) = send(&app, post(Some("text/plain"), "hi"), "127.0.0.1").await;
    assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(ct(&h), "application/problem+json");
    assert_eq!(v["code"], "unsupported-media-type");
    let (s, _, _) = send(&app, post(None, "{}"), "127.0.0.1").await;
    assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn merge_patch_and_if_match() {
    let app = app(lan_auth(), vec![]);
    let patch = |ctype: &str, im: Option<&str>| {
        let mut b =
            req(Method::PATCH, "/api/v1/patch", "127.0.0.1").header(header::CONTENT_TYPE, ctype);
        if let Some(i) = im {
            b = b.header(header::IF_MATCH, i);
        }
        b.body(Body::from("{\"a\":1}")).unwrap()
    };
    let (s, _, v) = send(
        &app,
        patch("application/merge-patch+json", Some("\"v1\"")),
        "127.0.0.1",
    )
    .await;
    assert_eq!((s, v["a"].as_i64()), (StatusCode::OK, Some(1)));
    let (s, _, v) = send(
        &app,
        patch("application/merge-patch+json", None),
        "127.0.0.1",
    )
    .await;
    assert_eq!((s, v["a"].as_i64()), (StatusCode::OK, Some(1)));
    let (s, _, v) = send(
        &app,
        patch("application/merge-patch+json", Some("\"stale\"")),
        "127.0.0.1",
    )
    .await;
    assert_eq!(s, StatusCode::PRECONDITION_FAILED);
    assert_eq!(v["code"], "precondition-failed");
    let (s, _, _) = send(&app, patch("application/json", None), "127.0.0.1").await;
    assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn prefer_wait_controls_job_reply() {
    let app = app(lan_auth(), vec![]);
    let call = |prefer: Option<&str>| {
        let mut b = req(Method::POST, "/api/v1/ctl", "127.0.0.1");
        if let Some(p) = prefer {
            b = b.header("prefer", p);
        }
        b.body(Body::empty()).unwrap()
    };
    let (s, h, v) = send(&app, call(Some("wait=30")), "127.0.0.1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["preference-applied"], "wait=30");
    assert_eq!(v["state"], "succeeded");
    let (s, h, _) = send(&app, call(Some("wait=500")), "127.0.0.1").await;
    assert_eq!(
        (s, h["preference-applied"].to_str().unwrap()),
        (StatusCode::OK, "wait=60")
    );
    let (s, h, _) = send(&app, call(None), "127.0.0.1").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(
        h[header::LOCATION],
        format!("/api/v1/jobs/{}", Uuid::nil()).as_str()
    );
    let (s, _, v) = send(&app, call(Some("wait=zz")), "127.0.0.1").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid-argument");
}

// ---------------------------------------------------------------- auth

#[tokio::test]
async fn auth_rules() {
    let app = app(lan_auth(), vec![]);
    let get = |uri: &str, tok: Option<&str>| {
        let mut b = req(Method::GET, uri, "");
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        b.body(Body::empty()).unwrap()
    };
    // loopback trusted
    let (s, _, _) = send(&app, get("/api/v1/read", None), "127.0.0.1").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = send(&app, get("/api/v1/admin", None), "127.0.0.1").await;
    assert_eq!(s, StatusCode::OK);
    // non-loopback without token
    let (s, h, v) = send(&app, get("/api/v1/read", None), "192.168.1.9").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(h[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(v["code"], "unauthenticated");
    // invalid token
    let (s, _, _) = send(&app, get("/api/v1/read", Some("bogus")), "192.168.1.9").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // read token ok on read route
    let (s, _, _) = send(&app, get("/api/v1/read", Some("rtoken")), "192.168.1.9").await;
    assert_eq!(s, StatusCode::OK);
    // read token on control route -> 403 naming the scope
    let post = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ctl")
        .header(header::AUTHORIZATION, "Bearer rtoken")
        .body(Body::empty())
        .unwrap();
    let (s, _, v) = send(&app, post, "192.168.1.9").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(v["code"], "forbidden");
    assert_eq!(v["requiredScope"], "control");
    // control token on control route
    let post = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ctl")
        .header(header::AUTHORIZATION, "Bearer ctoken")
        .body(Body::empty())
        .unwrap();
    let (s, _, _) = send(&app, post, "192.168.1.9").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    // handler-level require()
    let (s, _, v) = send(&app, get("/api/v1/admin", Some("ctoken")), "192.168.1.9").await;
    assert_eq!(
        (s, v["requiredScope"].as_str()),
        (StatusCode::FORBIDDEN, Some("admin"))
    );
    // health and docs are public
    let (s, _, _) = send(&app, get("/api/v1/system/health", None), "192.168.1.9").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = send(&app, get("/api/v1/openapi.json", None), "192.168.1.9").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn allow_from_and_read_only() {
    let cfg = AuthConfig {
        trust_loopback: true,
        allow_from: vec!["192.168.1.0/24".parse().unwrap()],
        read_only: false,
        trusted_origins: vec![],
    };
    let app = app(cfg, vec![]);
    let get = |tok: &str| {
        Request::builder()
            .uri("/api/v1/read")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .body(Body::empty())
            .unwrap()
    };
    let (s, _, v) = send(&app, get("rtoken"), "10.0.0.5").await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );
    let (s, _, _) = send(&app, get("rtoken"), "192.168.1.77").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = send(&app, get("rtoken"), "127.0.0.1").await;
    assert_eq!(s, StatusCode::OK);

    let ro = AuthConfig {
        trust_loopback: true,
        allow_from: vec![],
        read_only: true,
        trusted_origins: vec![],
    };
    let app = self::app(ro, vec![]);
    let post = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/ctl")
        .body(Body::empty())
        .unwrap();
    let (s, _, v) = send(&app, post, "127.0.0.1").await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );
    let get = Request::builder()
        .uri("/api/v1/read")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, get, "127.0.0.1").await.0, StatusCode::OK);
}

/// Web pages opened on the daemon's computer reach it from loopback too, so loopback alone is no
/// proof of a local program.
#[tokio::test]
async fn foreign_web_pages_get_no_loopback_trust() {
    let app = app(
        AuthConfig {
            trusted_origins: vec!["https://app.example".into()],
            ..lan_auth()
        },
        vec![],
    );
    let ctl = |host: Option<&str>, origin: Option<&str>, token: Option<&str>| {
        let mut r = Request::builder().method(Method::POST).uri("/api/v1/ctl");
        for (name, value) in [(header::HOST, host), (header::ORIGIN, origin)] {
            if let Some(value) = value {
                r = r.header(name, value);
            }
        }
        if let Some(token) = token {
            r = r.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        r.body(Body::empty()).unwrap()
    };
    let local = Some("127.0.0.1:7420");
    for (host, origin) in [
        (None, None),
        (local, None),
        (Some("localhost:7420"), None),
        (Some("[::1]:7420"), None),
        (local, Some("http://127.0.0.1:7420")),
        (Some("localhost:7420"), Some("http://localhost:7420")),
        (local, Some("https://app.example")),
    ] {
        let (s, _, _) = send(&app, ctl(host, origin, None), "127.0.0.1").await;
        assert_eq!(s, StatusCode::ACCEPTED, "{host:?} {origin:?}");
    }
    for (host, origin) in [
        // Another page, a sandboxed page, a page of another local server.
        (local, Some("https://evil.example")),
        (local, Some("null")),
        (local, Some("http://127.0.0.1:3000")),
        // DNS rebinding: the page's own name now points at 127.0.0.1.
        (Some("evil.example:7420"), Some("http://evil.example:7420")),
        (Some("evil.example:7420"), None),
        (Some("localhost.evil.example"), None),
        (Some("127.0.0.1.evil.example:7420"), None),
    ] {
        let (s, _, v) = send(&app, ctl(host, origin, None), "127.0.0.1").await;
        assert_eq!(
            (s, v["reason"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth-token-required")),
            "{host:?} {origin:?}"
        );
        // A token proves the caller, wherever the page comes from.
        let (s, _, _) = send(&app, ctl(host, origin, Some("ctoken")), "127.0.0.1").await;
        assert_eq!(s, StatusCode::ACCEPTED, "{host:?} {origin:?} with a token");
    }
}

#[test]
fn auth_layer_constructs() {
    let _ = auth_layer(AuthConfig::default(), Arc::new(Tokens));
    assert!(cors_layer(&[]).is_none());
    assert!(cors_layer(&["https://app.example".into()]).is_some());
}

// ---------------------------------------------------------------- CORS

#[tokio::test]
async fn cors_preflight_only_for_configured_origins() {
    let app = app(lan_auth(), vec!["https://app.example".into()]);
    let pre = |origin: &str| {
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/api/v1/ctl")
            .header(header::ORIGIN, origin)
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization,content-type,prefer",
            )
            .body(Body::empty())
            .unwrap()
    };
    // non-loopback peer without token: the preflight still succeeds (CORS sits outside auth)
    let (s, h, _) = send(&app, pre("https://app.example"), "192.168.1.9").await;
    assert!(s.is_success(), "{s}");
    assert_eq!(h["access-control-allow-origin"], "https://app.example");
    assert!(
        h["access-control-allow-methods"]
            .to_str()
            .unwrap()
            .contains("PATCH")
    );
    let (_, h, _) = send(&app, pre("https://evil.example"), "192.168.1.9").await;
    assert!(h.get("access-control-allow-origin").is_none());
    // CORS off: no headers at all
    let app = self::app(lan_auth(), vec![]);
    let (_, h, _) = send(&app, pre("https://app.example"), "127.0.0.1").await;
    assert!(h.get("access-control-allow-origin").is_none());
}

// ---------------------------------------------------------------- contracts

#[test]
fn openapi_snapshot() {
    let doc = serde_json::to_value(openapi()).unwrap();
    assert_eq!(doc["openapi"], "3.1.0");
    assert_eq!(
        doc["paths"]["/indi/properties"]["get"]["x-ferrosky-scope"],
        "read"
    );
    assert_eq!(
        doc["paths"]["/system/restart"]["post"]["x-ferrosky-scope"],
        "admin"
    );
    for name in [
        "Problem",
        "Job",
        "Timestamp",
        "AnyJson",
        "Phd2CalibrationTarget",
        "SystemInfo",
        "ClientMsg",
        "ServerControl",
    ] {
        assert!(
            doc["components"]["schemas"][name].is_object(),
            "missing schema {name}"
        );
    }
    assert!(doc["components"]["securitySchemes"]["bearer"].is_object());
    insta::assert_json_snapshot!("openapi", doc);
}

/// Follow `$ref`s inside `doc` to the schema itself.
/// AI clients and readers of the API docs find operations by their summary. It comes from the
/// first line of the doc comment on the handler.
#[test]
fn every_operation_has_a_summary() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let missing: Vec<&str> = doc["paths"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|path| path.as_object().unwrap())
        .filter(|(method, _)| {
            ["get", "put", "post", "delete", "patch", "head", "options"].contains(&method.as_str())
        })
        .map(|(_, operation)| operation)
        .filter(|operation| {
            operation["summary"]
                .as_str()
                .is_none_or(|summary| summary.trim().is_empty())
        })
        .map(|operation| operation["operationId"].as_str().unwrap_or("?"))
        .collect();
    assert!(
        missing.is_empty(),
        "operations without a summary: {missing:?}"
    );
}

fn resolve<'a>(doc: &'a Value, mut schema: &'a Value) -> &'a Value {
    while let Some(reference) = schema["$ref"].as_str() {
        schema = doc
            .pointer(reference.trim_start_matches('#'))
            .unwrap_or_else(|| panic!("dangling {reference}"));
    }
    schema
}

fn required(schema: &Value) -> Vec<&str> {
    let names = schema["required"].as_array();
    names.map_or_else(Vec::new, |names| {
        names.iter().filter_map(Value::as_str).collect()
    })
}

/// The contract rules that can be checked without `oasdiff`, which CI runs in full.
#[test]
fn v1_stays_compatible_with_the_frozen_baseline() {
    fn references(value: &Value, doc: &Value) {
        match value {
            Value::Object(map) => {
                if map.get("$ref").is_some_and(Value::is_string) {
                    resolve(doc, value);
                }
                map.values().for_each(|value| references(value, doc));
            }
            Value::Array(items) => items.iter().for_each(|value| references(value, doc)),
            _ => {}
        }
    }
    let base: Value =
        serde_json::from_str(include_str!("../../../docs/api-snapshots/v1.json")).unwrap();
    let now = serde_json::to_value(openapi()).unwrap();
    references(&base, &base);
    references(&now, &now);
    let mut broken = Vec::new();
    for (path, methods) in base["paths"].as_object().unwrap() {
        for (method, before) in methods.as_object().unwrap() {
            let Some(id) = before["operationId"].as_str() else {
                continue;
            };
            let after = &now["paths"][path][method];
            if after["operationId"] != id {
                broken.push(format!("{id}: {method} {path} is gone or renamed"));
                continue;
            }
            let known = |doc: &Value, operation: &Value| -> Vec<(String, bool)> {
                let list = operation["parameters"].as_array();
                list.into_iter()
                    .flatten()
                    .map(|parameter| resolve(doc, parameter))
                    .map(|p| (p["name"].to_string(), p["required"] == true))
                    .collect()
            };
            let (old, new) = (known(&base, before), known(&now, after));
            for (name, _) in &old {
                if !new.iter().any(|(other, _)| other == name) {
                    broken.push(format!("{id}: parameter {name} is gone"));
                }
            }
            for (name, needed) in &new {
                if *needed && !old.contains(&(name.clone(), true)) {
                    broken.push(format!("{id}: parameter {name} is required now"));
                }
            }
            for (media, content) in before["requestBody"]["content"]
                .as_object()
                .into_iter()
                .flatten()
            {
                let old = resolve(&base, &content["schema"]);
                let new = resolve(&now, &after["requestBody"]["content"][media]["schema"]);
                for name in required(new) {
                    if !required(old).contains(&name) {
                        broken.push(format!("{id}: request field {name} is required now"));
                    }
                }
                for name in old["properties"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(n, _)| n)
                {
                    if new["properties"].get(name).is_none() {
                        broken.push(format!("{id}: request field {name} is gone"));
                    }
                }
            }
            for (status, response) in before["responses"].as_object().into_iter().flatten() {
                if !status.starts_with('2') {
                    continue;
                }
                for (media, content) in response["content"].as_object().into_iter().flatten() {
                    let old = resolve(&base, &content["schema"]);
                    let new = resolve(
                        &now,
                        &after["responses"][status]["content"][media]["schema"],
                    );
                    for name in old["properties"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(n, _)| n)
                    {
                        if new["properties"].get(name).is_none() {
                            broken.push(format!("{id}: response field {name} is gone"));
                        }
                    }
                }
            }
        }
    }
    assert!(
        broken.is_empty(),
        "API v1 is frozen:\n{}",
        broken.join("\n")
    );
}

#[test]
fn asyncapi_snapshot_and_refs_resolve() {
    let doc = asyncapi();
    assert_eq!(doc["asyncapi"], "3.0.0");
    let openapi = serde_json::to_value(openapi()).unwrap();
    // every payload reference must exist in the OpenAPI components
    let text = doc.to_string();
    let mut n = 0;
    for part in text.split("openapi.json#/components/schemas/").skip(1) {
        let name: String = part
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        assert!(
            openapi["components"]["schemas"][&name].is_object(),
            "unresolved {name}"
        );
        n += 1;
    }
    assert!(n >= ferrosky_proto::TOPICS.len());
    for t in ferrosky_proto::TOPICS {
        assert!(
            doc["components"]["messages"][t.name].is_object(),
            "{}",
            t.name
        );
    }
    insta::assert_json_snapshot!("asyncapi", doc);
}

#[test]
fn route_table_matches_openapi() {
    let t = table();
    let doc = openapi_with([<TestPaths as utoipa::OpenApi>::openapi()]);
    let problems = check_routes(t.entries(), &doc);
    // only the routes that carry no #[utoipa::path] in this test are expected to be reported
    for p in &problems {
        assert!(
            ["/echo", "/patch", "/busy", "/admin"]
                .iter()
                .any(|r| p.contains(r)),
            "unexpected: {p}"
        );
    }
    assert_eq!(problems.len(), 4, "{problems:?}");
    let v = serde_json::to_value(&doc).unwrap();
    assert_eq!(v["paths"]["/ctl"]["post"]["x-ferrosky-scope"], "control");
    assert_eq!(v["paths"]["/read"]["get"]["x-ferrosky-scope"], "read");
    assert!(
        v["paths"]["/system/health"]["get"]
            .get("x-ferrosky-scope")
            .is_none()
    );
}

#[tokio::test]
async fn docs_endpoints_served() {
    let app = app(lan_auth(), vec![]);
    let mut openapi = Value::Null;
    for (path, want) in [
        ("/api/v1/openapi.json", "openapi"),
        ("/api/v1/asyncapi.json", "asyncapi"),
    ] {
        let r = Request::builder().uri(path).body(Body::empty()).unwrap();
        let (s, _, v) = send(&app, r, "127.0.0.1").await;
        assert_eq!(s, StatusCode::OK);
        assert!(v.get(want).is_some(), "{path}");
        if want == "openapi" {
            openapi = v;
        }
    }
    let r = Request::builder()
        .uri("/api/v1/docs")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(ct(resp.headers()).starts_with("text/html"));
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains(r#"src="./docs-assets/scalar.js""#));
    assert!(html.contains(r#"href="./docs-assets/favicon.ico""#));
    let (_, embedded) = html
        .split_once(r#"<script id="openapi-document" type="application/json">"#)
        .unwrap();
    let (embedded, _) = embedded.split_once("</script>").unwrap();
    assert_eq!(serde_json::from_str::<Value>(embedded).unwrap(), openapi);

    for &(path, content_type, bytes) in ferrosky_api::docs::REFERENCE_ASSETS {
        let r = Request::builder()
            .uri(format!("/api/v1{path}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(r).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(ct(resp.headers()), content_type);
        assert_eq!(resp.into_body().collect().await.unwrap().to_bytes(), bytes);
    }
}

// ---------------------------------------------------------------- WebSocket

struct FakeSource {
    tx: broadcast::Sender<EventFrame>,
    journal: Mutex<Vec<EventFrame>>,
    /// Lowest sequence still replayable.
    floor: u64,
    session: Uuid,
}

impl FakeSource {
    fn new(floor: u64) -> Self {
        Self {
            tx: broadcast::channel(4096).0,
            journal: Mutex::new(Vec::new()),
            floor,
            session: Uuid::now_v7(),
        }
    }
    fn publish(&self, topic: &str, data: Value) -> u64 {
        let mut j = self.journal.lock();
        let seq = j.last().map_or(1, |f| f.seq + 1);
        let f = EventFrame {
            seq,
            at: Timestamp::now(),
            topic: topic.into(),
            data,
        };
        j.push(f.clone());
        let _ = self.tx.send(f);
        seq
    }
}

impl EventSource for FakeSource {
    fn last_seq(&self) -> u64 {
        self.journal.lock().last().map_or(0, |f| f.seq)
    }
    fn session_id(&self) -> Uuid {
        self.session
    }
    fn instance(&self) -> InstanceInfo {
        InstanceInfo {
            name: "default".into(),
            id: Uuid::nil(),
            port: 7420,
            role: InstanceRole::Standalone,
        }
    }
    fn replay(&self, after: u64, filter: &TopicFilter) -> Result<Vec<EventFrame>, ReplayGap> {
        if after + 1 < self.floor {
            return Err(ReplayGap {
                from: after + 1,
                to: self.floor - 1,
            });
        }
        Ok(self
            .journal
            .lock()
            .iter()
            .filter(|f| f.seq > after && filter.matches(&f.topic))
            .cloned()
            .collect())
    }
    fn subscribe(&self) -> broadcast::Receiver<EventFrame> {
        self.tx.subscribe()
    }
    fn state_key(&self, f: &EventFrame) -> Option<String> {
        (f.topic == "device.state").then(|| f.data["kind"].as_str().unwrap_or("").to_owned())
    }
}

struct NoCommands;
impl WsCommandHandler for NoCommands {
    fn handle(&self, _: &Principal, msg: ClientCommand) -> BoxFuture<'_, ApiResult<Value>> {
        Box::pin(async move {
            let ClientCommand::MountJog { rate_deg_s, .. } = msg;
            Ok(json!({"rate": rate_deg_s}))
        })
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve_ws(src: Arc<FakeSource>, scope: Scope, cfg: SessionConfig) -> String {
    let app = Router::new()
        .route("/ws", ws_route_with(src, Arc::new(NoCommands), cfg))
        .layer(axum::Extension(Principal {
            scope,
            name: "t".into(),
        }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    format!("ws://{addr}/ws")
}

async fn connect(url: &str) -> Ws {
    tokio_tungstenite::connect_async(url).await.unwrap().0
}

async fn next(ws: &mut Ws) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timeout waiting for frame")
            .expect("stream ended")
            .expect("ws error");
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

async fn say(ws: &mut Ws, v: &Value) {
    ws.send(tokio_tungstenite::tungstenite::Message::text(v.to_string()))
        .await
        .unwrap();
}

#[tokio::test]
async fn ws_hello_ping_and_errors() {
    let src = Arc::new(FakeSource::new(0));
    src.publish("job.created", json!({}));
    let url = serve_ws(src.clone(), Scope::Read, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    let hello = next(&mut ws).await;
    assert_eq!(hello["op"], "hello");
    assert_eq!(hello["lastSeq"], 1);
    assert_eq!(hello["apiVersion"], "1.0.0");
    assert_eq!(hello["sessionId"], src.session.to_string());
    assert_eq!(hello["instance"]["name"], "default");
    assert_eq!(hello["instance"]["role"], "standalone");

    say(&mut ws, &json!({"op":"ping","id":"x"})).await;
    assert_eq!(next(&mut ws).await, json!({"op":"pong","id":"x"}));

    say(&mut ws, &json!({"op":"bogus","id":"y"})).await;
    let e = next(&mut ws).await;
    assert_eq!(e["op"], "error");
    assert_eq!(e["id"], "y");
    assert_eq!(e["problem"]["code"], "bad-request");

    // read scope cannot jog
    say(
        &mut ws,
        &json!({"op":"mount.jog","id":"j","direction":"east","rateDegS":0.5}),
    )
    .await;
    let e = next(&mut ws).await;
    assert_eq!(
        (e["op"].as_str(), e["problem"]["code"].as_str()),
        (Some("error"), Some("forbidden"))
    );
}

#[tokio::test]
async fn ws_jog_with_control_scope() {
    let src = Arc::new(FakeSource::new(0));
    let url = serve_ws(src, Scope::Control, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    next(&mut ws).await;
    say(
        &mut ws,
        &json!({"op":"mount.jog","id":"j","direction":"east","rateDegS":0.5}),
    )
    .await;
    let r = next(&mut ws).await;
    assert_eq!(r, json!({"op":"result","id":"j","data":{"rate":0.5}}));
}

#[tokio::test]
async fn ws_subscribe_wildcards_and_opt_in() {
    let src = Arc::new(FakeSource::new(0));
    let url = serve_ws(src.clone(), Scope::Read, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    next(&mut ws).await;
    // nothing before subscribing
    src.publish("job.created", json!({"n":0}));
    say(&mut ws, &json!({"op":"subscribe","id":"1","topics":["*"]})).await;
    let ack = next(&mut ws).await;
    assert_eq!(ack["op"], "subscribed");
    assert_eq!(ack["topics"], json!(["*"]));
    assert!(ack["replayedFrom"].is_null());
    src.publish("log", json!({"msg":"opt-in"}));
    let s1 = src.publish("job.finished", json!({"n":1}));
    let f = next(&mut ws).await;
    assert_eq!(
        (f["seq"].as_u64(), f["topic"].as_str()),
        (Some(s1), Some("job.finished"))
    );
    // narrow with unsubscribe, then add the opt-in topic explicitly
    say(
        &mut ws,
        &json!({"op":"unsubscribe","id":"2","topics":["*"]}),
    )
    .await;
    assert_eq!(next(&mut ws).await["topics"], json!([]));
    say(
        &mut ws,
        &json!({"op":"subscribe","topics":["device.*","log"]}),
    )
    .await;
    next(&mut ws).await;
    src.publish("job.created", json!({}));
    src.publish("device.connected", json!({"kind":"camera"}));
    src.publish("log", json!({"msg":"x"}));
    assert_eq!(next(&mut ws).await["topic"], "device.connected");
    assert_eq!(next(&mut ws).await["topic"], "log");
}

#[tokio::test]
async fn ws_resume_without_gap() {
    let src = Arc::new(FakeSource::new(0));
    for i in 0..5 {
        src.publish(
            if i % 2 == 0 {
                "job.created"
            } else {
                "image.saved"
            },
            json!({"i": i}),
        );
    }
    let url = serve_ws(src.clone(), Scope::Read, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    assert_eq!(next(&mut ws).await["lastSeq"], 5);
    say(
        &mut ws,
        &json!({"op":"subscribe","id":"r","topics":["*"],"resumeAfter":2}),
    )
    .await;
    let ack = next(&mut ws).await;
    assert_eq!(ack["replayedFrom"], 2);
    let seqs: Vec<u64> = vec![
        next(&mut ws).await["seq"].as_u64().unwrap(),
        next(&mut ws).await["seq"].as_u64().unwrap(),
        next(&mut ws).await["seq"].as_u64().unwrap(),
    ];
    assert_eq!(seqs, [3, 4, 5]);
    // live continues without duplicates
    let s = src.publish("job.finished", json!({}));
    assert_eq!(next(&mut ws).await["seq"], s);
}

#[tokio::test]
async fn ws_resume_with_gap() {
    let src = Arc::new(FakeSource::new(4)); // journal can only serve seq >= 4
    for _ in 0..6 {
        src.publish("job.created", json!({}));
    }
    let url = serve_ws(src.clone(), Scope::Read, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    next(&mut ws).await;
    say(
        &mut ws,
        &json!({"op":"subscribe","topics":["job.*"],"resumeAfter":1}),
    )
    .await;
    let ack = next(&mut ws).await;
    assert_eq!(ack["op"], "subscribed");
    assert!(ack["replayedFrom"].is_null());
    assert_eq!(next(&mut ws).await, json!({"op":"gap","from":2,"to":3}));
    let s = src.publish("job.created", json!({}));
    assert_eq!(next(&mut ws).await["seq"], s);
}

#[tokio::test]
async fn ws_state_topics_coalesce_for_slow_consumer() {
    let src = Arc::new(FakeSource::new(0));
    let url = serve_ws(src.clone(), Scope::Read, SessionConfig::default()).await;
    let mut ws = connect(&url).await;
    next(&mut ws).await;
    say(
        &mut ws,
        &json!({"op":"subscribe","topics":["device.state"]}),
    )
    .await;
    next(&mut ws).await;
    // The client stops reading while 300 large state frames (same key) are published.
    let blob = "x".repeat(256 * 1024);
    let mut last = 0;
    for i in 0..300 {
        last = src.publish("device.state", json!({"kind":"camera","i":i,"blob":blob}));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut received = 0;
    let mut last_seen = 0;
    while last_seen < last {
        let f = next(&mut ws).await;
        last_seen = f["seq"].as_u64().unwrap();
        received += 1;
    }
    assert_eq!(last_seen, last, "latest state must be delivered");
    assert!(received < 300, "state frames must coalesce, got {received}");
}

#[tokio::test]
async fn ws_discrete_overflow_sends_gap() {
    let src = Arc::new(FakeSource::new(0));
    let cfg = SessionConfig {
        queue_limit: 8,
        ..SessionConfig::default()
    };
    let url = serve_ws(src.clone(), Scope::Read, cfg).await;
    let mut ws = connect(&url).await;
    next(&mut ws).await;
    say(&mut ws, &json!({"op":"subscribe","topics":["image.*"]})).await;
    next(&mut ws).await;
    let blob = "x".repeat(256 * 1024);
    let mut last = 0;
    for _ in 0..300 {
        last = src.publish("image.saved", json!({"blob":blob}));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut gaps = 0;
    let mut frames = 0;
    loop {
        let f = next(&mut ws).await;
        let reached_last = if f["op"] == "gap" {
            gaps += 1;
            let from = f["from"].as_u64().unwrap();
            let to = f["to"].as_u64().unwrap();
            (from..=to).contains(&last)
        } else {
            frames += 1;
            f["seq"].as_u64() == Some(last)
        };
        if reached_last {
            break;
        }
    }
    assert!(gaps >= 1, "overflow must announce a gap");
    assert!(frames < 300);

    let resumed = src.publish("image.saved", json!({}));
    assert_eq!(next(&mut ws).await["seq"], resumed);
}

#[test]
fn topic_filter_public_api() {
    let f = TopicFilter::parse(&["job.*".into(), "log".into()]);
    assert!(f.matches("job.progress") && f.matches("log") && !f.matches("device.state"));
}
