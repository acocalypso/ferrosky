// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Client tests against an in-test axum server that mimics the documented API.

#![allow(
    clippy::many_single_char_names,
    clippy::needless_pass_by_value,
    clippy::default_trait_access
)]

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use ferrosky_client::{Client, ClientConfig, ClientError, StreamItem, job_result};
use ferrosky_proto::{
    CaptureRequest, CaptureResult, DeviceKindDto, PreviewQuery, Problem, ProblemCode,
};
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use uuid::Uuid;

const TOKEN: &str = "secret";

#[derive(Default)]
struct Mock {
    job_polls: AtomicUsize,
    ws_conns: AtomicUsize,
    ws_subs: sublog::Log,
    ws_commands: sublog::Log,
    session_change: bool,
}

/// Tiny mutex-backed log so the tests need no extra dependency.
mod sublog {
    use serde_json::Value;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Log(Mutex<Vec<Value>>);

    impl Log {
        pub fn push(&self, v: Value) {
            self.0.lock().unwrap().push(v);
        }
        pub fn all(&self) -> Vec<Value> {
            self.0.lock().unwrap().clone()
        }
    }
}

fn problem(code: ProblemCode, detail: &str) -> Response {
    let p = Problem::new(code, detail);
    (
        StatusCode::from_u16(p.status).unwrap(),
        [(header::CONTENT_TYPE, "application/problem+json")],
        serde_json::to_string(&p).unwrap(),
    )
        .into_response()
}

fn authed(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {TOKEN}"))
}

fn job(id: Uuid, state: &str, kind: &str, result: Value) -> Value {
    json!({
        "id": id, "kind": kind, "state": state,
        "progress": {"fraction": null, "message": null},
        "resources": ["camera"], "createdAt": "2026-11-19T20:31:07.412Z",
        "startedAt": null, "finishedAt": null, "result": result, "error": null
    })
}

async fn serve(mock: Mock) -> (Arc<Mock>, Client, reqwest::Url) {
    let mock = Arc::new(mock);
    let app = Router::new()
        .route("/api/v1/system/info", get(system_info))
        .route(
            "/api/v1/guider/star",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Json(Value::Null)
            }),
        )
        .route(
            "/api/v1/system/teapot",
            get(|| async { (StatusCode::BAD_GATEWAY, "upstream down") }),
        )
        .route(
            "/api/v1/devices/{kind}/connection",
            put(connect).delete(disconnect),
        )
        .route("/api/v1/devices/{kind}/available", get(available))
        .route("/api/v1/devices/mount/slew", post(slew))
        .route("/api/v1/devices/focuser/move", post(busy))
        .route("/api/v1/imaging/captures", post(capture))
        .route("/api/v1/jobs/{id}", get(get_job))
        .route("/api/v1/jobs/{id}", delete(cancel))
        .route("/api/v1/images/{id}/preview", get(preview))
        .route("/api/v1/images/{id}/pixels", get(pixels))
        .route("/api/v1/images/{id}/file", get(file))
        .route("/api/v1/system/access/password", put(set_password))
        .route("/api/v1/ws", get(ws))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base: reqwest::Url = format!("http://{addr}").parse().unwrap();
    let mut cfg = ClientConfig::new(base.clone()).with_token(TOKEN);
    cfg.timeout = Duration::from_secs(5);
    (mock, Client::new(cfg).unwrap(), base)
}

#[tokio::test]
async fn star_selection_can_outlast_the_normal_request_timeout() {
    let (_, _, base) = serve(Mock::default()).await;
    let mut config = ClientConfig::new(base).with_token(TOKEN);
    config.timeout = Duration::from_millis(250);
    let client = Client::new(config).unwrap();
    let result = client
        .guider_select_star(&ferrosky_proto::StarSelectRequest::default())
        .await
        .unwrap();
    assert!(result.is_none());
}

/// Accepts the password in the body only: a URL ends up in logs.
async fn set_password(uri: axum::http::Uri, Json(body): Json<Value>) -> StatusCode {
    if uri.query().is_none() && body == json!({"password": "clear night"}) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::BAD_REQUEST
    }
}

#[tokio::test]
async fn the_access_password_is_never_part_of_the_url() {
    let (_, client, _) = serve(Mock::default()).await;
    client.set_access_password("clear night").await.unwrap();
}

async fn system_info(h: HeaderMap) -> Response {
    if !authed(&h) {
        return problem(ProblemCode::Unauthenticated, "missing token");
    }
    problem(ProblemCode::NotFound, "no info in the mock")
}

async fn busy() -> Response {
    let mut p = Problem::new(ProblemCode::ResourceBusy, "focuser is moving");
    p.extensions.insert("blockingJobId".into(), json!("abc"));
    (
        StatusCode::CONFLICT,
        [(header::CONTENT_TYPE, "application/problem+json")],
        serde_json::to_string(&p).unwrap(),
    )
        .into_response()
}

async fn connect(Path(kind): Path<String>, Json(body): Json<Value>) -> Response {
    let id = Uuid::nil();
    let kind = format!("device.connect:{kind}:{}", body["deviceId"]);
    (
        StatusCode::ACCEPTED,
        [(header::LOCATION, format!("/api/v1/jobs/{id}"))],
        Json(job(id, "running", &kind, Value::Null)),
    )
        .into_response()
}

async fn disconnect(Path(kind): Path<String>) -> Json<Value> {
    Json(json!({"kind": kind, "connected": false}))
}

async fn available() -> Json<Value> {
    Json(json!({"items": [{
        "id": "sim:camera", "kind": "camera", "backend": "sim", "name": "Sim", "displayName": "Sim camera",
        "description": null, "driverInfo": null, "driverVersion": null,
        "hasSetupDialog": false, "supportedActions": []
    }], "nextCursor": null}))
}

/// Echoes the `Prefer` header as the job kind; honours `wait=` with an immediate result.
async fn slew(h: HeaderMap) -> Response {
    let prefer = h
        .get("prefer")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let id = Uuid::new_v4();
    if prefer.starts_with("wait=") {
        (
            [("preference-applied", prefer.clone())],
            Json(job(id, "succeeded", &prefer, json!({"ok": true}))),
        )
            .into_response()
    } else {
        (
            StatusCode::ACCEPTED,
            [(header::LOCATION, format!("/api/v1/jobs/{id}"))],
            Json(job(id, "running", "mount.slew", Value::Null)),
        )
            .into_response()
    }
}

async fn capture(Json(body): Json<Value>) -> Response {
    assert_eq!(body["exposureS"], 2.0);
    let id = Uuid::new_v4();
    (
        StatusCode::ACCEPTED,
        Json(job(id, "running", "camera.capture", Value::Null)),
    )
        .into_response()
}

/// Running twice, then succeeded; ignores `Prefer` (answers immediately).
async fn get_job(State(m): State<Arc<Mock>>, Path(id): Path<Uuid>) -> Json<Value> {
    if id == Uuid::from_u128(1) {
        return Json(job(id, "running", "stuck", Value::Null));
    }
    let n = m.job_polls.fetch_add(1, Ordering::SeqCst);
    if n < 2 {
        Json(job(id, "running", "camera.capture", Value::Null))
    } else {
        let image = Uuid::from_u128(7);
        Json(job(
            id,
            "succeeded",
            "camera.capture",
            json!({"imageId": image}),
        ))
    }
}

async fn cancel(Path(id): Path<Uuid>) -> Response {
    (
        StatusCode::ACCEPTED,
        Json(job(id, "cancelled", "camera.capture", Value::Null)),
    )
        .into_response()
}

async fn preview(Query(q): Query<HashMap<String, String>>) -> Response {
    let mut kv: Vec<_> = q.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    kv.sort();
    ([(header::CONTENT_TYPE, "image/jpeg")], kv.join("&")).into_response()
}

async fn pixels(Path(id): Path<Uuid>) -> Response {
    let mut body = Vec::new();
    for v in [1u16, 2, 3, 65535, 256, 0] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    let (w, len) = if id == Uuid::from_u128(1) {
        (3, body.len() - 2)
    } else {
        (3, body.len())
    };
    let body = body[..len].to_vec();
    (
        [
            ("x-width", w.to_string()),
            ("x-height", "2".to_owned()),
            ("x-bit-depth", "16".to_owned()),
            ("x-sensor-type", "rggb".to_owned()),
            ("x-bayer-offset", "0,1".to_owned()),
            ("content-type", "application/vnd.ferrosky.pixels".to_owned()),
        ],
        body,
    )
        .into_response()
}

fn file_bytes() -> Vec<u8> {
    (0..3_000_000u32).map(|i| (i % 251) as u8).collect()
}

async fn file(Path(id): Path<Uuid>) -> Response {
    let data = file_bytes();
    let truncated = id == Uuid::from_u128(1);
    let mut chunks: Vec<Result<Vec<u8>, std::io::Error>> =
        data.chunks(64 * 1024).map(|c| Ok(c.to_vec())).collect();
    if truncated {
        chunks.truncate(4);
        chunks.push(Err(std::io::Error::other("connection reset")));
    }
    Body::from_stream(futures::stream::iter(chunks)).into_response()
}

fn hello(session: Uuid, last_seq: u64) -> Message {
    Message::text(
        json!({"op":"hello","serverVersion":"0.1.0","apiVersion":"1.0.0","lastSeq":last_seq,
            "sessionId":session,
            "instance":{"name":"default","id":Uuid::nil(),"port":7420,"role":"standalone"}})
        .to_string(),
    )
}

fn event(seq: u64) -> Message {
    Message::text(
        json!({"seq":seq,"at":"2026-11-19T20:31:07.412Z","topic":"job.created","data":{"n":seq}})
            .to_string(),
    )
}

async fn ws(State(m): State<Arc<Mock>>, h: HeaderMap, up: WebSocketUpgrade) -> Response {
    if !authed(&h) {
        return problem(ProblemCode::Unauthenticated, "missing token");
    }
    up.protocols(["ferrosky.v1"])
        .on_upgrade(move |s| ws_session(m, s))
        .into_response()
}

async fn ws_session(m: Arc<Mock>, mut s: WebSocket) {
    let n = m.ws_conns.fetch_add(1, Ordering::SeqCst);
    let session_a = Uuid::from_u128(0xa);
    let session_b = Uuid::from_u128(0xb);
    let session = if n >= 1 && m.session_change {
        session_b
    } else {
        session_a
    };
    s.send(hello(session, 1)).await.unwrap();
    let Some(Ok(Message::Text(t))) = s.recv().await else {
        return;
    };
    m.ws_subs.push(serde_json::from_str(&t).unwrap());
    s.send(Message::text(
        json!({"op":"subscribed","topics":["job.*"],"replayedFrom":null}).to_string(),
    ))
    .await
    .unwrap();
    match (n, m.session_change) {
        (0, _) => {
            s.send(event(2)).await.unwrap();
            s.send(event(3)).await.unwrap();
            let _ = s.send(Message::Close(None)).await; // server-side drop
        }
        (_, false) => {
            s.send(event(3)).await.unwrap(); // duplicate of what the client has
            s.send(Message::text(
                json!({"op":"gap","from":4,"to":9}).to_string(),
            ))
            .await
            .unwrap();
            s.send(event(10)).await.unwrap();
            while let Some(Ok(message)) = s.recv().await {
                if let Message::Text(text) = message {
                    m.ws_commands.push(serde_json::from_str(&text).unwrap());
                }
            }
        }
        (_, true) => {
            s.send(event(1)).await.unwrap();
            while s.recv().await.is_some() {}
        }
    }
}

#[tokio::test]
async fn problems_decode_with_extensions_and_plain_errors_become_status() {
    let (_m, client, _) = serve(Mock::default()).await;
    let e = client.system_info().await.unwrap_err();
    assert_eq!(e.code(), Some(ProblemCode::NotFound));

    let e = client
        .post_job("/devices/focuser/move", &json!({"position": 1}), None)
        .await
        .unwrap_err();
    let p = e.problem().expect("problem");
    assert_eq!(p.code, ProblemCode::ResourceBusy);
    assert_eq!(p.status, 409);
    assert_eq!(p.extensions["blockingJobId"], "abc");
    assert!(e.to_string().contains("resource-busy"));

    let e = client
        .get_json::<Value>("/system/teapot")
        .await
        .unwrap_err();
    assert!(matches!(e, ClientError::Status { status: 502, ref body } if body == "upstream down"));
}

#[tokio::test]
async fn missing_token_is_unauthenticated() {
    let (_m, _c, base) = serve(Mock::default()).await;
    let anon = Client::new(ClientConfig::new(base)).unwrap();
    let e = anon.system_info().await.unwrap_err();
    assert_eq!(e.code(), Some(ProblemCode::Unauthenticated));
    let e = anon.events(&["*"], None).await.err().expect("rejected");
    assert_eq!(e.code(), Some(ProblemCode::Unauthenticated));
}

#[tokio::test]
async fn device_endpoints() {
    let (_m, c, _) = serve(Mock::default()).await;
    let page = c.available(DeviceKindDto::Camera).await.unwrap();
    assert_eq!(page.items[0].id, "sim:camera");
    let j = c
        .connect(DeviceKindDto::FilterWheel, Some("sim:fw"))
        .await
        .unwrap();
    assert_eq!(j.kind, "device.connect:filter-wheel:\"sim:fw\"");
    let j = c.connect(DeviceKindDto::Mount, None).await.unwrap();
    assert!(j.kind.ends_with(":null"));
    let v = c.disconnect(DeviceKindDto::Mount).await.unwrap();
    assert_eq!(v["connected"], false);
}

#[tokio::test]
async fn prefer_wait_header_and_response_codes() {
    let (_m, c, _) = serve(Mock::default()).await;
    // Without wait: 202 and a running job.
    let j = c
        .post_job("/devices/mount/slew", &json!({}), None)
        .await
        .unwrap();
    assert_eq!(j.kind, "mount.slew");
    assert!(!j.state.is_terminal());
    // With wait: header sent, 200 with the final job.
    let j = c
        .post_job(
            "/devices/mount/slew",
            &json!({}),
            Some(Duration::from_millis(4200)),
        )
        .await
        .unwrap();
    assert_eq!(j.kind, "wait=5");
    assert!(j.state.is_terminal());
    // Clamped to the documented maximum of 60 s.
    let j = c
        .post_job(
            "/devices/mount/slew",
            &json!({}),
            Some(Duration::from_secs(600)),
        )
        .await
        .unwrap();
    assert_eq!(j.kind, "wait=60");
}

#[tokio::test]
async fn wait_job_polls_until_terminal() {
    let (m, c, _) = serve(Mock::default()).await;
    let req = CaptureRequest {
        camera: Default::default(),
        exposure_s: 2.0,
        type_: Default::default(),
        binning: None,
        gain: None,
        offset: None,
        readout_mode: None,
        subframe: None,
        filter: None,
        save: true,
        target_name: None,
        count: 1,
    };
    let j = c.capture(&req, None).await.unwrap();
    assert!(!j.state.is_terminal());
    let done = c.wait_job(j.id, Duration::from_secs(10)).await.unwrap();
    assert!(done.state.is_terminal());
    assert_eq!(m.job_polls.load(Ordering::SeqCst), 3);
    let r: CaptureResult = job_result(&done).unwrap();
    assert_eq!(r.image_id, Some(Uuid::from_u128(7)));

    let e = c
        .wait_job(Uuid::from_u128(1), Duration::from_millis(500))
        .await
        .unwrap_err();
    assert!(matches!(e, ClientError::Timeout));

    let cancelled = c.cancel_job(Uuid::from_u128(5)).await.unwrap();
    assert!(matches!(
        job_result::<Value>(&cancelled),
        Err(ClientError::JobCancelled(_))
    ));
}

#[tokio::test]
async fn run_job_returns_finished_job() {
    let (_m, c, _) = serve(Mock::default()).await;
    let j = c
        .run_job("/devices/mount/slew", &json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(job_result::<Value>(&j).unwrap(), json!({"ok": true}));
}

#[tokio::test]
async fn preview_pixels_and_download() {
    let (_m, c, _) = serve(Mock::default()).await;
    let id = Uuid::new_v4();
    let q = PreviewQuery {
        width: Some(640),
        stretch: Some("auto".into()),
        linked: Some(true),
        ..Default::default()
    };
    let b = c.preview(id, &q).await.unwrap();
    assert_eq!(&b[..], b"linked=true&stretch=auto&width=640");

    let px = c.pixels(id).await.unwrap();
    assert_eq!((px.width, px.height, px.bit_depth), (3, 2, 16));
    assert_eq!(px.sensor_type, "rggb");
    assert_eq!(px.bayer_offset, (0, 1));
    assert_eq!(px.data, vec![1, 2, 3, 65535, 256, 0]);
    assert!(matches!(
        c.pixels(Uuid::from_u128(1)).await,
        Err(ClientError::Decode(_))
    ));

    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("frame.fits");
    let n = c.download_file(id, &to).await.unwrap();
    assert_eq!(n, 3_000_000);
    assert_eq!(std::fs::read(&to).unwrap(), file_bytes());
    assert!(!dir.path().join("frame.fits.part").exists());

    // A stream that dies midway leaves neither the target nor a partial file.
    let bad = dir.path().join("bad.fits");
    let e = c.download_file(Uuid::from_u128(1), &bad).await.unwrap_err();
    assert!(matches!(e, ClientError::Http(_)), "{e:?}");
    assert!(!bad.exists());
    assert!(!dir.path().join("bad.fits.part").exists());
}

async fn next_item(s: &mut ferrosky_client::EventStream) -> StreamItem {
    tokio::time::timeout(Duration::from_secs(10), s.next())
        .await
        .expect("stream stalled")
        .expect("stream ended")
        .expect("stream error")
}

#[tokio::test]
async fn events_reconnect_resumes_after_last_seq() {
    let (m, c, _) = serve(Mock::default()).await;
    let mut s = c.events(&["job.*"], None).await.unwrap();
    assert_eq!(s.hello().last_seq, 1);
    let seqs = [next_item(&mut s).await, next_item(&mut s).await];
    assert!(matches!(&seqs[0], StreamItem::Event(f) if f.seq == 2));
    assert!(matches!(&seqs[1], StreamItem::Event(f) if f.seq == 3));
    // Server dropped the socket: the client reconnects by itself.
    assert_eq!(
        next_item(&mut s).await,
        StreamItem::Reconnected {
            session_changed: false
        }
    );
    // The duplicate seq 3 is swallowed; the gap and the next event arrive.
    assert_eq!(next_item(&mut s).await, StreamItem::Gap { from: 4, to: 9 });
    assert!(matches!(next_item(&mut s).await, StreamItem::Event(f) if f.seq == 10));
    let subs = m.ws_subs.all();
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0]["op"], "subscribe");
    assert_eq!(subs[0]["topics"], json!(["job.*"]));
    assert!(subs[0]["resumeAfter"].is_null());
    assert_eq!(subs[1]["resumeAfter"], 3);
}

#[tokio::test]
async fn commander_sends_a_jog_over_the_socket() {
    let (m, c, _) = serve(Mock::default()).await;
    let mut s = c.events(&["job.*"], None).await.unwrap();
    let commander = s.commander();
    // Wait for the reconnect: commands queued before it are dropped by design.
    loop {
        if matches!(next_item(&mut s).await, StreamItem::Event(f) if f.seq == 10) {
            break;
        }
    }
    commander
        .jog(ferrosky_proto::PulseDirectionDto::North, 0.25)
        .unwrap();
    commander
        .jog(ferrosky_proto::PulseDirectionDto::North, 0.0)
        .unwrap();
    let mut seen = Vec::new();
    for _ in 0..100 {
        seen = m.ws_commands.all();
        if seen.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0]["op"], "mount.jog");
    assert_eq!(seen[0]["direction"], "north");
    assert_eq!(seen[0]["rateDegS"], 0.25);
    assert_eq!(seen[1]["rateDegS"], 0.0);
    assert_ne!(seen[0]["id"], seen[1]["id"]);
}

#[tokio::test]
async fn events_session_change_drops_resume_cursor() {
    let (m, c, _) = serve(Mock {
        session_change: true,
        ..Mock::default()
    })
    .await;
    let mut s = c.events(&["*"], Some(0)).await.unwrap();
    assert!(matches!(next_item(&mut s).await, StreamItem::Event(f) if f.seq == 2));
    assert!(matches!(next_item(&mut s).await, StreamItem::Event(f) if f.seq == 3));
    assert_eq!(
        next_item(&mut s).await,
        StreamItem::Reconnected {
            session_changed: true
        }
    );
    // Sequence restarted at 1 on the new session and must not be deduplicated.
    assert!(matches!(next_item(&mut s).await, StreamItem::Event(f) if f.seq == 1));
    let subs = m.ws_subs.all();
    assert_eq!(subs[0]["resumeAfter"], 0);
    assert!(subs[1]["resumeAfter"].is_null());
}
