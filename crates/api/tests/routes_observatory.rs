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
    events::Event,
    jobs::{JobStateKind, ResourceId},
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::state::{CoverState, ShutterState};
use ferrosky_proto::{Scope, SequenceWarningKind};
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
        Self::with(json!({})).await
    }

    /// `sim` adds to the configuration of the simulator.
    async fn with(sim: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-observatory");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.security.trust_loopback = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        let mut simulator = json!({
            "camera": {"width": 128, "height": 96},
            "safety": {"unsafeFlagFile": root.path().join("unsafe.flag")},
        });
        if let (Value::Object(all), Value::Object(more)) = (&mut simulator, sim) {
            all.extend(more);
        }
        config.sim = Some(simulator);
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

fn light(seconds: f64) -> Node {
    let mut node = Node::new("imaging.takeExposure");
    node.params.insert("exposureS".into(), json!(seconds));
    node
}

async fn start(rig: &Rig, root: Node) -> Value {
    let doc = json!(SequenceDoc::new(root));
    let (status, body) = rig.admin(Method::POST, "/sequencer/load", Some(doc)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, job) = rig
        .admin(Method::POST, "/sequencer/start", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    job
}

#[tokio::test(flavor = "multi_thread")]
async fn no_lights_under_a_closed_dome_after_unsafe_conditions() {
    let rig = Rig::new().await;
    rig.connect(&NIGHT).await;
    rig.connect(&[DeviceKind::Camera]).await;
    rig.interlocks(&json!({"closeOnUnsafe": true, "parkMountBeforeClosing": true}));
    let done = open(&rig, json!({})).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let mut root = Node::new("container.sequential");
    root.triggers = vec![Node::new("trigger.triggerOnUnsafe")];
    root.items = (0..8).map(|_| light(1.0)).collect();
    let job = start(&rig, root).await;

    rig.until("the first light", || {
        !rig.core.imaging().catalog().is_empty()
    })
    .await;
    rig.weather(false).await;
    rig.until("the shutter", || {
        rig.shutter() == Some(ShutterState::Closed)
    })
    .await;
    let closed_at = rig.core.imaging().catalog().len();
    rig.weather(true).await;

    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    assert_eq!(rig.core.imaging().catalog().len(), closed_at, "{done}");
    assert_ne!(done["state"], "succeeded", "{done}");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_autofocus_does_not_run_before_every_light() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Camera, DeviceKind::Focuser])
        .await;
    let mut trigger = Node::new("trigger.autofocusAfterExposures");
    trigger.params.insert("count".into(), json!(3));
    let mut root = Node::new("container.sequential");
    root.triggers = vec![trigger];
    root.items = (0..9).map(|_| light(0.1)).collect();
    let job = start(&rig, root).await;

    let id: Uuid = job["id"].as_str().unwrap().parse().unwrap();
    rig.core.jobs().wait(id, Duration::from_secs(200)).await;
    let runs = rig.core.jobs().list(None, Some("autofocus.run"));
    assert!(!runs.is_empty());
    assert!(runs.iter().all(|run| run.state == JobStateKind::Failed));
    assert!(runs.len() <= 2, "{} autofocus runs", runs.len());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

/// Runs ten lights with `trigger` and a camera whose autofocus always fails, and counts the runs.
async fn failing_autofocus(trigger: Node, filters: [&str; 2]) -> usize {
    let rig = Rig::new().await;
    rig.connect(&[
        DeviceKind::Camera,
        DeviceKind::Focuser,
        DeviceKind::FilterWheel,
    ])
    .await;
    let mut root = Node::new("container.sequential");
    root.triggers = vec![trigger];
    root.items = (0..10)
        .map(|i| {
            let mut light = light(0.1);
            // The first five with one filter, then the other one.
            light.params.insert("filter".into(), json!(filters[i / 5]));
            light
        })
        .collect();
    let job = start(&rig, root).await;
    let id: Uuid = job["id"].as_str().unwrap().parse().unwrap();
    rig.core.jobs().wait(id, Duration::from_secs(200)).await;
    let runs = rig.core.jobs().list(None, Some("autofocus.run"));
    assert!(runs.iter().all(|run| run.state == JobStateKind::Failed));
    let taken = rig.core.imaging().catalog().len();
    assert!(taken >= 10, "{taken} pictures");
    shutdown(&rig.core, Duration::from_secs(3)).await;
    runs.len()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_autofocus_after_a_time_waits_before_the_next_one() {
    let mut trigger = Node::new("trigger.autofocusAfterTime");
    // Due before every light but the first.
    trigger.params.insert("minutes".into(), json!(0.001));
    let runs = failing_autofocus(trigger, ["L", "L"]).await;
    assert!((1..=2).contains(&runs), "{runs} autofocus runs");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_autofocus_after_a_filter_change_may_try_the_next_filter_at_once() {
    let trigger = Node::new("trigger.autofocusAfterFilterChange");
    let runs = failing_autofocus(trigger, ["L", "R"]).await;
    // Once per filter, and at most one more after five lights with the same one.
    assert!((1..=3).contains(&runs), "{runs} autofocus runs");
}

/// Runs lights until the first one is saved, then turns the weather bad until the dome is closed.
async fn interrupted(rig: &Rig, triggers: Vec<Node>, rules: Value) -> (Value, usize) {
    rig.connect(&NIGHT).await;
    rig.connect(&[DeviceKind::Camera]).await;
    rig.interlocks(&json!({"closeOnUnsafe": true, "parkMountBeforeClosing": true}));
    rig.interlocks(&rules);
    let done = open(rig, json!({})).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let mut root = Node::new("container.sequential");
    root.triggers = triggers;
    root.items = (0..6).map(|_| light(0.5)).collect();
    let job = start(rig, root).await;
    rig.until("the first light", || {
        !rig.core.imaging().catalog().is_empty()
    })
    .await;
    rig.weather(false).await;
    rig.until("the shutter", || {
        rig.shutter() == Some(ShutterState::Closed)
    })
    .await;
    (job, rig.core.imaging().catalog().len())
}

fn warnings(rig: &Rig, kind: SequenceWarningKind) -> usize {
    rig.core
        .journal()
        .after(0)
        .unwrap()
        .iter()
        .filter(|(_, entry)| {
            matches!(&entry.event, Event::SequenceWarning(warning) if warning.kind == kind)
        })
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sequence_reopens_the_dome_when_the_user_wants_it() {
    let rig = Rig::new().await;
    let (job, before) = interrupted(
        &rig,
        vec![Node::new("trigger.triggerOnUnsafe")],
        json!({"reopenAfterUnsafe": true, "reopenDelayMin": 0}),
    )
    .await;
    let mount = rig.core.equipment().mount().unwrap();
    rig.until("the parked mount", || {
        mount.state().status.is_some_and(|status| status.at_park)
    })
    .await;
    rig.weather(true).await;
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.shutter(), Some(ShutterState::Open));
    assert!(rig.core.imaging().catalog().len() > before);
    let status = mount.state().status.unwrap();
    assert!(!status.at_park && status.tracking);
    let followers = || rig.core.jobs().list(None, Some("dome.follow"));
    assert!(following(&rig).await, "{:?}", followers());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn weather_that_turns_bad_during_reopening_closes_the_dome_again() {
    let rig = Rig::new().await;
    let (job, before) = interrupted(
        &rig,
        vec![Node::new("trigger.triggerOnUnsafe")],
        json!({"reopenAfterUnsafe": true, "reopenDelayMin": 0}),
    )
    .await;
    rig.weather(true).await;
    rig.until("the opening shutter", || {
        rig.shutter() != Some(ShutterState::Closed)
    })
    .await;
    rig.weather(false).await;
    rig.until("the closed shutter", || {
        rig.shutter() == Some(ShutterState::Closed)
    })
    .await;
    assert!(rig.core.imaging().catalog().len() <= before + 1);
    // Safe once more: it goes on where it stopped.
    rig.weather(true).await;
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.shutter(), Some(ShutterState::Open));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn weather_that_changes_quickly_never_leaves_lights_under_a_closed_dome() {
    let rig = Rig::new().await;
    // No trigger at all: only the check before a light notices the change.
    let (job, before) = interrupted(&rig, Vec::new(), json!({})).await;
    for safe in [true, false, true] {
        rig.weather(safe).await;
    }
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_ne!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    // The exposure that ran while the dome closed may still be saved.
    assert!(rig.core.imaging().catalog().len() <= before + 1);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dome_that_a_person_closed_stays_closed() {
    let rig = Rig::new().await;
    let (job, _) = interrupted(
        &rig,
        vec![Node::new("trigger.triggerOnUnsafe")],
        json!({"reopenAfterUnsafe": true, "reopenDelayMin": 0}),
    )
    .await;
    // Closing it by hand takes it over from the daemon.
    rig.moves(CLOSE).await;
    rig.weather(true).await;
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_ne!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_dome_the_sequence_goes_on_when_it_is_safe_again() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Camera, DeviceKind::SafetyMonitor])
        .await;
    let mut root = Node::new("container.sequential");
    root.triggers = vec![Node::new("trigger.triggerOnUnsafe")];
    root.items = (0..4).map(|_| light(0.5)).collect();
    let job = start(&rig, root).await;
    rig.weather(false).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    rig.weather(true).await;
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.core.imaging().catalog().len(), 4);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sequence_ends_when_the_disk_has_less_space_than_the_limit() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Camera]).await;
    let free = rig.core.picture_space().await.unwrap() as f64 / 1e9;
    let limit = |gb: f64| {
        rig.core
            .profiles()
            .patch_settings(
                rig.core.profiles().active().id,
                &json!({"imaging": {"stopBelowFreeGb": gb}}),
                None,
            )
            .unwrap();
    };
    // More free space than the largest limit: nothing to test on this disk.
    if free > 900.0 {
        return;
    }
    let run = async |expected: &str| {
        let mut root = Node::new("container.sequential");
        root.items = vec![light(0.1), light(0.1)];
        let job = start(&rig, root).await;
        let done = rig.finished(job["id"].as_str().unwrap()).await;
        assert_eq!(done["state"], expected, "{done}");
    };
    limit((free + 50.0).round());
    run("failed").await;
    assert_eq!(rig.core.imaging().catalog().len(), 0);
    // Close to the limit it only warns, once.
    limit((free / 2.0).round());
    run("succeeded").await;
    assert_eq!(warnings(&rig, SequenceWarningKind::DiskLow), 1);
    limit(0.0);
    run("succeeded").await;
    assert_eq!(warnings(&rig, SequenceWarningKind::DiskLow), 1);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sequence_ends_when_its_pictures_cannot_be_saved() {
    let rig = Rig::new().await;
    rig.connect(&[DeviceKind::Camera]).await;
    // A file stands where the folder of the pictures should be.
    let blocked = rig.root.path().join("blocked");
    std::fs::write(&blocked, b"").unwrap();
    // The default folder, which takes over then, is gone as well.
    let paths = Roots::under(rig.root.path()).paths("routes-observatory");
    std::fs::remove_dir_all(&paths.images).unwrap();
    std::fs::write(&paths.images, b"").unwrap();
    rig.core
        .profiles()
        .patch_settings(
            rig.core.profiles().active().id,
            &json!({"imaging": {"directory": blocked}}),
            None,
        )
        .unwrap();
    let mut root = Node::new("container.sequential");
    root.items = (0..12).map(|_| light(0.3)).collect();
    let job = start(&rig, root).await;
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "failed", "{done}");
    let frames = rig.core.jobs().list(None, Some("capture")).len();
    assert!(frames < 12, "{frames} frames");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

fn roof() -> Value {
    json!({"dome": {"rollOffRoof": true}, "mount": {"parkFails": true}})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roof_stays_open_over_a_mount_that_cannot_park() {
    let rig = Rig::with(roof()).await;
    rig.connect(&[DeviceKind::Dome]).await;
    rig.moves(OPEN).await;
    rig.connect(&[DeviceKind::Mount]).await;
    rig.interlocks(&json!({"requireParkedMount": true, "parkMountBeforeClosing": true}));
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();

    // Parking closes the roof: every way to it obeys the interlocks of closing.
    let (status, job) = rig
        .admin(Method::POST, "/devices/dome/park", Some(json!({})))
        .await;
    if status == StatusCode::ACCEPTED {
        let done = rig.finished(job["id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "failed", "{done}");
    } else {
        assert_eq!(status, StatusCode::CONFLICT, "{job}");
    }
    assert_eq!(rig.shutter(), Some(ShutterState::Open));
    let done = rig.run_step("dome.parkDome").await;
    assert_eq!(rig.shutter(), Some(ShutterState::Open), "{done}");

    let (status, job) = rig
        .admin(Method::POST, "/observatory/secure", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(rig.shutter(), Some(ShutterState::Open), "{done}");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roof_parks_over_a_parked_mount() {
    let rig = Rig::with(json!({"dome": {"rollOffRoof": true}})).await;
    rig.connect(&[DeviceKind::Dome, DeviceKind::Mount]).await;
    rig.interlocks(&json!({"requireParkedMount": true}));
    let mount = rig.core.equipment().mount().unwrap();
    let cancel = ferrosky_core::CancellationToken::new();
    mount.park(&cancel).await.unwrap();
    rig.moves(OPEN).await;
    let (status, job) = rig
        .admin(Method::POST, "/devices/dome/park", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = rig.finished(job["id"].as_str().unwrap()).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(rig.shutter(), Some(ShutterState::Closed));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_chooses_whether_securing_closes_over_a_mount_it_may_not_move() {
    let rig = Rig::with(json!({"mount": {"readOnly": true}})).await;
    rig.connect(&[DeviceKind::Dome, DeviceKind::Mount]).await;
    rig.moves(OPEN).await;
    let mount = rig.core.equipment().mount().unwrap();
    assert!(!mount.state().status.unwrap().at_park);
    for (stays, expected) in [(true, ShutterState::Open), (false, ShutterState::Closed)] {
        rig.interlocks(&json!({"stayOpenWithReadOnlyMount": stays}));
        let (status, job) = rig
            .admin(Method::POST, "/observatory/secure", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        let done = rig.finished(job["id"].as_str().unwrap()).await;
        assert_eq!(rig.shutter(), Some(expected), "{done}");
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn likely_mistakes_are_named_before_the_start_and_block_nothing() {
    let rig = Rig::new().await;
    rig.connect(&NIGHT).await;
    let mut focus = Node::new("trigger.autofocusAfterExposures");
    focus.params.insert("count".into(), json!(1));
    let mut root = Node::new("container.sequential");
    root.triggers = vec![focus.clone()];
    root.items = vec![light(0.1)];
    let id = root.id;
    let doc = json!(SequenceDoc::new(root));
    let (status, body) = rig.admin(Method::POST, "/sequencer/load", Some(doc)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, advice) = rig.admin(Method::GET, "/sequencer/advice", None).await;
    assert_eq!(status, StatusCode::OK);
    let every = json!({"node": focus.id, "kind": "autofocus-every-light"});
    assert_eq!(advice, json!([every]));

    rig.interlocks(&json!({"closeOnUnsafe": true}));
    let mut profile = rig.core.profiles().active().settings.devices.clone();
    if profile.dome.device_id.is_none() {
        profile.dome.device_id = Some("sim:dome".into());
        let patch = json!({"devices": profile});
        rig.core
            .profiles()
            .patch_settings(rig.core.profiles().active().id, &patch, None)
            .unwrap();
    }
    let (_, advice) = rig.admin(Method::GET, "/sequencer/advice", None).await;
    let dome = json!({"node": id, "kind": "dome-closes-over-mount"});
    assert_eq!(advice, json!([dome, every]));
    rig.interlocks(&json!({"parkMountBeforeClosing": true}));
    let (_, advice) = rig.admin(Method::GET, "/sequencer/advice", None).await;
    assert_eq!(advice, json!([every]));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
