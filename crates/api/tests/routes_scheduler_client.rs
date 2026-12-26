// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The typed scheduler client against a real HTTP server on the in-process router: the project
//! round trip with entity tags, the refusals with their reasons, evaluate and preview, pin and
//! skip, and the typed `scheduler.*` events.

use ferrosky_app::{
    Core, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_client::{Client, ClientConfig, SchedulerEvent, StreamItem};
use ferrosky_core::clock::ManualClock;
use ferrosky_profile::settings::FilterSettings;
use ferrosky_scheduler::model::Project;
use ferrosky_scheduler::planner::Decision;
use ferrosky_scheduler::wire::{FrameQuery, GradeChoice};
use futures::StreamExt;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn project(name: &str) -> Project {
    serde_json::from_value(json!({
        "name": name,
        "constraints": {"useHorizon": false},
        "targets": [{
            "name": name,
            "coordinates": {"raDeg": 148.888, "decDeg": 69.065},
            "goals": [{"filter": "L", "exposureS": 120.0, "wanted": 10}]
        }]
    }))
    .unwrap()
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one walkthrough over a single daemon"
)]
async fn scheduler_client_round_trip() {
    let root = tempfile::tempdir().unwrap();
    let paths = Roots::under(root.path()).paths("s1-sched-client");
    paths.ensure_dirs().unwrap();
    let mut config = DaemonConfig::default();
    config.api.mdns.enabled = false;
    config.ascom.enabled = false;
    config.paths.claim_runtime_dir = Some(root.path().join("claims"));
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut options = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "s1-sched-client".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    options.sim = true;
    options.clock = Arc::new(ManualClock::new("2027-03-20T22:00:00Z".parse().unwrap()));
    let core = Core::start(options).await.unwrap();
    let profile = core.profiles().active().id;
    core.profiles()
        .update_settings(profile, |settings| {
            settings.filters = vec![FilterSettings {
                id: Uuid::now_v7(),
                name: "L".into(),
                slot: 0,
                focus_offset_steps: 0,
                autofocus: None,
            }];
        })
        .unwrap();
    let app = ferrosky_api::router(core.clone());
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
    let client = Client::new(ClientConfig::new(format!("http://{addr}").parse().unwrap())).unwrap();
    let scheduler = client.scheduler();
    let mut events = client.events(&["scheduler.*"], None).await.unwrap();

    let created = scheduler.create_project(&project("M81")).await.unwrap();
    let id = created.value.project.id;
    let again = scheduler.project(id).await.unwrap();
    assert_eq!(again.etag, created.etag);

    let mut edited = again.value.project.clone();
    edited.name = "M81 edited".into();
    let replaced = scheduler
        .replace_project(id, Some(&created.etag), &edited)
        .await
        .unwrap();
    assert_ne!(replaced.etag, created.etag);
    let stale = scheduler
        .replace_project(id, Some(&created.etag), &edited)
        .await
        .unwrap_err();
    assert_eq!(stale.reason(), Some("scheduler-project-changed"));

    assert_eq!(scheduler.projects().await.unwrap().projects.len(), 1);
    scheduler.set_priorities(&[id]).await.unwrap();
    let outcome = scheduler.evaluate(None).await.unwrap();
    assert!(matches!(outcome.decision, Decision::Exposure { .. }));
    let plan = scheduler.preview(None, None).await.unwrap();
    assert_ne!(plan.blocks.len(), 0);
    assert_eq!(
        scheduler.decision().await.unwrap().decision,
        outcome.decision
    );
    assert_eq!(scheduler.progress(id).await.unwrap().len(), 1);
    let page = scheduler.frames(id, &FrameQuery::default()).await.unwrap();
    assert_eq!(page.frames.len(), 0);
    assert!(page.next.is_none());
    let missing = scheduler
        .grade_frame(id, Uuid::now_v7(), GradeChoice::Rejected)
        .await
        .unwrap_err();
    assert_eq!(missing.reason(), Some("scheduler-frame-not-found"));

    let target = created.value.project.targets[0].id;
    assert_eq!(scheduler.pin(target).await.unwrap().pin_next, Some(target));
    assert_eq!(scheduler.clear_pin().await.unwrap().pin_next, None);
    assert_eq!(scheduler.skip(target).await.unwrap().skipped, [target]);
    assert!(!scheduler.status().await.unwrap().running);

    // The project edit published typed events.
    let mut kinds = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(item) = events.next().await {
            if let Ok(StreamItem::Event(frame)) = item
                && let Some(Ok(event)) = SchedulerEvent::from_frame(&frame)
            {
                kinds.push(frame.topic.clone());
                if matches!(event, SchedulerEvent::Decision(_)) && kinds.len() > 3 {
                    break;
                }
            }
        }
    })
    .await;
    assert!(kinds.iter().any(|t| t == "scheduler.project"), "{kinds:?}");
    assert!(kinds.iter().any(|t| t == "scheduler.decision"), "{kinds:?}");

    scheduler.delete_project(id, None).await.unwrap();
    server.abort();
    shutdown(&core, Duration::from_secs(3)).await;
}
