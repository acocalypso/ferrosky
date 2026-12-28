// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared WebSocket and long-poll event delivery against a real application core.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use ferrosky_api::server::router;
use ferrosky_app::config::{DaemonConfig, LogConfig};
use ferrosky_app::events::{Event, ProfileEvent};
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging};
use ferrosky_proto::{EventFrame, EventsResponse, IdEvent, Scope};
use futures::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use tower::ServiceExt;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(5);

async fn poll(app: Router, query: &str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .uri(format!("/api/v1/events?{query}"))
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn page(app: Router, query: &str) -> EventsResponse {
    let (status, payload) = poll(app, query).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_value(payload).unwrap()
}

async fn daemon() -> (tempfile::TempDir, CoreHandle) {
    // Only the first subscriber installed in a process receives tracing events.
    // Both router fixtures need its ring regardless of test order.
    static LOG: std::sync::OnceLock<logging::LogHandle> = std::sync::OnceLock::new();
    let dir = tempfile::tempdir().unwrap();
    let paths = Roots::under(dir.path()).paths("events-test");
    paths.ensure_dirs().unwrap();
    let log_config = LogConfig {
        level: Some("warn".to_owned()),
        ..LogConfig::default()
    };
    let log = LOG
        .get_or_init(|| logging::init(&paths, &log_config, false))
        .clone();
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let opts = CoreOptions::new(
        DaemonConfig::default(),
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "events-test".to_owned(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    (dir, Core::start(opts).await.unwrap())
}

async fn publish_profile(core: &CoreHandle, id: Uuid) -> u64 {
    let mut live = core.journal().subscribe();
    core.emit_profile(ProfileEvent::Created(id));
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let entry = live.recv().await.unwrap();
            if matches!(entry.event, Event::Profile(ProfileEvent::Created(other)) if id == other) {
                return entry.seq;
            }
        }
    })
    .await
    .unwrap()
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn recv(ws: &mut Ws) -> Value {
    let message = tokio::time::timeout(TIMEOUT, ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn subscribe(ws: &mut Ws, message: Value) {
    ws.send(Message::text(message.to_string())).await.unwrap();
    assert_eq!(recv(ws).await["op"], "subscribed");
}

async fn check_websocket(app: Router, core: &CoreHandle, page: &EventsResponse) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "ferrosky.v1".parse().unwrap());
    let (mut ws, response) = tokio_tungstenite::connect_async(request).await.unwrap();
    assert_eq!(response.headers()["Sec-WebSocket-Protocol"], "ferrosky.v1");
    let hello = recv(&mut ws).await;
    assert_eq!(hello["op"], "hello");
    assert_eq!(hello["instance"]["id"], core.instance().id.to_string());
    subscribe(
        &mut ws,
        json!({"op":"subscribe","topics":["*"],"resumeAfter":0}),
    )
    .await;
    for expected in &page.events {
        let actual: EventFrame = serde_json::from_value(recv(&mut ws).await).unwrap();
        assert_eq!(&actual, expected);
    }

    // This record must be filtered out of the wildcard subscription.
    let mut journal = core.journal().subscribe();
    tracing::warn!("wildcard log marker");
    let log_seq = tokio::time::timeout(TIMEOUT, async {
        loop {
            let entry = journal.recv().await.unwrap();
            if matches!(entry.event, Event::Log(record) if record.message == "wildcard log marker")
            {
                break entry.seq;
            }
        }
    })
    .await
    .unwrap();
    let live_seq = publish_profile(core, Uuid::now_v7()).await;
    let actual = recv(&mut ws).await;
    assert_eq!(actual["seq"], live_seq);
    assert_eq!(actual["topic"], "profile.created");
    assert!(live_seq > log_seq);

    subscribe(&mut ws, json!({"op":"subscribe","topics":["log"]})).await;
    tracing::warn!("explicit log marker");
    let actual = recv(&mut ws).await;
    assert_eq!(actual["topic"], "log");
    assert_eq!(actual["data"]["message"], "explicit log marker");
    assert!(actual["seq"].as_u64().unwrap() > live_seq);
    server.abort();
}

#[tokio::test]
async fn http_filters_and_pages_the_same_events_websocket_replays() {
    let (_dir, core) = daemon().await;
    let app = router(core.clone());
    let id = Uuid::now_v7();
    let a = publish_profile(&core, id).await;
    let b = publish_profile(&core, Uuid::now_v7()).await;
    let first = page(app.clone(), "topics=profile.*&limit=1").await;
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].seq, a);
    assert_eq!(
        serde_json::from_value::<IdEvent>(first.events[0].data.clone())
            .unwrap()
            .id,
        id
    );
    assert_eq!(first.last_seq, a);
    let second = page(
        app.clone(),
        &format!("after={}&topics=profile.*", first.last_seq),
    )
    .await;
    assert_eq!(second.events.len(), 1);
    assert_eq!(second.events[0].seq, b);

    let mut pending = tokio::spawn({
        let app = app.clone();
        async move { page(app, &format!("after={b}&topics=profile.*&wait=5")).await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut pending)
            .await
            .is_err()
    );
    let c = publish_profile(&core, Uuid::now_v7()).await;
    let woken = tokio::time::timeout(TIMEOUT, pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(woken.events[0].seq, c);

    let all = page(app.clone(), "").await;
    assert_eq!(all.events.len(), 3);
    check_websocket(app.clone(), &core, &all).await;

    let (status, problem) = poll(app.clone(), "limit=0").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/limit");
    core.journal().mark_gap(a);
    let gap = page(app, "after=0").await;
    assert!(gap.gap && gap.events.is_empty());
    core.request_shutdown();
}

/// The mobile app brings its own page: the browser part may call the API, but only with a token.
#[tokio::test]
async fn the_mobile_app_may_call_with_a_token_only() {
    let (_dir, core) = daemon().await;
    let app = router(core);
    for origin in [
        "http://ferrosky-app.localhost",
        "capacitor://ferrosky-app.localhost",
    ] {
        let mut request = Request::builder()
            .uri("/api/v1/system/principal")
            .header("host", "127.0.0.1:7420")
            .header("origin", origin)
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{origin}");
        assert_eq!(response.headers()["access-control-allow-origin"], origin);
    }
}

/// A revoked token ends the connection that was opened with it, and only that one.
#[tokio::test]
async fn a_revoked_token_ends_its_websocket() {
    let (_dir, core) = daemon().await;
    let app = router(core.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener, app).await.unwrap();
    });
    let open = async |name: &str| {
        let token = core.tokens().create(name, Scope::Control, None).unwrap();
        let url = format!("ws://{addr}/api/v1/ws?access_token={token}");
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        assert_eq!(recv(&mut ws).await["op"], "hello");
        ws
    };
    let (mut lost, mut kept) = (open("lost").await, open("kept").await);
    assert!(core.tokens().revoke("lost").unwrap());

    let last = tokio::time::timeout(TIMEOUT, lost.next()).await.unwrap();
    let Some(Ok(Message::Close(Some(frame)))) = last else {
        panic!("{last:?}");
    };
    assert_eq!(u16::from(frame.code), 1008);
    kept.send(Message::text(r#"{"op":"ping","id":"x"}"#))
        .await
        .unwrap();
    assert_eq!(recv(&mut kept).await["op"], "pong");
    server.abort();
    core.request_shutdown();
}
