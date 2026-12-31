// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device and motion routes through the assembled router, using simulators.

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::DaemonConfig,
    jobs::{JobOutcome, JobSpec, ResourceId},
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::{CancellationToken, error::DeviceResult, kind::DeviceKind};
use ferrosky_dev_sim::SimProvider;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceManager, DeviceProvider, ManagerConfig,
    claims::ClaimConfig,
};
use ferrosky_proto::{DeviceKindDto, Job, JobState};
use futures::future::BoxFuture;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

#[tokio::test]
async fn active_profile_equipment_jobs_follow_dependency_order() {
    let rig = Rig::new().await;
    let profile = rig.core.profiles().active();
    let devices = DeviceKindDto::ALL
        .into_iter()
        .map(|kind| {
            let id = match kind {
                DeviceKindDto::Mount => Some("sim:mount"),
                DeviceKindDto::Camera => Some("sim:camera"),
                _ => None,
            };
            (kind.json_name(), json!({ "deviceId": id }))
        })
        .collect::<serde_json::Map<_, _>>();
    rig.core
        .profiles()
        .patch_settings(profile.id, &json!({ "devices": devices }), None)
        .unwrap();
    let mut events = rig.core.bus().subscribe();
    let job = rig
        .request(
            Method::POST,
            "/profiles/active/equipment/connect",
            Value::Null,
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["result"]["slots"], json!(["mount", "camera"]));
    assert!(rig.core.equipment().mount().unwrap().is_connected());
    assert!(rig.core.equipment().camera().unwrap().is_connected());
    let job = rig
        .request(
            Method::POST,
            "/profiles/active/equipment/disconnect",
            Value::Null,
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let mut disconnected = Vec::new();
    while let Ok(entry) = events.try_recv() {
        if let ferrosky_app::Event::Equipment(ferrosky_equipment::EquipmentEvent::Disconnected {
            kind,
            ..
        }) = &entry.event
        {
            disconnected.push(*kind);
        }
    }
    assert_eq!(disconnected, [DeviceKind::Camera, DeviceKind::Mount]);
    assert!(rig.core.equipment().mount().is_none());
    assert!(rig.core.equipment().camera().is_none());
    assert_eq!(
        rig.core
            .profiles()
            .active()
            .settings
            .devices
            .mount
            .device_id
            .as_deref(),
        Some("sim:mount")
    );
    shutdown(&rig.core, Duration::from_secs(2)).await;
}

impl Rig {
    async fn new() -> Self {
        Self::start(false).await
    }

    async fn start(claim_sim_camera: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-devices");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            sim: (!claim_sim_camera).then(|| {
                json!({
                    "mount": { "slewRateDegS": 360.0, "flipSeconds": 0.25 },
                    "filterChangeSeconds": 0.01
                })
            }),
            ..DaemonConfig::default()
        };
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-devices".to_owned(),
                id: Uuid::now_v7(),
                port: 7420,
            },
        );
        options.sim = !claim_sim_camera;
        if claim_sim_camera {
            options
                .extra_providers
                .push(Arc::new(ClaimedSim(SimProvider::default())));
        }
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            app,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Value,
        wait: bool,
        status: StatusCode,
    ) -> Value {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 48_000))));
        let body = if body.is_null() {
            Body::empty()
        } else {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        };
        if wait {
            request = request.header("prefer", "wait=5");
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        assert_eq!(
            parts.status,
            status,
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        if status.is_client_error() || status.is_server_error() {
            assert_eq!(
                parts.headers[header::CONTENT_TYPE],
                "application/problem+json"
            );
        }
        serde_json::from_slice(&body).unwrap()
    }

    async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, Value::Null, false, StatusCode::OK)
            .await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.request(Method::POST, path, body, false, StatusCode::OK)
            .await
    }

    async fn post_job(&self, path: &str, body: Value) -> Job {
        assert_succeeded(
            self.request(Method::POST, path, body, true, StatusCode::OK)
                .await,
        )
    }

    async fn connect(&self, kind: &str) {
        let body = self
            .request(
                Method::PUT,
                &format!("/devices/{kind}/connection"),
                Value::Null,
                true,
                StatusCode::OK,
            )
            .await;
        assert_succeeded(body);
    }

    async fn stop(&self) {
        self.core.request_shutdown();
        shutdown(&self.core, Duration::from_secs(3)).await;
    }
}

fn assert_succeeded(value: Value) -> Job {
    let job: Job = serde_json::from_value(value).unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    job
}

#[tokio::test]
async fn observatory_commands_snapshots_and_events() {
    let rig = Rig::new().await;
    for kind in [
        "rotator",
        "dome",
        "flat-device",
        "switch",
        "weather",
        "safety-monitor",
    ] {
        let path = format!("/devices/{kind}/state");
        assert_eq!(rig.get(&path).await["connected"], false);
        rig.connect(kind).await;
        let state = rig.get(&path).await;
        assert_eq!(state, rig.get(&format!("/devices/{kind}")).await);
        assert!(state["status"].is_object(), "{kind}: {state}");
    }

    for (operation, arguments) in [
        ("rotator/move", json!({ "angleDeg": 4 })),
        ("rotator/move-mechanical", json!({ "angleDeg": 8 })),
        ("dome/shutter/open", Value::Null),
        ("dome/shutter/close", Value::Null),
        ("dome/slew", json!({ "azimuthDeg": 8 })),
        ("dome/park", Value::Null),
        ("dome/home", Value::Null),
        ("flat-device/cover/open", Value::Null),
        ("flat-device/cover/close", Value::Null),
    ] {
        rig.post_job(&format!("/devices/{operation}"), arguments)
            .await;
    }
    for (operation, arguments) in [
        ("rotator/sync", json!({ "angleDeg": 8 })),
        ("rotator/halt", Value::Null),
        ("dome/sync", json!({ "azimuthDeg": 4 })),
        ("dome/stop", Value::Null),
        ("flat-device/cover/halt", Value::Null),
    ] {
        assert!(rig.post(&format!("/devices/{operation}"), arguments).await["status"].is_object());
    }
    for (operation, arguments) in [
        ("rotator/reverse", json!({ "reversed": true })),
        ("flat-device/brightness", json!({ "brightness": 30 })),
        ("flat-device/light", json!({ "enabled": true })),
        ("switch/channels/power", json!({ "value": 0 })),
    ] {
        let state = rig
            .request(
                Method::PUT,
                &format!("/devices/{operation}"),
                arguments,
                false,
                StatusCode::OK,
            )
            .await;
        assert_eq!(state["connected"], true);
    }

    let invalid = rig
        .request(
            Method::POST,
            "/devices/dome/slew",
            json!({ "azimuthDeg": 360 }),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(invalid["code"], "validation-failed");
    let read_only = rig
        .request(
            Method::PUT,
            "/devices/switch/channels/voltage",
            json!({ "value": 12 }),
            false,
            StatusCode::NOT_IMPLEMENTED,
        )
        .await;
    assert_eq!(read_only["code"], "not-supported");
    assert_observatory_events(&rig).await;
    rig.request(
        Method::DELETE,
        "/devices/rotator/connection",
        Value::Null,
        false,
        StatusCode::OK,
    )
    .await;
    let setup = rig
        .request(
            Method::POST,
            "/devices/rotator/setup-dialog",
            Value::Null,
            true,
            StatusCode::NOT_IMPLEMENTED,
        )
        .await;
    assert_eq!(setup["code"], "not-supported");
    rig.stop().await;
}

async fn assert_observatory_events(rig: &Rig) {
    use ferrosky_proto::{
        DomeStateDto, FlatDeviceStateDto, RotatorStateDto, SafetyMonitorStateDto, SwitchStateDto,
        WeatherStateDto,
    };

    let topics =
        "rotator.state,dome.state,flatDevice.state,switch.changed,weather.state,safety.changed";
    let events = rig
        .get(&format!("/events?topics={topics}&limit=1000"))
        .await;
    let events = events["events"].as_array().unwrap();
    for topic in topics.split(',') {
        let event = events
            .iter()
            .find(|event| event["topic"] == topic && event["data"]["connected"] == true)
            .unwrap_or_else(|| panic!("no connected state event for {topic}"));
        let data = event["data"].clone();
        match topic {
            "rotator.state" => assert!(serde_json::from_value::<RotatorStateDto>(data).is_ok()),
            "dome.state" => assert!(serde_json::from_value::<DomeStateDto>(data).is_ok()),
            "flatDevice.state" => {
                assert!(serde_json::from_value::<FlatDeviceStateDto>(data).is_ok());
            }
            "switch.changed" => assert!(serde_json::from_value::<SwitchStateDto>(data).is_ok()),
            "weather.state" => assert!(serde_json::from_value::<WeatherStateDto>(data).is_ok()),
            "safety.changed" => {
                assert!(serde_json::from_value::<SafetyMonitorStateDto>(data).is_ok());
            }
            _ => unreachable!(),
        }
    }
}

struct ClaimedSim(SimProvider);

impl DeviceProvider for ClaimedSim {
    fn backend(&self) -> &str {
        self.0.backend()
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        self.0.discover(kind)
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        matches!(
            descriptor.kind,
            DeviceKind::Camera | DeviceKind::GuideCamera
        )
        .then(|| "test:shared-camera".to_owned())
    }

    fn open(&self, context: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        self.0.open(context)
    }
}

#[tokio::test]
async fn device_claim_conflict_uses_problem_details() {
    let rig = Rig::start(true).await;
    let holder = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            rig.core.paths().claim_runtime.join("device-locks"),
            "rig-b",
        )),
        ..ManagerConfig::default()
    });
    holder.register_provider(Arc::new(ClaimedSim(SimProvider::default())));
    holder
        .connect(
            DeviceKind::Camera,
            Some("sim:camera"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    let owner = json!({"instance": "rig-b", "pid": std::process::id()});
    let connection = "/devices/guide-camera/connection";
    let available = "/devices/guide-camera/available";
    let body = json!({"deviceId": "sim:guide-camera"});
    assert_eq!(rig.get(available).await["items"], json!([]));
    for wait in [true, false] {
        let problem = rig
            .request(
                Method::PUT,
                connection,
                body.clone(),
                wait,
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(problem["code"], "device-claimed");
        assert_eq!(problem["status"], 409);
        assert_eq!(problem["claimedBy"], owner);
    }
    assert_eq!(rig.get(available).await["items"][0]["claimedBy"], owner);

    let job = rig
        .request(
            Method::PUT,
            "/devices/camera/connection",
            json!({"deviceId": "sim:camera"}),
            false,
            StatusCode::ACCEPTED,
        )
        .await;
    let job_id = serde_json::from_value(job["id"].clone()).unwrap();
    rig.core
        .jobs()
        .wait(job_id, Duration::from_secs(5))
        .await
        .unwrap();
    let job = rig.get(&format!("/jobs/{job_id}")).await;
    assert_eq!(job["state"], "failed");
    assert_eq!(job["error"]["code"], "device-claimed");
    assert_eq!(job["error"]["claimedBy"], owner);

    holder.disconnect(DeviceKind::Camera).await.unwrap();
    assert!(rig.get(available).await["items"][0]["claimedBy"].is_null());
    assert_succeeded(
        rig.request(Method::PUT, connection, body, true, StatusCode::OK)
            .await,
    );
    rig.stop().await;
}

#[tokio::test]
async fn discovery_connection_and_driver_properties() {
    let rig = Rig::new().await;
    let summary = rig.get("/devices").await;
    assert_eq!(summary.as_object().unwrap().len(), DeviceKindDto::ALL.len());
    for kind in DeviceKindDto::ALL {
        let state = rig.get(&format!("/devices/{}", kind.path())).await;
        assert_eq!(state["kind"], kind.json_name());
        assert_eq!(state["connected"], false);
        assert!(state["status"].is_null());
        assert!(state["capabilities"].is_null());
    }
    assert_eq!(
        rig.get("/devices/guider/available").await["items"],
        json!([])
    );
    for (method, suffix) in [
        (Method::GET, ""),
        (Method::GET, "/available"),
        (Method::POST, "/rescan"),
        (Method::PUT, "/connection"),
        (Method::DELETE, "/connection"),
        (Method::GET, "/properties"),
    ] {
        let body = rig
            .request(
                method,
                &format!("/devices/typo{suffix}"),
                Value::Null,
                false,
                StatusCode::NOT_FOUND,
            )
            .await;
        assert_eq!(body["code"], "device-not-found");
    }
    let discovered = rig
        .request(
            Method::POST,
            "/devices/camera/rescan",
            Value::Null,
            false,
            StatusCode::OK,
        )
        .await;
    assert_eq!(discovered["items"][0]["id"], "sim:camera");
    assert_eq!(rig.get("/devices/camera/available").await, discovered);
    rig.connect("camera").await;
    assert_eq!(rig.get("/devices").await["camera"]["state"], "idle");
    let other = rig
        .request(
            Method::PUT,
            "/devices/camera/connection",
            json!({"deviceId":"sim:other"}),
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(other["code"], "already-connected");
    let properties = "/devices/camera/properties";
    let initial = rig.get(properties).await;
    let invalid = rig
        .request(
            Method::PATCH,
            properties,
            json!({"fanSpeed":2,"unknown":3}),
            false,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(invalid["code"], "validation-failed");
    assert_eq!(rig.get(properties).await, initial);
    let updated = rig
        .request(
            Method::PATCH,
            properties,
            json!({"fanSpeed":2}),
            false,
            StatusCode::OK,
        )
        .await;
    assert_eq!(updated["items"][0]["value"], 2);
    let disconnected = rig
        .request(
            Method::DELETE,
            "/devices/camera/connection",
            Value::Null,
            false,
            StatusCode::OK,
        )
        .await;
    assert_eq!(disconnected["connected"], false);
    let missing = rig
        .request(
            Method::GET,
            properties,
            Value::Null,
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(missing["code"], "not-connected");
    rig.stop().await;
}

#[tokio::test]
async fn alpaca_direct_hosts_follow_the_active_profile() {
    let rig = Rig::new().await;
    let path = "/devices/alpaca/hosts";
    let profiles = rig.core.profiles();
    let first = profiles.active().id;
    let requested = json!({
        "profileId": first,
        "urls": ["scope.local:11111", "http://[::1]:11112/"]
    });
    assert_eq!(rig.get(path).await["urls"], json!([]));
    assert_eq!(
        rig.request(Method::PUT, path, requested.clone(), false, StatusCode::OK)
            .await,
        requested
    );
    assert_eq!(profiles.active().settings.alpaca_hosts.len(), 2);

    let invalid = rig
        .request(
            Method::PUT,
            path,
            json!({"profileId": first, "urls": ["ftp://scope.local/"]}),
            false,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    assert_eq!(invalid["errors"][0]["pointer"], "/urls/0");
    assert_eq!(rig.get(path).await, requested);

    let second = profiles.create("Travel rig", None).unwrap();
    profiles.activate(second.id).unwrap();
    assert_eq!(rig.get(path).await["urls"], json!([]));
    rig.request(
        Method::PUT,
        path,
        json!({"profileId": first, "urls": []}),
        false,
        StatusCode::CONFLICT,
    )
    .await;
    profiles.activate(first).unwrap();
    assert_eq!(rig.get(path).await, requested);
    rig.stop().await;
}

#[tokio::test]
async fn omitted_device_id_follows_active_settings() {
    let rig = Rig::new().await;
    let store = rig.core.profiles();
    store
        .patch_settings(
            store.active().id,
            &json!({"devices":{"camera":{"deviceId":"sim:missing"}}}),
            None,
        )
        .unwrap();
    assert_eq!(
        rig.get("/devices").await["camera"]["deviceId"],
        "sim:missing"
    );
    let result = rig
        .request(
            Method::PUT,
            "/devices/camera/connection",
            Value::Null,
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(result["state"], "failed");
    assert_eq!(result["error"]["code"], "not-found");
    rig.stop().await;
}

#[tokio::test]
async fn mount_actions_require_a_connection() {
    let rig = Rig::new().await;
    let target = json!({"target":{"raDeg":10.7,"decDeg":41.3}});
    for (method, action, body) in [
        (Method::POST, "slew", target.clone()),
        (Method::POST, "sync", target.clone()),
        (Method::POST, "park", Value::Null),
        (Method::POST, "unpark", Value::Null),
        (Method::POST, "home", Value::Null),
        (Method::POST, "flip", Value::Null),
        (Method::POST, "stop", Value::Null),
        (Method::POST, "park-position", Value::Null),
        (
            Method::POST,
            "pulse",
            json!({"direction":"north","durationS":0.01}),
        ),
        (Method::PUT, "tracking", json!({"mode":"sidereal"})),
    ] {
        let problem = rig
            .request(
                method,
                &format!("/devices/mount/{action}"),
                body,
                false,
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(problem["code"], "not-connected");
    }
    rig.stop().await;
}

#[tokio::test]
async fn mount_slew_preserves_other_mount_jobs() {
    let rig = Rig::new().await;
    rig.connect("mount").await;
    let blocker = rig
        .core
        .jobs()
        .spawn(
            JobSpec {
                kind: "mount.park",
                resources: vec![ResourceId("mount")],
                preempt: false,
            },
            |ctx| async move {
                ctx.token.cancelled().await;
                JobOutcome::Cancelled
            },
        )
        .unwrap();
    let target = json!({"target":{"raDeg":10.7,"decDeg":41.3}});
    let busy = rig
        .request(
            Method::POST,
            "/devices/mount/slew",
            target,
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(busy["blockingJobId"], blocker.id.to_string());
    assert_eq!(
        rig.core.jobs().get(blocker.id).unwrap().state,
        ferrosky_app::jobs::JobStateKind::Running
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_guarded_slew_is_refused_below_the_horizon() {
    let rig = Rig::new().await;
    rig.connect("mount").await;
    let refused = rig
        .request(
            Method::POST,
            "/devices/mount/slew",
            json!({"altAz":{"altDeg":-10.0,"azDeg":180.0},"guard":true}),
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(refused["reason"], "slew-below-horizon");
    assert_eq!(
        refused["reasonArgs"],
        json!({"altitudeDeg":"-10.0","horizonDeg":"0.0"})
    );
    // The celestial south pole never rises at the example site.
    let refused = rig
        .request(
            Method::POST,
            "/devices/mount/slew",
            json!({"target":{"raDeg":0.0,"decDeg":-89.0},"guard":true}),
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(refused["reason"], "slew-below-horizon");
    // Centering moves the mount too.
    let refused = rig
        .request(
            Method::POST,
            "/observatory/center",
            json!({"target":{"raDeg":0.0,"decDeg":-89.0},"capture":{"exposureS":1.0},"guard":true}),
            false,
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(refused["reason"], "slew-below-horizon");
    rig.post_job(
        "/devices/mount/slew",
        json!({"altAz":{"altDeg":60.0,"azDeg":180.0},"guard":true}),
    )
    .await;
    rig.stop().await;
}

#[tokio::test]
async fn mount_slew_sync_flip_tracking_and_pulse() {
    let rig = Rig::new().await;
    rig.connect("mount").await;
    let target = json!({"target":{"raDeg":10.7,"decDeg":41.3}});
    let synced = rig.post("/devices/mount/sync", target.clone()).await;
    assert_eq!(synced["status"]["coordinatesJ2000"]["epoch"], "j2000");
    let flip = rig.post_job("/devices/mount/flip", Value::Null).await;
    assert_eq!(flip.result.unwrap()["flipped"], true);
    rig.post_job("/devices/mount/slew", target).await;
    let tracking = rig
        .request(
            Method::PUT,
            "/devices/mount/tracking",
            json!({"mode":"sidereal"}),
            false,
            StatusCode::OK,
        )
        .await;
    assert_eq!(tracking["status"]["tracking"], true);
    let pulse = rig
        .post(
            "/devices/mount/pulse",
            json!({"direction":"north","durationS":0.01}),
        )
        .await;
    assert_eq!(pulse["status"]["pulseGuiding"], false);
    rig.stop().await;
}

#[tokio::test]
async fn a_comet_rate_ends_with_a_mode_change_and_another_target() {
    let rig = Rig::new().await;
    rig.connect("mount").await;
    let target = json!({"target":{"raDeg":10.7,"decDeg":41.3}});
    rig.post("/devices/mount/sync", target.clone()).await;
    let put = |path: &'static str, body: Value, status: StatusCode| {
        rig.request(Method::PUT, path, body, false, status)
    };
    let rate = json!({"raArcsecPerS":0.02,"decArcsecPerS":-0.01});
    let set = || {
        put(
            "/devices/mount/tracking-offset",
            rate.clone(),
            StatusCode::OK,
        )
    };
    let offset = |state: &Value| state["status"]["trackingOffset"].clone();

    // Setting it starts sidereal tracking.
    put(
        "/devices/mount/tracking",
        json!({"mode":"stopped"}),
        StatusCode::OK,
    )
    .await;
    let state = set().await;
    assert_eq!(state["capabilities"]["canSetTrackingOffset"], true);
    assert_eq!(state["status"]["trackingMode"], "sidereal");
    assert_eq!(offset(&state), rate);

    // The same mode again is a change of mind too.
    let state = put(
        "/devices/mount/tracking",
        json!({"mode":"sidereal"}),
        StatusCode::OK,
    )
    .await;
    assert!(offset(&state).is_null());

    // A goto next to where the mount points keeps it, one elsewhere ends it.
    set().await;
    rig.post_job("/devices/mount/slew", target).await;
    assert_eq!(offset(&rig.get("/devices/mount").await), rate);
    rig.post_job(
        "/devices/mount/slew",
        json!({"target":{"raDeg":40.0,"decDeg":20.0}}),
    )
    .await;
    assert!(offset(&rig.get("/devices/mount").await).is_null());

    let refused = put(
        "/devices/mount/tracking-offset",
        json!({"raArcsecPerS":2000.0,"decArcsecPerS":0.0}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(refused["reason"], "mount-tracking-offset-range");
    rig.stop().await;
}

#[tokio::test]
async fn mount_parking_stopping_and_homing() {
    let rig = Rig::new().await;
    rig.connect("mount").await;
    rig.post("/devices/mount/park-position", Value::Null).await;
    rig.post_job("/devices/mount/park", Value::Null).await;
    let parked = rig.post("/devices/mount/park", Value::Null).await;
    assert_eq!(parked["status"]["atPark"], true);
    assert_eq!(
        rig.request(
            Method::POST,
            "/devices/mount/slew",
            json!({"target":{"raDeg":10.7,"decDeg":41.3}}),
            false,
            StatusCode::CONFLICT
        )
        .await["code"],
        "invalid-state"
    );
    let stop = rig.post("/devices/mount/stop", Value::Null).await;
    assert_eq!(stop["status"]["slewing"], false);
    let unpark = rig.post("/devices/mount/unpark", Value::Null).await;
    assert_eq!(unpark["status"]["atPark"], false);
    rig.post_job("/devices/mount/home", Value::Null).await;
    assert_eq!(
        rig.post("/devices/mount/home", Value::Null).await["status"]["atHome"],
        true
    );
    rig.stop().await;
}

/// The simulator is sharp at 50000. The planned sweep stops well before it.
#[tokio::test(flavor = "multi_thread")]
async fn autofocus_goes_on_when_the_best_focus_is_near_the_end_of_the_sweep() {
    let rig = Rig::new().await;
    rig.connect("camera").await;
    rig.connect("focuser").await;
    rig.post_job("/devices/focuser/move", json!({"position": 49700}))
        .await;
    rig.request(
        Method::POST,
        "/autofocus/runs",
        json!({
            // Sample the central minimum at full resolution. At 2x2 the three
            // sharpest samples can be indistinguishable with Hocus Focus.
            "exposureS": 2.0,
            "binning": 1,
            "options": {"stepSize": 100, "samples": 5, "stepPreviews": false}
        }),
        false,
        StatusCode::ACCEPTED,
    )
    .await;
    let report = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let reports = rig.get("/autofocus/reports").await;
            if let Some(report) = reports["items"].get(0) {
                break report.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(report["outcome"]["status"], "succeeded", "{report}");
    let steps = report["steps"].as_array().unwrap();
    assert!(steps.len() > 5, "{report}");
    let position = report["finalPosition"].as_i64().unwrap();
    assert!((49_900..=50_100).contains(&position), "{report}");
    rig.stop().await;
}

#[tokio::test]
async fn filter_list_selection_focus_offset_and_halt() {
    let rig = Rig::new().await;
    let select = "/devices/filter-wheel/select";
    let list = "/devices/filter-wheel/filters";
    let move_path = "/devices/focuser/move";
    let halt = "/devices/focuser/halt";
    let comp = "/devices/focuser/temperature-compensation";
    assert_eq!(rig.get(list).await, json!([]));
    for (method, path, body) in [
        (Method::POST, select, json!({"slot":0})),
        (Method::POST, move_path, json!({"delta":1})),
        (Method::POST, halt, Value::Null),
        (Method::PUT, comp, json!({"enabled":true})),
    ] {
        assert_eq!(
            rig.request(method, path, body, false, StatusCode::CONFLICT)
                .await["code"],
            "not-connected"
        );
    }
    rig.connect("filter-wheel").await;
    rig.connect("focuser").await;
    let listing = rig.get(list).await;
    let filter = &listing[4];
    assert_eq!(filter["name"], "Ha");
    assert_eq!(listing[0]["current"], true);
    let job = rig
        .request(
            Method::POST,
            select,
            json!({"filter":filter["id"]}),
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(assert_succeeded(job).result.unwrap()["focusDelta"], 30);
    let state = rig.get("/devices/filter-wheel").await;
    assert_eq!(state["status"]["filterId"], filter["id"]);
    assert_eq!(rig.get(list).await[4]["current"], true);
    assert_eq!(
        rig.get("/devices/focuser").await["status"]["position"],
        50_030
    );
    let moved = rig
        .request(
            Method::POST,
            move_path,
            json!({"delta":-5}),
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(assert_succeeded(moved).result.unwrap()["position"], 50_025);
    let moving = rig
        .request(
            Method::POST,
            move_path,
            json!({"position":0}),
            false,
            StatusCode::ACCEPTED,
        )
        .await;
    let stopped = rig
        .request(Method::POST, halt, Value::Null, false, StatusCode::OK)
        .await;
    assert_eq!(stopped["status"]["moving"], false);
    let path = format!("/jobs/{}", moving["id"].as_str().unwrap());
    let cancelled = rig
        .request(Method::GET, &path, Value::Null, true, StatusCode::OK)
        .await;
    assert_eq!(cancelled["state"], "cancelled");
    let compensated = rig
        .request(
            Method::PUT,
            comp,
            json!({"enabled":true}),
            false,
            StatusCode::OK,
        )
        .await;
    assert_eq!(compensated["status"]["temperatureCompensation"], true);
    rig.stop().await;
}

#[tokio::test]
async fn an_own_name_shows_up_everywhere_but_not_as_the_name_of_the_driver() {
    let rig = Rig::new().await;
    let camera = "/devices/camera";
    let rescan = format!("{camera}/rescan");
    let found = rig.post(&rescan, Value::Null).await["items"][0].clone();
    assert_eq!(found["displayName"], found["name"]);
    assert!(found.get("renamed").is_none());

    let name = |name: Value| json!({"deviceId": "sim:camera", "name": name});
    let set = async |body: Value, status| {
        rig.request(Method::PUT, "/devices/names", body, false, status)
            .await
    };
    let names = set(name(json!(" Wide field ")), StatusCode::OK).await;
    assert_eq!(names, json!({"names": {"sim:camera": "Wide field"}}));
    assert_eq!(rig.get("/devices/names").await, names);
    rig.connect("camera").await;
    let available = rig.get("/devices/camera/available").await["items"][0].clone();
    let state = rig.get(camera).await["device"].clone();
    let summary = rig.get("/devices").await["camera"].clone();
    for place in [available, state, summary] {
        assert_eq!(place["displayName"], "Wide field", "{place}");
        assert_eq!(place["name"], found["name"], "{place}");
        assert_eq!(place["renamed"], true, "{place}");
    }

    let long = set(
        name(json!("x".repeat(65))),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(long["reason"], "device-name-invalid");
    assert_eq!(long["reasonArgs"]["max"], "64");
    set(name(Value::Null), StatusCode::OK).await;
    assert_eq!(
        rig.get("/devices").await["camera"]["displayName"],
        found["name"]
    );
    rig.stop().await;
}

#[tokio::test]
async fn an_unknown_device_has_a_reason() {
    let rig = Rig::new().await;
    let job = rig
        .request(
            Method::PUT,
            "/devices/mount/connection",
            json!({"deviceId": "nothing:here"}),
            true,
            StatusCode::OK,
        )
        .await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"]["reason"], "device-not-found", "{job}");
    rig.stop().await;
}
