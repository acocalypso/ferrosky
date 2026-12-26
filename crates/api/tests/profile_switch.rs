// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Equipment profile switches from a sequence: authorization, frozen definitions and the
//! disconnect, activate and reconnect job.

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobOutcome,
    jobs::JobStateKind, logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::{Job, Scope};
use ferrosky_sequencer::{Node, SequenceDoc};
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

impl Rig {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("profile-switch");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        config.sim = Some(json!({"camera": {"width": 64, "height": 48}}));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "profile-switch".into(),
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
        }
    }

    fn token(&self, scope: Scope) -> String {
        let token = self
            .core
            .tokens()
            .create(&format!("profile-{scope:?}"), scope, None)
            .unwrap();
        format!("Bearer {token}")
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        auth: &str,
    ) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, auth)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45001))));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        self.app
            .clone()
            .oneshot(
                request
                    .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// A second profile with `devices` selected, each as (slot, device id).
    fn profile(&self, name: &str, devices: &[(DeviceKind, &str)]) -> Uuid {
        let profiles = self.core.profiles();
        let created = profiles.create(name, Some(profiles.active().id)).unwrap();
        profiles
            .update_settings(created.id, |settings| {
                settings.devices = ferrosky_profile::settings::DeviceSelections::default();
                let slots = &mut settings.devices;
                for (kind, slot) in [
                    (DeviceKind::Camera, &mut slots.camera),
                    (DeviceKind::Mount, &mut slots.mount),
                    (DeviceKind::Focuser, &mut slots.focuser),
                ] {
                    slot.device_id = devices
                        .iter()
                        .find(|(selected, _)| *selected == kind)
                        .map(|(_, id)| (*id).to_owned());
                }
            })
            .unwrap();
        created.id
    }

    async fn finish(&self, id: Uuid) -> ferrosky_app::jobs::JobSnapshot {
        self.core
            .jobs()
            .wait(id, Duration::from_secs(20))
            .await
            .unwrap()
    }
}

async fn body(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn sequence(wait_s: f64, profile: Uuid) -> (SequenceDoc, Uuid) {
    let mut wait = Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(wait_s));
    let wait_id = wait.id;
    let mut switch = Node::new("equipment.switchProfile");
    switch.params.insert("profileId".into(), json!(profile));
    switch.params.insert("reconnect".into(), json!(false));
    let mut root = Node::new("container.sequential");
    root.items = vec![wait, switch];
    (SequenceDoc::new(root), wait_id)
}

#[tokio::test]
async fn a_profile_switch_needs_admin_and_freezes_the_running_definition() {
    let rig = Rig::new().await;
    let admin = rig.token(Scope::Admin);
    let control = rig.token(Scope::Control);
    let target = rig.profile("Second rig", &[]);
    let (document, wait_id) = sequence(2.0, target);
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(json!(document)),
            &admin,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);

    let refused = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), &control)
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_ne!(rig.core.profiles().active().id, target);

    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), &admin)
        .await;
    assert_eq!(started.status(), StatusCode::ACCEPTED);
    let job: Job = serde_json::from_value(body(started).await).unwrap();
    // The authorized definition, including parameters the switch reads, is frozen.
    let edit = rig
        .request(
            Method::PATCH,
            &format!("/sequencer/nodes/{wait_id}"),
            Some(json!({"params": {"durationS": 0.1}})),
            &admin,
        )
        .await;
    assert_eq!(edit.status(), StatusCode::CONFLICT);

    let finished = rig.finish(job.id).await;
    assert_eq!(
        finished.state,
        JobStateKind::Succeeded,
        "{:?}",
        finished.outcome
    );
    assert_eq!(rig.core.profiles().active().id, target);
    let edit = rig
        .request(
            Method::PATCH,
            &format!("/sequencer/nodes/{wait_id}"),
            Some(json!({"params": {"durationS": 0.1}})),
            &admin,
        )
        .await;
    assert_eq!(edit.status(), StatusCode::OK);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn the_switch_disconnects_activates_and_reconnects_the_new_rig() {
    let rig = Rig::new().await;
    let job = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    assert_eq!(rig.finish(job.id).await.state, JobStateKind::Succeeded);
    let target = rig.profile(
        "Focuser rig",
        &[
            (DeviceKind::Focuser, "sim:focuser"),
            (DeviceKind::Camera, "sim:camera"),
        ],
    );
    let job = rig.core.switch_equipment_profile_job(target, true).unwrap();
    let finished = rig.finish(job.id).await;
    let Some(JobOutcome::Succeeded(result)) = finished.outcome else {
        panic!("{finished:?}");
    };
    assert_eq!(result["changed"], true);
    assert_eq!(result["connectedSlots"], json!(["focuser", "camera"]));
    assert_eq!(rig.core.profiles().active().id, target);
    let equipment = rig.core.equipment();
    assert!(
        equipment
            .focuser()
            .is_some_and(|focuser| focuser.is_connected())
    );
    assert!(
        equipment
            .camera()
            .is_some_and(|camera| camera.is_connected())
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_failed_reconnect_reports_every_slot_instead_of_a_silent_half_rig() {
    let rig = Rig::new().await;
    let target = rig.profile(
        "Broken rig",
        &[
            (DeviceKind::Mount, "sim:unplugged-mount"),
            (DeviceKind::Focuser, "sim:focuser"),
            (DeviceKind::Camera, "sim:camera"),
        ],
    );
    let job = rig.core.switch_equipment_profile_job(target, true).unwrap();
    let finished = rig.finish(job.id).await;
    let Some(JobOutcome::Failed { message, extra, .. }) = finished.outcome else {
        panic!("{finished:?}");
    };
    assert!(message.contains("mount"), "{message}");
    // The slots after the failure were still attempted.
    assert_eq!(extra["connectedSlots"], json!(["focuser", "camera"]));
    let failed = extra["failedSlots"].as_array().unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["slot"], "mount");
    assert!(
        failed[0]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    // The profile change itself took effect; the outcome says what is missing.
    assert_eq!(rig.core.profiles().active().id, target);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
