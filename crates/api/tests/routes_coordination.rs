// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/coordination/*` over an in-process router: the standalone snapshot, validation pointers,
//! scopes, leader-only and follower-only refusals, idempotent requests, the hold lifecycle with
//! its events, the history limit and the peer-token issue.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    tokens::TokenStore,
};
use ferrosky_coord::config::{PeerRole, PeersConfig};
use ferrosky_proto::Scope;
use ferrosky_proto::coord::HoldState;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    admin: String,
}

impl Rig {
    async fn new(peers: Option<PeersConfig>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("rig-a");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.security.trust_loopback = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.peers = peers;
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "rig-a".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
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

    async fn call(
        &self,
        method: Method,
        path: &str,
        auth: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, auth)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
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
}

fn leader_peers() -> PeersConfig {
    PeersConfig {
        group: "duo".into(),
        role: PeerRole::Leader,
        expected: vec!["rig-b".into()],
        ..PeersConfig::default()
    }
}

fn follower_peers() -> PeersConfig {
    PeersConfig {
        group: "duo".into(),
        role: PeerRole::Follower,
        // Nothing listens here: the link stays lost.
        leader: Some("http://127.0.0.1:9".into()),
        token: Some("unused".into()),
        ..PeersConfig::default()
    }
}

fn beat() -> Value {
    json!({"instance": "rig-b", "id": Uuid::from_u128(2), "sessionId": Uuid::from_u128(9)})
}

#[tokio::test]
async fn standalone_reports_its_role_and_refuses_requests() {
    let rig = Rig::new(None).await;
    let (status, snapshot) = rig
        .call(Method::GET, "/coordination", &rig.admin, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(snapshot["role"], "standalone");
    assert!(snapshot["group"].is_null());
    assert_eq!(snapshot["peers"], json!([]));

    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &rig.admin,
            Some(json!({"kind": "dither"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "coordination-no-group");

    let (status, problem) = rig
        .call(
            Method::GET,
            &format!("/coordination/requests/{}", Uuid::now_v7()),
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "coordination-request-not-found");

    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/peers/heartbeat",
            &rig.admin,
            Some(beat()),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "coordination-no-group");
}

#[tokio::test]
async fn validation_names_the_pointer() {
    let rig = Rig::new(Some(leader_peers())).await;
    let post = |body: Value| {
        rig.call(
            Method::POST,
            "/coordination/requests",
            &rig.admin,
            Some(body),
        )
    };
    let (status, problem) = post(json!({"kind": "teleport"})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/kind");
    let (status, problem) = post(json!({"kind": "hold"})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/kind");
    let (status, problem) = post(json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/kind");
    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/holds",
            &rig.admin,
            Some(json!({"reason": "x", "ttlS": 601})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/ttlS");
    assert_eq!(problem["reason"], "coordination-hold-ttl");
    let (status, problem) = rig
        .call(
            Method::GET,
            "/coordination/history?limit=0",
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/limit");
    let (status, _) = rig
        .call(
            Method::GET,
            "/coordination/history?limit=257",
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn scopes_are_enforced() {
    let rig = Rig::new(Some(leader_peers())).await;
    let read = rig.token("reader", Scope::Read);
    let control = rig.token("controller", Scope::Control);
    let (status, _) = rig.call(Method::GET, "/coordination", &read, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &read,
            Some(json!({"kind": "dither"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = rig
        .call(
            Method::POST,
            "/coordination/peer-tokens",
            &control,
            Some(json!({"instance": "rig-b"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = rig
        .call(
            Method::POST,
            "/coordination/holds",
            &read,
            Some(json!({"reason": "x", "ttlS": 5})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn follower_only_and_leader_only_routes_refuse() {
    let leader = Rig::new(Some(leader_peers())).await;
    // Heartbeats belong to a peer token, not to a local client.
    let (status, problem) = leader
        .call(
            Method::POST,
            "/coordination/peers/heartbeat",
            &leader.admin,
            Some(beat()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["reason"], "coordination-not-permitted");

    let follower = Rig::new(Some(follower_peers())).await;
    for (method, path, body) in [
        (
            Method::POST,
            "/coordination/peers/heartbeat".to_owned(),
            Some(beat()),
        ),
        (
            Method::POST,
            format!("/coordination/requests/{}/ack", Uuid::now_v7()),
            Some(json!({"state": "ready"})),
        ),
        (
            Method::POST,
            "/coordination/peer-tokens".to_owned(),
            Some(json!({"instance": "rig-c"})),
        ),
    ] {
        let (status, problem) = follower.call(method, &path, &follower.admin, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(problem["reason"], "coordination-not-leader", "{path}");
    }
    let (status, snapshot) = follower
        .call(Method::GET, "/coordination", &follower.admin, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(snapshot["role"], "follower");
    assert_eq!(snapshot["leaderLink"], "lost");
    // The leader cannot be reached, so a forwarded request ends as unavailable.
    let (status, problem) = follower
        .call(
            Method::POST,
            "/coordination/requests",
            &follower.admin,
            Some(json!({"kind": "dither"})),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["reason"], "coordination-leader-unreachable");
}

#[tokio::test]
async fn peer_token_heartbeat_and_follower_permissions() {
    let rig = Rig::new(Some(leader_peers())).await;
    let (status, issued) = rig
        .call(
            Method::POST,
            "/coordination/peer-tokens",
            &rig.admin,
            Some(json!({"instance": "rig-b"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(issued["name"], "peer-rig-b");
    let peer = format!("Bearer {}", issued["token"].as_str().unwrap());
    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/peer-tokens",
            &rig.admin,
            Some(json!({"instance": "rig-b"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "coordination-peer-token-exists");
    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/peer-tokens",
            &rig.admin,
            Some(json!({"instance": "no good"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/instance");

    let (status, reply) = rig
        .call(
            Method::POST,
            "/coordination/peers/heartbeat",
            &peer,
            Some(beat()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["group"], "duo");
    assert_eq!(reply["leader"]["instance"], "rig-a");
    // The token names the instance: another body is refused.
    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/peers/heartbeat",
            &peer,
            Some(json!({"instance": "rig-c", "id": Uuid::from_u128(3), "sessionId": Uuid::nil()})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["reason"], "coordination-not-permitted");

    let (_, snapshot) = rig
        .call(Method::GET, "/coordination", &rig.admin, None)
        .await;
    assert_eq!(snapshot["peers"][0]["instance"], "rig-b");
    assert_eq!(snapshot["peers"][0]["link"], "up");

    // A follower may dither but not park without followerMayMoveMount.
    let (status, problem) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &peer,
            Some(json!({"kind": "park"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["reason"], "coordination-not-permitted");
    let (status, dither) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &peer,
            Some(json!({"kind": "dither"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(dither["initiator"]["instance"], "rig-b");
}

#[tokio::test]
async fn posting_the_same_id_twice_returns_the_same_request() {
    let rig = Rig::new(Some(leader_peers())).await;
    let id = Uuid::now_v7();
    let body = json!({"id": id, "kind": "meridianFlip", "params": {"sideOfPier": "west"}});
    let (status, first) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &rig.admin,
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(first["id"], id.to_string());
    let (status, second) = rig
        .call(
            Method::POST,
            "/coordination/requests",
            &rig.admin,
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(second["id"], first["id"]);
    let (status, fetched) = rig
        .call(
            Method::GET,
            &format!("/coordination/requests/{id}"),
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["id"], first["id"]);
}

#[tokio::test]
async fn hold_lifecycle_emits_events() {
    let rig = Rig::new(Some(leader_peers())).await;
    let mut events = rig.core.bus().subscribe();
    let (status, hold) = rig
        .call(
            Method::POST,
            "/coordination/holds",
            &rig.admin,
            Some(json!({"reason": "autofocus", "ttlS": 120})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(hold["reason"], "autofocus");
    let id = hold["id"].as_str().unwrap().to_owned();
    let (_, snapshot) = rig
        .call(Method::GET, "/coordination", &rig.admin, None)
        .await;
    assert_eq!(snapshot["holds"][0]["id"], id);
    let (status, _) = rig
        .call(
            Method::DELETE,
            &format!("/coordination/holds/{id}"),
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, problem) = rig
        .call(
            Method::DELETE,
            &format!("/coordination/holds/{id}"),
            &rig.admin,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "coordination-hold-not-found");
    let mut states = Vec::new();
    while states.len() < 2 {
        let stamped = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("hold events")
            .unwrap();
        if let ferrosky_app::events::Event::Coord(event) = &stamped.event
            && let ferrosky_app::coord::CoordEvent::Hold(hold) = event.as_ref()
        {
            states.push(hold.state);
        }
    }
    assert_eq!(states, vec![HoldState::Created, HoldState::Released]);
}

#[tokio::test]
async fn history_returns_finished_requests_within_the_limit() {
    let rig = Rig::new(Some(leader_peers())).await;
    for _ in 0..3 {
        // No follower is up, so the leader acknowledges for itself and the dither runs; the
        // request ends quickly (without a guider or mount it fails, which still releases).
        let (status, _) = rig
            .call(
                Method::POST,
                "/coordination/requests",
                &rig.admin,
                Some(json!({"kind": "park"})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    let mut finished = 0;
    for _ in 0..100 {
        let (status, history) = rig
            .call(
                Method::GET,
                "/coordination/history?limit=2",
                &rig.admin,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(history["requests"].as_array().unwrap().len() <= 2);
        finished = history["requests"].as_array().unwrap().len();
        if finished > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(finished > 0, "a request finished");
    let (status, history) = rig
        .call(Method::GET, "/coordination/history", &rig.admin, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(history["motion"].is_array());
}
