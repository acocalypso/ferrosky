// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Loopback latency with a connected simulator and 100 WebSocket subscribers.

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, events::ProfileEvent,
    logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use futures::{SinkExt, StreamExt, future::join_all};
use serde_json::{Value, json};
use std::{hint::black_box, net::SocketAddr, sync::Arc, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const SUBSCRIBERS: usize = 100;

async fn next_frame(socket: &mut Socket) -> Value {
    let text = socket
        .next()
        .await
        .expect("WebSocket stream ended")
        .expect("receive WebSocket frame")
        .into_text()
        .expect("receive WebSocket text");
    serde_json::from_str(&text).expect("decode WebSocket frame")
}

async fn subscribe(url: &str) -> Socket {
    let (mut socket, _) = connect_async(url).await.expect("connect WebSocket");
    assert_eq!(next_frame(&mut socket).await["op"], "hello");
    socket
        .send(Message::Text(
            json!({"op": "subscribe", "topics": ["profile.created"]})
                .to_string()
                .into(),
        ))
        .await
        .expect("send subscription");
    assert_eq!(next_frame(&mut socket).await["op"], "subscribed");
    socket
}

async fn start() -> (tempfile::TempDir, CoreHandle, SocketAddr) {
    let data = tempfile::tempdir().expect("temporary simulator root");
    let paths = Roots::under(data.path()).paths("bench");
    paths.ensure_dirs().expect("create simulator directory");
    let config = DaemonConfig::default();
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).expect("open token store");
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind benchmark listener");
    let addr = listener.local_addr().expect("read listener address");
    let instance = InstanceIdentity {
        name: "bench".into(),
        id: Uuid::now_v7(),
        port: addr.port(),
    };
    let mut options = CoreOptions::new(config, paths, log, Arc::new(tokens), instance);
    options.sim = true;
    let core = Core::start(options).await.expect("start simulator");
    let job = core
        .connect_job(DeviceKind::Camera, None)
        .expect("queue simulator camera connection");
    let connected = core.jobs().wait(job.id, Duration::from_secs(5)).await;
    assert!(connected.is_some_and(|job| job.state == ferrosky_app::jobs::JobStateKind::Succeeded));
    let app = ferrosky_api::router(core.clone());
    let stop = core.shutdown_token();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(stop.cancelled_owned())
        .await
        .expect("serve benchmark traffic");
    });
    (data, core, addr)
}

fn benches(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("start benchmark runtime");
    let (_data, core, addr) = runtime.block_on(start());
    let mut group = c.benchmark_group("api");
    group.sample_size(10);

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build benchmark HTTP client");
    let camera = format!("http://{addr}/api/v1/devices/camera");
    group.bench_function("get_device_camera", |b| {
        b.iter(|| {
            runtime.block_on(async {
                let body = client
                    .get(&camera)
                    .send()
                    .await
                    .expect("read camera state")
                    .error_for_status()
                    .expect("camera state response")
                    .bytes()
                    .await
                    .expect("read response body");
                black_box(body);
            });
        });
    });

    let ws = format!("ws://{addr}/api/v1/ws");
    let mut sockets = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(20),
            join_all((0..SUBSCRIBERS).map(|_| subscribe(&ws))),
        )
        .await
        .expect("connect all benchmark subscribers")
    });
    group.bench_function("ws_fanout_100", |b| {
        b.iter(|| {
            runtime.block_on(async {
                let id = Uuid::now_v7();
                let expected = id.to_string();
                core.emit_profile(ProfileEvent::Created(id));
                let frames = tokio::time::timeout(
                    Duration::from_secs(5),
                    join_all(sockets.iter_mut().map(next_frame)),
                )
                .await
                .expect("broadcast event to every subscriber");
                for frame in frames {
                    assert_eq!(frame["topic"], "profile.created");
                    assert_eq!(frame["data"]["id"], expected);
                }
            });
        });
    });

    group.finish();
    drop(sockets);
    core.request_shutdown();
    runtime.block_on(shutdown(&core, Duration::from_secs(5)));
}

criterion_group!(group, benches);
criterion_main!(group);
