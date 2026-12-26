// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `POST /observatory/stop` and `POST /observatory/secure` through the in-process router with
//! the simulator: a running sequence, a mount, a dome and a flat cover.

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::DaemonConfig,
    jobs::{JobStateKind, ResourceId},
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::state::{CoverState, ShutterState};
use ferrosky_proto::Scope;
use ferrosky_sequencer::{Node, SequenceDoc};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
    admin: String,
}

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-observatory");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.security.trust_loopback = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({
            "camera": {"width": 128, "height": 96},
            "safety": {"unsafeFlagFile": root.path().join("unsafe.flag")},
        }));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-observatory".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            root,
            core,
            app,
            admin: format!("Bearer {}", admin.unwrap()),
        }
    }

    fn token(&self, scope: Scope) -> String {
        format!(
            "Bearer {}",
            self.core.tokens().create("reader", scope, None).unwrap()
        )
    }

    async fn call(
        &self,
        auth: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, auth)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45000))));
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

    async fn admin(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(&self.admin.clone(), method, path, body).await
    }

    async fn connect(&self, kinds: &[DeviceKind]) {
        for kind in kinds {
            let job = self.core.connect_job(*kind, None).unwrap();
            let done = self
                .core
                .jobs()
                .wait(job.id, Duration::from_secs(10))
                .await
                .unwrap();
            assert_eq!(done.state, JobStateKind::Succeeded, "{kind:?}: {done:?}");
        }
    }

    async fn finished(&self, id: &str) -> Value {
        let id: Uuid = id.parse().unwrap();
        self.core
            .jobs()
            .wait(id, Duration::from_secs(30))
            .await
            .unwrap();
        self.admin(Method::GET, &format!("/jobs/{id}"), None)
            .await
            .1
    }

    /// Switch interlocks of the active profile on.
    fn interlocks(&self, rules: &Value) {
        self.core
            .profiles()
            .patch_settings(
                self.core.profiles().active().id,
                &json!({ "domeSafety": rules }),
                None,
            )
            .unwrap();
    }

    /// Let the simulated safety monitor report `safe` and wait until the daemon knows.
    async fn weather(&self, safe: bool) {
        let flag = self.root.path().join("unsafe.flag");
        if safe {
            let _ = std::fs::remove_file(&flag);
        } else {
            std::fs::write(&flag, b"unsafe").unwrap();
        }
        let monitor = self.core.equipment().safety_monitor().unwrap();
        self.until("the safety monitor", || {
            monitor.state().status.and_then(|status| status.safe) == Some(safe)
        })
        .await;
    }

    async fn until(&self, what: &str, reached: impl Fn() -> bool) {
        let wait = async {
            while !reached() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| panic!("{what} did not get there"));
    }

    fn shutter(&self) -> Option<ShutterState> {
        let dome = self.core.equipment().dome().unwrap();
        dome.state().status.unwrap().shutter
    }

    async fn refused(&self, path: &str, reason: &str) {
        let (status, problem) = self.admin(Method::POST, path, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {problem}");
        assert_eq!(problem["reason"], reason, "{path}: {problem}");
    }

    async fn moves(&self, path: &str) {
        let (status, job) = self.admin(Method::POST, path, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{path}: {job}");
        let done = self.finished(job["id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "succeeded", "{path}: {done}");
    }

    /// Run a sequence of one step to its end and return the job.
    async fn run_step(&self, kind: &str) -> Value {
        let mut root = Node::new("container.sequential");
        root.items = vec![Node::new(kind)];
        let doc = SequenceDoc::new(root);
        let (status, loaded) = self
            .admin(Method::POST, "/sequencer/load", Some(json!(doc)))
            .await;
        assert_eq!(status, StatusCode::OK, "{loaded}");
        let (status, job) = self
            .admin(Method::POST, "/sequencer/start", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        self.finished(job["id"].as_str().unwrap()).await
    }

    /// Load and start a sequence that waits for a minute.
    async fn start_waiting_sequence(&self) -> Value {
        let mut wait = Node::new("utility.wait");
        wait.params.insert("durationS".into(), json!(60.0));
        let mut root = Node::new("container.sequential");
        root.items = vec![wait];
        let doc = SequenceDoc::new(root);
        let (status, _) = self
            .admin(Method::POST, "/sequencer/load", Some(json!(doc)))
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, job) = self
            .admin(Method::POST, "/sequencer/start", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        job
    }

    fn running_jobs(&self) -> Vec<String> {
        [JobStateKind::Running, JobStateKind::Queued]
            .into_iter()
            .flat_map(|state| self.core.jobs().list(Some(state), None))
            .map(|job| job.kind.to_owned())
            .collect()
    }
}

fn step<'a>(job: &'a Value, name: &str) -> &'a Value {
    job["result"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step"] == name)
        .unwrap_or_else(|| panic!("no step {name} in {job}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn secure_parks_closes_and_stops_a_running_sequence() {
    let rig = Rig::new().await;
    rig.connect(&[
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::Dome,
        DeviceKind::FlatDevice,
    ])
    .await;
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let dome = rig.core.equipment().dome().unwrap();
    let cancel = ferrosky_core::CancellationToken::new();
    dome.open_shutter(&cancel).await.unwrap();
    let flat = rig.core.equipment().flat_device().unwrap();
    flat.open_cover(&cancel).await.unwrap();

    let sequence = rig.start_waiting_sequence().await;
    assert!(
        rig.core
            .jobs()
            .holder(&ResourceId("sequencer"))
            .is_some_and(|id| id.to_string() == sequence["id"].as_str().unwrap())
    );

    let (status, secure) = rig
        .admin(Method::POST, "/observatory/secure", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{secure}");
    assert_eq!(secure["kind"], "observatory.secure");
    // A slew requested meanwhile is refused and names the job that holds the mount.
    let (status, refused) = rig
        .admin(
            Method::POST,
            "/devices/mount/slew",
            Some(json!({"target": {"raDeg": 10.0, "decDeg": 20.0}})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["blockingJobId"], secure["id"]);

    // A second secure request returns the job that runs.
    let (status, again) = rig
        .admin(Method::POST, "/observatory/secure", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{again}");
    assert_eq!(again["id"], secure["id"]);

    let done = rig.finished(secure["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(step(&done, "stop_sequence")["status"], "done");
    assert_eq!(step(&done, "park_mount")["status"], "done");
    assert_eq!(step(&done, "close_dome")["status"], "done");
    assert_eq!(step(&done, "close_cover")["status"], "done");
    assert_eq!(step(&done, "warm_camera")["status"], "skipped");
    assert_eq!(step(&done, "stop_guiding")["status"], "skipped");

    assert!(mount.state().status.unwrap().at_park);
    assert_eq!(
        dome.state().status.unwrap().shutter,
        Some(ShutterState::Closed)
    );
    assert_eq!(flat.state().status.unwrap().cover, Some(CoverState::Closed));
    assert!(rig.running_jobs().is_empty(), "{:?}", rig.running_jobs());
    let sequence_job = rig
        .core
        .jobs()
        .get(sequence["id"].as_str().unwrap().parse().unwrap())
        .unwrap();
    assert_eq!(sequence_job.state, JobStateKind::Cancelled);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn secure_skips_devices_that_are_not_connected() {
    let rig = Rig::new().await;
    let (status, secure) = rig
        .admin(
            Method::POST,
            "/observatory/secure",
            Some(json!({"warmCamera": true})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{secure}");
    let done = rig.finished(secure["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    for name in [
        "stop_sequence",
        "stop_polar_adjuster",
        "park_mount",
        "close_dome",
        "park_dome",
        "close_cover",
        "warm_camera",
    ] {
        assert_eq!(step(&done, name)["status"], "skipped", "{name}: {done}");
    }
    assert_eq!(done["resources"].as_array().unwrap().len(), 16);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_cancels_the_sequence_and_halts_a_slew() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Camera, DeviceKind::Mount]).await;
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let sequence = rig.start_waiting_sequence().await;
    let (status, slew) = rig
        .admin(
            Method::POST,
            "/devices/mount/slew",
            Some(json!({"altAz": {"altDeg": 60.0, "azDeg": 200.0}})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{slew}");

    let (status, stop) = rig.admin(Method::POST, "/observatory/stop", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{stop}");
    assert_eq!(stop["kind"], "observatory.stop");
    let done = rig.finished(stop["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(step(&done, "stop_sequence")["status"], "done");
    assert_eq!(step(&done, "cancel_jobs")["status"], "done");

    for id in [&sequence["id"], &slew["id"]] {
        let job = rig
            .core
            .jobs()
            .get(id.as_str().unwrap().parse().unwrap())
            .unwrap();
        assert_eq!(job.state, JobStateKind::Cancelled, "{job:?}");
    }
    assert!(!mount.state().status.unwrap().slewing);
    assert_eq!(rig.running_jobs().len(), 0);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

const NIGHT: [DeviceKind; 4] = [
    DeviceKind::Mount,
    DeviceKind::Dome,
    DeviceKind::FlatDevice,
    DeviceKind::SafetyMonitor,
];

async fn open(rig: &Rig, body: Value) -> Value {
    let (status, job) = rig
        .admin(Method::POST, "/observatory/open", Some(body))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "observatory.open");
    rig.finished(job["id"].as_str().unwrap()).await
}

async fn following(rig: &Rig) -> bool {
    let (status, dome) = rig.admin(Method::GET, "/devices/dome", None).await;
    assert_eq!(status, StatusCode::OK, "{dome}");
    dome["status"]["following"].as_bool().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn open_prepares_the_night_and_secure_ends_it() {
    let rig = Rig::new().await;
    rig.connect(&NIGHT).await;
    let cancel = ferrosky_core::CancellationToken::new();
    let mount = rig.core.equipment().mount().unwrap();
    mount.park(&cancel).await.unwrap();
    let done = open(&rig, json!({})).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    for name in [
        "check_safety",
        "open_dome",
        "unpark_mount",
        "start_tracking",
        "follow_dome",
        "open_cover",
    ] {
        assert_eq!(step(&done, name)["status"], "done", "{name}: {done}");
    }
    assert_eq!(step(&done, "cool_camera")["status"], "skipped");
    let equipment = rig.core.equipment();
    let mount = equipment.mount().unwrap().state().status.unwrap();
    assert!(mount.tracking && !mount.at_park);
    assert_eq!(
        equipment.dome().unwrap().state().status.unwrap().shutter,
        Some(ShutterState::Open)
    );
    assert!(following(&rig).await);

    // A second call finds everything in place.
    let again = open(&rig, json!({})).await;
    assert_eq!(again["state"], "succeeded", "{again}");
    assert_eq!(step(&again, "unpark_mount")["status"], "skipped");

    let (_, secure) = rig
        .admin(Method::POST, "/observatory/secure", Some(json!({})))
        .await;
    let secured = rig.finished(secure["id"].as_str().unwrap()).await;
    assert_eq!(secured["state"], "succeeded", "{secured}");
    assert!(!following(&rig).await);
    assert!(rig.running_jobs().is_empty(), "{:?}", rig.running_jobs());

    // The next night starts with a parked dome: following takes it out of its park position.
    assert_eq!(
        equipment.dome().unwrap().state().status.unwrap().at_park,
        Some(true)
    );
    let next = open(&rig, json!({})).await;
    assert_eq!(next["state"], "succeeded", "{next}");
    let (status, slew) = rig
        .admin(
            Method::POST,
            "/devices/mount/slew",
            Some(json!({"altAz": {"altDeg": 40.0, "azDeg": 150.0}})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{slew}");
    let left = async {
        while equipment.dome().unwrap().state().status.unwrap().at_park == Some(true) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), left)
        .await
        .expect("the dome left its park position");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn open_ends_before_the_dome_without_the_chosen_safety_monitor() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Mount, DeviceKind::Dome]).await;
    rig.core
        .profiles()
        .patch_settings(
            rig.core.profiles().active().id,
            &json!({"devices": {"safetyMonitor": {"deviceId": "sim:safety-monitor"}}}),
            None,
        )
        .unwrap();
    let done = open(&rig, json!({})).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["reason"], "observatory-step-failed", "{done}");
    let dome = rig.core.equipment().dome().unwrap();
    assert_ne!(
        dome.state().status.unwrap().shutter,
        Some(ShutterState::Open)
    );
    assert!(!following(&rig).await);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_switches_dome_following() {
    let rig = Rig::new().await;
    let path = "/devices/dome/following";
    let (status, problem) = rig
        .admin(Method::PUT, path, Some(json!({"enabled": true})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "no-device-connected");

    rig.connect(&[DeviceKind::Mount, DeviceKind::Dome]).await;
    for enabled in [true, true, false, false] {
        let (status, dome) = rig
            .admin(Method::PUT, path, Some(json!({"enabled": enabled})))
            .await;
        assert_eq!(status, StatusCode::OK, "{dome}");
        assert_eq!(dome["status"]["following"], enabled);
    }
    assert!(rig.running_jobs().is_empty(), "{:?}", rig.running_jobs());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_routes_need_the_control_scope() {
    let rig = Rig::new().await;
    let reader = rig.token(Scope::Read);
    for path in [
        "/observatory/open",
        "/observatory/stop",
        "/observatory/secure",
    ] {
        let (status, problem) = rig.call(&reader, Method::POST, path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {problem}");
        assert_eq!(problem["reason"], "auth-scope-required");
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

const OPEN: &str = "/devices/dome/shutter/open";
const CLOSE: &str = "/devices/dome/shutter/close";
const UNPARK: &str = "/devices/mount/unpark";

#[tokio::test(flavor = "multi_thread")]
async fn the_dome_stays_closed_while_it_is_unsafe() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Dome]).await;
    rig.interlocks(&json!({"requireSafetyMonitor": true}));
    rig.refused(OPEN, "dome-open-without-safety-monitor").await;
    rig.connect(&[DeviceKind::SafetyMonitor]).await;
    rig.weather(false).await;
    // An unsafe report prevents opening without any setting.
    rig.interlocks(&json!({"requireSafetyMonitor": false}));
    rig.refused(OPEN, "dome-open-unsafe").await;
    rig.run_step("dome.openDomeShutter").await;
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    // Closing needs no safe weather, and a closed dome is left alone.
    rig.moves(CLOSE).await;
    rig.weather(true).await;
    rig.moves(OPEN).await;
    assert_eq!(rig.shutter(), Some(ShutterState::Open));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_low_roof_moves_only_over_a_parked_mount() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Dome]).await;
    rig.interlocks(&json!({"requireParkedMount": true, "requireOpenToUnpark": true}));
    rig.refused(OPEN, "dome-mount-not-connected").await;
    rig.connect(&[DeviceKind::Mount]).await;
    let mount = rig.core.equipment().mount().unwrap();
    let cancel = ferrosky_core::CancellationToken::new();
    mount.unpark().await.unwrap();
    rig.refused(OPEN, "dome-mount-not-parked").await;
    mount.park(&cancel).await.unwrap();

    rig.refused(UNPARK, "mount-unpark-shutter-closed").await;
    rig.run_step("mount.unpark").await;
    assert!(mount.state().status.unwrap().at_park);

    rig.moves(OPEN).await;
    let (status, state) = rig.admin(Method::POST, UNPARK, None).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    rig.refused(CLOSE, "dome-mount-not-parked").await;
    rig.run_step("dome.closeDomeShutter").await;
    assert_eq!(rig.shutter(), Some(ShutterState::Open));

    // With both settings closing parks the mount instead of refusing.
    rig.interlocks(&json!({"parkMountBeforeClosing": true}));
    rig.moves(CLOSE).await;
    assert!(mount.state().status.unwrap().at_park);
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_dome_parks_through_home_before_the_shutter_moves() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Dome]).await;
    rig.interlocks(&json!({"parkDomeBeforeShutter": true, "homeBeforeParking": true}));
    let dome = rig.core.equipment().dome().unwrap();
    let cancel = ferrosky_core::CancellationToken::new();
    dome.slew_to(20.0, &cancel).await.unwrap();
    rig.moves(OPEN).await;
    assert_eq!(rig.shutter(), Some(ShutterState::Open));
    assert_eq!(dome.state().status.unwrap().at_park, Some(true));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unsafe_weather_closes_the_dome_during_a_slew() {
    let rig = Rig::new().await;
    rig.connect(&NIGHT).await;
    rig.interlocks(&json!({"closeOnUnsafe": true, "parkMountBeforeClosing": true}));
    let done = open(&rig, json!({})).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let (status, slew) = rig
        .admin(
            Method::POST,
            "/devices/mount/slew",
            Some(json!({"altAz": {"altDeg": 40.0, "azDeg": 150.0}})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{slew}");
    rig.weather(false).await;
    rig.until("the shutter", || {
        rig.shutter() == Some(ShutterState::Closed)
    })
    .await;
    let mount = rig.core.equipment().mount().unwrap();
    assert!(mount.state().status.unwrap().at_park);
    assert!(!following(&rig).await);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
