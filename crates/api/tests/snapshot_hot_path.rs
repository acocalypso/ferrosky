// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Snapshot reads against a connected instrumented actor.

use std::{
    future::{Ready, ready},
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{Router, body::Body, extract::ConnectInfo, http::Request};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{
    CancellationToken,
    error::{DeviceError, DeviceResult},
    kind::DeviceKind,
};
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProperty, DeviceProvider, FocuserCaps,
    FocuserDriver, FocuserStatus, spawn_focuser,
};
use ferrosky_proto::FocuserStateDto;
use futures::future::{BoxFuture, join_all};
use http_body_util::BodyExt as _;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

const DEVICE_ID: &str = "counting:focuser";
const PATH: &str = "/api/v1/devices/focuser";
const POSITION: i32 = 1234;
const POLL_INTERVAL: Duration = Duration::from_secs(60);

struct CountingDriver(Arc<AtomicUsize>);

impl CountingDriver {
    fn record<T>(&self, result: DeviceResult<T>) -> Ready<DeviceResult<T>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ready(result)
    }
}

impl FocuserDriver for CountingDriver {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FocuserCaps>> + Send {
        self.record(Ok(FocuserCaps {
            absolute: true,
            max_step: 20_000,
            max_increment: 20_000,
            ..FocuserCaps::default()
        }))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<FocuserStatus>> + Send {
        self.record(Ok(FocuserStatus {
            position: POSITION,
            ..FocuserStatus::default()
        }))
    }

    fn move_to(&mut self, _position: i32) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Ok(()))
    }

    fn halt(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Ok(()))
    }

    fn set_temperature_compensation(
        &mut self,
        _enabled: bool,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Err(DeviceError::not_supported("temperature compensation")))
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        self.record(Ok(Vec::new()))
    }

    fn set_properties(
        &mut self,
        _values: serde_json::Map<String, serde_json::Value>,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        self.record(Err(DeviceError::not_supported("properties")))
    }
}

struct CountingProvider(Arc<AtomicUsize>);

impl DeviceProvider for CountingProvider {
    fn backend(&self) -> &'static str {
        "counting"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            Ok(if kind == DeviceKind::Focuser {
                vec![DeviceDescriptor::new(
                    DEVICE_ID,
                    "Counting focuser",
                    self.backend(),
                    kind,
                )]
            } else {
                Vec::new()
            })
        })
    }

    fn open(&self, mut ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            // Setup performs the first status read. Isolate the measured HTTP traffic from
            // periodic device polling without bypassing the normal actor.
            ctx.poll_interval = POLL_INTERVAL;
            let driver = CountingDriver(Arc::clone(&self.0));
            Ok(AnyHandle::Focuser(spawn_focuser(driver, ctx)))
        })
    }
}

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    calls: Arc<AtomicUsize>,
}

impl Rig {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("snapshot-hot-path");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig::default();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "snapshot-hot-path".to_owned(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        let calls = Arc::new(AtomicUsize::new(0));
        options
            .extra_providers
            .push(Arc::new(CountingProvider(Arc::clone(&calls))));
        let core = Core::start(options).await.unwrap();
        core.equipment()
            .connect(
                DeviceKind::Focuser,
                Some(DEVICE_ID),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "connection must call connect, capabilities and status"
        );
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            app,
            calls,
        }
    }

    async fn stop(self) {
        shutdown(&self.core, Duration::from_secs(5)).await;
        assert!(
            self.calls.load(Ordering::SeqCst) > 3,
            "shutdown must call the instrumented driver"
        );
    }
}

fn assert_snapshot(body: &[u8]) {
    let snapshot: FocuserStateDto = serde_json::from_slice(body).unwrap();
    assert!(snapshot.connected);
    assert_eq!(snapshot.device.unwrap().id, DEVICE_ID);
    assert!(snapshot.capabilities.unwrap().absolute);
    assert_eq!(snapshot.status.unwrap().position, i64::from(POSITION));
}

#[tokio::test]
async fn connected_snapshot_reads_do_not_call_the_driver() {
    let rig = Rig::start().await;
    let before = rig.calls.load(Ordering::SeqCst);
    for _ in 0..64 {
        let request = Request::get(PATH)
            .extension(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 48_000))))
            .body(Body::empty())
            .unwrap();
        let response = rig.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_snapshot(&response.into_body().collect().await.unwrap().to_bytes());
    }
    assert_eq!(rig.calls.load(Ordering::SeqCst), before);
    rig.stop().await;
}

async fn get_snapshot(client: &reqwest::Client, url: &str) {
    let response = client.get(url).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_snapshot(&response.bytes().await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "throughput acceptance requires an idle host"]
async fn serves_at_least_one_thousand_snapshots_per_second_without_driver_calls() {
    const CONCURRENCY: usize = 16;
    let rig = Rig::start().await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let svc = rig
        .app
        .clone()
        .into_make_service_with_connect_info::<SocketAddr>();
    let stop = rig.core.shutdown_token();
    let server = tokio::spawn(async move {
        axum::serve(listener, svc)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let url = format!("http://{addr}{PATH}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();

    let before = rig.calls.load(Ordering::SeqCst);
    join_all((0..CONCURRENCY).map(|_| get_snapshot(&client, &url))).await;

    let deadline = Instant::now() + Duration::from_secs(1);
    let counts = join_all((0..CONCURRENCY).map(|_| async {
        let mut completed = 0;
        while Instant::now() < deadline {
            get_snapshot(&client, &url).await;
            if Instant::now() <= deadline {
                completed += 1;
            }
        }
        completed
    }))
    .await;
    let completed: usize = counts.into_iter().sum();
    let added_calls = rig.calls.load(Ordering::SeqCst) - before;
    println!("{completed} validated snapshot GET/s, {added_calls} extra driver calls");
    assert!(
        completed >= 1_000,
        "only {completed} completed in one second"
    );
    assert_eq!(added_calls, 0);

    rig.stop().await;
    server.await.unwrap();
}
