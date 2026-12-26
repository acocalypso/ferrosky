// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Real scheduler decisions, capture jobs and ledger writes with the simulator.

mod scheduler_support;
use axum::http::{Method, StatusCode};
use ferrosky_app::jobs::JobStateKind;
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::Scope;
use scheduler_support::{Rig, project};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

impl Rig {
    async fn load_night(&self) -> Value {
        let read = self.token("night", Scope::Read);
        let (status, _, doc) = self
            .full(
                Method::POST,
                "/scheduler/build",
                &read,
                None,
                Some(json!({
                    "options":{"unparkAtStart":false,"parkAtEnd":true},
                    "scheduler":{"targetOptions":{"acquisition":"none"}}
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{doc}");
        let (status, body) = self
            .call(Method::POST, "/sequencer/load", Some(doc.clone()))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        doc
    }

    async fn wait_success(&self, id: Uuid) {
        let snapshot = self
            .core
            .jobs()
            .wait(id, Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(snapshot.state, JobStateKind::Succeeded, "{snapshot:?}");
    }
    async fn connect_rig(&self) {
        for kind in [
            DeviceKind::Camera,
            DeviceKind::Mount,
            DeviceKind::FilterWheel,
            DeviceKind::SafetyMonitor,
        ] {
            self.wait_success(self.core.connect_job(kind, None).unwrap().id)
                .await;
        }
    }
}

#[tokio::test]
async fn build_route_returns_a_loadable_document() {
    let rig = Rig::new().await;
    let doc = rig.load_night().await;
    assert_eq!(
        doc["root"]["items"][1]["items"][0]["kind"],
        "container.scheduler"
    );
    let (status, problem) = rig
        .call(
            Method::POST,
            "/scheduler/build",
            Some(json!({"scheduler":{"retainChildren":1}})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
}

#[tokio::test]
async fn invalid_without_projects() {
    let rig = Rig::new().await;
    rig.load_night().await;
    let (status, err) = rig
        .call(Method::POST, "/sequencer/start", Some(json!({})))
        .await;
    assert!(status.is_client_error(), "{err}");
    assert!(err.to_string().contains("enabled project"), "{err}");
}

#[tokio::test]
async fn scheduler_container_runs_decisions_in_order() {
    let rig = Rig::new().await;
    rig.connect_rig().await;
    let mut field = project("M81");
    field["minimumTimeMinutes"] = json!(1);
    field["targets"][0]["goals"][0]["exposureS"] = json!(0.2);
    field["targets"][0]["goals"][0]["wanted"] = json!(2);
    field["targets"][0]["goals"][0]["twilight"] = json!({"level":"any"});
    let (status, stored) = rig
        .call(Method::POST, "/scheduler/projects", Some(field))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{stored}");
    let project = stored["project"]["id"].as_str().unwrap();
    rig.load_night().await;
    let (status, job) = rig
        .call(Method::POST, "/sequencer/start", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    rig.wait_success(serde_json::from_value(job["id"].clone()).unwrap())
        .await;
    let (status, tree) = rig.call(Method::GET, "/sequencer/tree", None).await;
    assert_eq!(status, StatusCode::OK);
    let visits = &tree["root"]["items"][1]["items"][0]["items"];
    let frames = &visits[0]["items"][0]["items"];
    assert_eq!(frames.as_array().map(Vec::len), Some(2), "{tree}");
    for frame in frames.as_array().unwrap() {
        assert_eq!(frame["kind"], "imaging.takeExposure");
        assert_eq!(frame["params"]["count"], 1);
        assert_eq!(frame["params"]["targetName"], "M81");
    }
    let (_, progress) = rig
        .call(
            Method::GET,
            &format!("/scheduler/projects/{project}/progress"),
            None,
        )
        .await;
    assert_eq!(progress[0]["goals"][0]["acquired"], 2, "{progress}");
}

impl Rig {
    async fn start_field(&self, field: Value) -> (Uuid, Uuid) {
        self.connect_rig().await;
        let (status, project) = self
            .call(Method::POST, "/scheduler/projects", Some(field))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{project}");
        self.load_night().await;
        let (status, job) = self
            .call(Method::POST, "/sequencer/start", Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        (
            serde_json::from_value(job["id"].clone()).unwrap(),
            serde_json::from_value(project["project"]["targets"][0]["id"].clone()).unwrap(),
        )
    }
    async fn wait_for_node(&self, kind: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (_, tree) = self.call(Method::GET, "/sequencer/tree", None).await;
                if tree.to_string().contains(kind) {
                    return tree;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn stop(&self, id: Uuid) {
        assert_eq!(
            self.call(Method::POST, "/sequencer/stop", None).await.0,
            StatusCode::NO_CONTENT
        );
        let job = self
            .core
            .jobs()
            .wait(id, Duration::from_secs(10))
            .await
            .unwrap();
        assert_ne!(job.state, JobStateKind::Running);
        assert!(!self.core.scheduler().visit_valid());
    }
}

#[tokio::test]
async fn stop_ends_the_visit() {
    let rig = Rig::new().await;
    let (job, _) = rig.start_field(project("M81")).await;
    rig.wait_for_node("imaging.takeExposure").await;
    assert!(rig.core.scheduler().visit_valid());
    rig.stop(job).await;
}

#[tokio::test]
async fn visit_condition_ends_on_invalidation() {
    let rig = Rig::new().await;
    let mut field = project("M81");
    field["targets"][0]["goals"][0]["exposureS"] = json!(1.0);
    let (job, target) = rig.start_field(field).await;
    rig.wait_for_node("imaging.takeExposure").await;
    rig.core.scheduler().skip(target).await.unwrap();
    assert!(!rig.core.scheduler().visit_valid());
    rig.wait_success(job).await;
    let (_, tree) = rig.call(Method::GET, "/sequencer/tree", None).await;
    assert_eq!(tree.to_string().matches("imaging.takeExposure").count(), 1);
}

#[tokio::test]
async fn wait_node_when_nothing_is_up() {
    let rig = Rig::new().await;
    let mut field = project("Rising");
    field["targets"][0]["coordinates"] = json!({"raDeg":245.0,"decDeg":0.0});
    field["constraints"]["minAltitudeDeg"] = json!(20.0);
    let (job, _) = rig.start_field(field).await;
    let tree = rig.wait_for_node("utility.wait").await;
    assert!(tree.to_string().contains("nothingVisible"), "{tree}");
    rig.stop(job).await;
}
