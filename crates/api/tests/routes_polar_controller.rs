// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A program that moves the polar axis itself: a scripted controller over the API corrects the
//! base of the simulated mount.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, header},
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity,
    config::{DaemonConfig, PlateSolveConfig},
    jobs::JobStateKind,
    logging,
    paths::Roots,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::Uuid;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

const PATIENCE: Duration = Duration::from_secs(60);
const CONTROLLER: &str = "/polar-alignment/adjuster/controller";

struct Rig {
    core: CoreHandle,
    router: Router,
    _root: tempfile::TempDir,
}

impl Rig {
    /// A misaligned mount that looks near the pole, and the kind `external` in the profile.
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("polar-controller");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            sim: Some(json!({ "mount": {
                "slewRateDegS": 60.0,
                "initialDecDeg": 88.5,
                "polarAzimuthErrorArcmin": 9.0,
                "polarAltitudeErrorArcmin": -6.0,
            }})),
            platesolve: Some(PlateSolveConfig {
                simulator: true,
                ..PlateSolveConfig::default()
            }),
            ..DaemonConfig::default()
        };
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let identity = InstanceIdentity {
            name: "polar-controller".into(),
            id: Uuid::now_v7(),
            port: 0,
        };
        let mut options = CoreOptions::new(config, paths, log, Arc::new(tokens), identity);
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        for kind in [DeviceKind::Camera, DeviceKind::Mount] {
            let job = core.connect_job(kind, None).unwrap();
            let job = core.jobs().wait(job.id, PATIENCE).await.unwrap();
            assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
        }
        let rig = Self {
            router: ferrosky_api::router(core.clone()),
            core,
            _root: root,
        };
        let state = rig
            .ok(
                Method::PUT,
                "/polar-alignment/adjuster",
                json!({"kind": "external"}),
            )
            .await;
        assert_eq!(state["connected"], false, "{state}");
        assert_eq!(state["settings"], Value::Null);
        rig
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_000))));
        let body = if body.is_null() {
            Body::empty()
        } else {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        };
        let request = request.body(body).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, answer) = self.call(method, path, body).await;
        assert!((200..300).contains(&status), "{path}: {status} {answer}");
        answer
    }

    async fn refused(&self, method: Method, path: &str, body: Value) -> (u16, String) {
        let (status, answer) = self.call(method, path, body).await;
        let reason = answer["reason"].as_str().unwrap_or_default().to_owned();
        (status, reason)
    }

    async fn sign(&self, stopped: bool) -> Value {
        let body = json!({"name": "Test rig", "ready": true, "stopped": stopped});
        self.ok(Method::PUT, CONTROLLER, body).await
    }

    /// Show signs of life until there is a request.
    async fn request(&self) -> Value {
        let wait = async {
            loop {
                let orders = self.sign(true).await;
                if !orders["request"].is_null() {
                    return orders["request"].clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(PATIENCE, wait)
            .await
            .expect("no request came")
    }

    async fn answer(&self, request: &Value, outcome: &str) -> (u16, String) {
        let body = json!({"requestId": request["id"], "outcome": outcome, "detail": "scripted"});
        let path = format!("{CONTROLLER}/answer");
        self.refused(Method::POST, &path, body).await
    }

    /// Turn the base by the error of the request, with the motors of the script.
    async fn correct(&self, request: &Value) {
        let mount = self.core.equipment().mount().unwrap();
        let properties = mount.properties().await.unwrap();
        let mut left = serde_json::Map::new();
        for (name, error) in [
            ("polarAzimuthErrorArcmin", "azimuthErrorArcmin"),
            ("polarAltitudeErrorArcmin", "altitudeErrorArcmin"),
        ] {
            let property = properties.iter().find(|one| one.name == name).unwrap();
            // Nine tenths at once, like a careful controller.
            let now = property.value.as_f64().unwrap() - 0.9 * request[error].as_f64().unwrap();
            left.insert(name.into(), json!(now));
        }
        mount.set_properties(left).await.unwrap();
    }

    async fn align(&self) -> String {
        let options = json!({
            "method": "pole", "exposureS": 0.05, "binning": 4, "toleranceArcmin": 1.0,
            "autoFinish": true, "slewRateDegS": 45.0, "automatic": true,
        });
        let session = self
            .ok(Method::POST, "/polar-alignment/sessions", options)
            .await;
        assert_eq!(session["method"], "pole");
        session["id"].as_str().unwrap().to_owned()
    }

    async fn session(&self, id: &str) -> Value {
        let path = format!("/polar-alignment/sessions/{id}");
        self.ok(Method::GET, &path, Value::Null).await
    }

    async fn until(&self, id: &str, what: &str, reached: impl Fn(&Value) -> bool) -> Value {
        let wait = async {
            loop {
                let session = self.session(id).await;
                if reached(&session) {
                    return session;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(PATIENCE, wait).await.expect(what)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_controller_brings_the_mount_to_the_pole() {
    let rig = Rig::new().await;
    let connect = "/polar-alignment/adjuster/connect";
    let job = rig.ok(Method::POST, connect, Value::Null).await;
    let job = rig
        .core
        .jobs()
        .wait(job["id"].as_str().unwrap().parse().unwrap(), PATIENCE)
        .await
        .unwrap();
    assert_eq!(job.state, JobStateKind::Failed);

    let orders = rig.sign(false).await;
    assert_eq!(
        (&orders["request"], &orders["stop"], &orders["selected"]),
        (&Value::Null, &json!(false), &json!(true))
    );
    let state = rig
        .ok(Method::GET, "/polar-alignment/adjuster", Value::Null)
        .await;
    assert_eq!(state["connected"], true, "{state}");
    assert_eq!(state["controller"]["name"], "Test rig");
    // Only one at a time.
    let second = json!({"name": "Second", "ready": true});
    let refused = rig.refused(Method::PUT, CONTROLLER, second).await;
    assert_eq!(refused, (409, "polar-controller-taken".to_owned()));
    // The axes are not Ferrosky's to move.
    for (path, body) in [
        ("move", json!({"axis": "azimuth", "arcmin": 1})),
        ("home", Value::Null),
        ("home/go", Value::Null),
        ("calibrate", Value::Null),
    ] {
        let path = format!("/polar-alignment/adjuster/{path}");
        let refused = rig.refused(Method::POST, &path, body).await;
        assert_eq!(refused, (501, "polar-adjuster-external".to_owned()));
    }

    let id = rig.align().await;
    let mut requests = 0;
    let session = loop {
        let orders = rig.sign(true).await;
        if let request @ Value::Object(_) = &orders["request"] {
            assert_eq!(request["sessionId"], id.as_str());
            if requests == 0 {
                let azimuth = request["azimuthErrorArcmin"].as_f64().unwrap();
                let altitude = request["altitudeErrorArcmin"].as_f64().unwrap();
                assert!((azimuth - 9.0).abs() < 0.5, "{request}");
                assert!((altitude + 6.0).abs() < 0.5, "{request}");
            }
            requests += 1;
            rig.correct(request).await;
            assert_eq!(rig.answer(request, "moved").await.0, 200);
            // The same answer again is fine, another one is not.
            assert_eq!(rig.answer(request, "moved").await.0, 200);
            assert_eq!(
                rig.answer(request, "failed").await,
                (409, "polar-controller-request-closed".to_owned())
            );
        }
        let session = rig.session(&id).await;
        if !session["ended"].is_null() {
            break session;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(session["ended"]["achieved"], true, "{session}");
    assert_eq!(session["adjuster"]["outcome"], "finished");
    assert_eq!(session["measurement"]["estimation"], "pole");
    assert!((1..=3).contains(&requests), "{requests}");

    rig.ok(Method::DELETE, CONTROLLER, Value::Null).await;
    let state = rig
        .ok(Method::GET, "/polar-alignment/adjuster", Value::Null)
        .await;
    assert_eq!(state["connected"], false, "{state}");
    let events = "/events?topics=polar.controllerRequest&wait=1";
    let events = rig.ok(Method::GET, events, Value::Null).await;
    let last = events["events"].as_array().unwrap().last().unwrap();
    assert_eq!(last["data"]["stop"], false, "{last}");
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_reaches_the_controller_and_the_session_goes_on_without_it() {
    let rig = Rig::new().await;
    rig.sign(false).await;
    let id = rig.align().await;
    let request = rig.request().await;
    // The stop of the whole observatory would end the session; this one only takes the motors.
    let stop = rig.call(Method::POST, "/polar-alignment/adjuster/stop", Value::Null);
    let confirm = async {
        loop {
            let orders = rig.sign(true).await;
            let confirmed = rig.session(&id).await["adjuster"]["outcome"] == "stopped";
            if confirmed && orders["stop"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (stopped, ()) = tokio::join!(stop, confirm);
    assert_eq!(stopped.0, 200, "{}", stopped.1);
    assert_eq!(rig.answer(&request, "moved").await.0, 409);
    let manual = rig
        .until(&id, "the session waits for the controller", |session| {
            session["measurement"]["sampleIndex"].as_u64() > request["sampleIndex"].as_u64()
        })
        .await;
    assert_eq!(manual["adjuster"]["automatic"], false, "{manual}");
    assert_eq!(manual["status"], "running");

    // A pause and resume brings the motors back; then the emergency stop finds them.
    for action in ["pause", "resume"] {
        let path = format!("/polar-alignment/sessions/{id}/{action}");
        rig.ok(Method::POST, &path, Value::Null).await;
    }
    rig.request().await;
    let stop = rig.core.stop_all_job().unwrap();
    let (stop, ()) = tokio::join!(rig.core.jobs().wait(stop.id, PATIENCE), async {
        while rig.sign(true).await["stop"] == false {}
        while rig.sign(true).await["stop"] == true {}
    });
    assert_eq!(stop.unwrap().state, JobStateKind::Succeeded);
    let ended = rig
        .until(&id, "the session never ended", |session| {
            !session["ended"].is_null()
        })
        .await;
    assert_eq!(ended["ended"]["reason"], "cancelled");
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_or_failing_controller_leaves_the_session_to_the_user() {
    let rig = Rig::new().await;
    rig.sign(false).await;
    let id = rig.align().await;
    rig.request().await;
    // No sign of life from here on.
    let lost = rig
        .until(&id, "the silence was not noticed", |session| {
            session["adjuster"]["automatic"] == false
        })
        .await;
    assert_eq!(lost["adjuster"]["outcome"], "failed", "{lost}");
    assert_eq!(lost["adjuster"]["reason"], "polar-controller-silent");
    assert_eq!(lost["status"], "running");
    // It comes back, has to stop first, and takes part again after a pause.
    assert_eq!(rig.sign(false).await["stop"], true);
    assert_eq!(rig.sign(true).await["stop"], false);
    for action in ["pause", "resume"] {
        let path = format!("/polar-alignment/sessions/{id}/{action}");
        rig.ok(Method::POST, &path, Value::Null).await;
    }
    let request = rig.request().await;
    assert_eq!(rig.answer(&request, "failed").await.0, 200);
    let failed = rig
        .until(&id, "the failure was not noticed", |session| {
            session["adjuster"]["reason"] == "polar-controller-failed"
        })
        .await;
    assert_eq!(failed["adjuster"]["automatic"], false);
    let path = format!("/polar-alignment/sessions/{id}");
    rig.ok(Method::DELETE, &path, Value::Null).await;
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_far_from_the_pole_ends_the_pole_method_with_a_reason() {
    let rig = Rig::new().await;
    let options = json!({
        "method": "pole", "exposureS": 0.05, "binning": 4,
        "start": {"altitudeDeg": 50.0, "azimuthDeg": 90.0},
    });
    let session = rig
        .ok(Method::POST, "/polar-alignment/sessions", options)
        .await;
    let id = session["id"].as_str().unwrap();
    let session = rig
        .until(id, "the session never ended", |session| {
            !session["ended"].is_null()
        })
        .await;
    let ended = &session["ended"];
    assert_eq!(ended["reason"], "failed", "{ended}");
    assert_eq!(ended["errorReason"], "polar-field-far-from-pole");
    assert_eq!(ended["errorReasonArgs"]["limit"], "10");

    let small = json!({"method": "pole", "raStepDeg": 10});
    let (status, _) = rig
        .call(Method::POST, "/polar-alignment/sessions", small)
        .await;
    assert_eq!(status, 422);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}
