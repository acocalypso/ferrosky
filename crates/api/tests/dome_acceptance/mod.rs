// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::{DeviceKind, Job, JobStateKind, Method, Node, Rig, StatusCode, decode, document, json};
use ferrosky_core::{CancellationToken, coords::Horizontal, units::Angle};
use std::time::Duration;

#[tokio::test]
async fn dome_follows_then_resynchronizes_after_disable() {
    let rig = Rig::new(true).await;
    for kind in [
        DeviceKind::Mount,
        DeviceKind::Dome,
        DeviceKind::SafetyMonitor,
    ] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.wait(job.id, JobStateKind::Succeeded).await;
    }
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let cancel = CancellationToken::new();
    if mount.state().status.unwrap().alt.deg() < 5.0 {
        mount
            .slew_alt_az(
                Horizontal {
                    alt: Angle::from_deg(35.0),
                    az: Angle::from_deg(70.0),
                },
                &cancel,
            )
            .await
            .unwrap();
    }
    let current = mount.state().status.unwrap().az.deg();
    let offset = (current + 40.0).rem_euclid(360.0);
    let dome = rig.core.equipment().dome().unwrap();
    dome.sync(offset).await.unwrap();

    let mut settle = Node::new("utility.wait");
    settle.params.insert("durationS".into(), json!(3.0));
    let offset_move = || {
        let mut node = Node::new("dome.slewDomeAzimuth");
        node.params.insert("azimuthDeg".into(), json!(offset));
        node
    };
    let mut triggered = Node::new("container.sequential");
    triggered
        .triggers
        .push(Node::new("trigger.synchronizeDome"));
    let mut check = Node::new("utility.annotation");
    check
        .params
        .insert("text".into(), json!("Confirm slew after the trigger"));
    triggered.items = vec![offset_move(), check];

    let mut sequence = document(vec![
        Node::new("dome.enableDomeSynchronization"),
        settle,
        Node::new("dome.disableDomeSynchronization"),
        offset_move(),
        Node::new("dome.synchronizeDome"),
        triggered,
    ]);
    for item in &mut sequence.root.items {
        item.error_behavior = ferrosky_sequencer::ErrorBehavior::Abort;
    }
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(sequence)), None)
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    let completed = rig
        .core
        .jobs()
        .wait(job.id, Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!(
        completed.state,
        JobStateKind::Succeeded,
        "{:?}",
        completed.outcome
    );
    let jobs = rig.core.jobs();
    assert_eq!(
        jobs.list(Some(JobStateKind::Succeeded), Some("dome.synchronize"))
            .len(),
        3
    );
    assert_eq!(
        jobs.list(Some(JobStateKind::Cancelled), Some("dome.follow"))
            .len(),
        1
    );
    let final_dome = dome.state().status.unwrap().azimuth_deg.unwrap();
    let final_mount = mount.state().status.unwrap().az.deg();
    let error = (final_dome - final_mount + 180.0).rem_euclid(360.0) - 180.0;
    assert!(
        error.abs() <= 2.0,
        "dome was {final_dome}, mount was {final_mount}"
    );
    ferrosky_app::shutdown::shutdown(&rig.core, Duration::from_secs(3)).await;
}

async fn run_to_end(rig: &Rig, sequence: &ferrosky_sequencer::SequenceDoc) -> JobStateKind {
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(sequence)), None)
        .await;
    decode(loaded, StatusCode::OK).await;
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(20))
        .await
        .unwrap()
        .state
}

#[tokio::test]
async fn sync_trigger_is_skipped_without_dome_or_mount_but_explicit_sync_fails() {
    let rig = Rig::new(true).await;
    let mut triggered = Node::new("container.sequential");
    triggered
        .triggers
        .push(Node::new("trigger.synchronizeDome"));
    let mut note = Node::new("utility.annotation");
    note.params.insert("text".into(), json!("dome is offline"));
    let mut second = note.clone();
    second.id = uuid::Uuid::now_v7();
    triggered.items = vec![note, second];
    triggered.error_behavior = ferrosky_sequencer::ErrorBehavior::Abort;
    let mut sequence = document(vec![triggered]);
    sequence.root.error_behavior = ferrosky_sequencer::ErrorBehavior::Abort;
    // Like N.I.N.A.'s ShouldTrigger, a trigger that cannot apply does not fail the items.
    assert_eq!(run_to_end(&rig, &sequence).await, JobStateKind::Succeeded);

    let mut explicit = Node::new("dome.synchronizeDome");
    explicit.error_behavior = ferrosky_sequencer::ErrorBehavior::Abort;
    let mut sequence = document(vec![explicit]);
    sequence.root.error_behavior = ferrosky_sequencer::ErrorBehavior::Abort;
    assert_eq!(run_to_end(&rig, &sequence).await, JobStateKind::Failed);
    ferrosky_app::shutdown::shutdown(&rig.core, Duration::from_secs(3)).await;
}
