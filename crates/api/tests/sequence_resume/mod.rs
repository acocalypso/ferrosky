// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Continue a sequence after the daemon stopped in the middle of it.

use super::{Rig, decode, document};
use axum::http::{Method, StatusCode};
use ferrosky_app::{Event, jobs::JobStateKind, shutdown::shutdown};
use ferrosky_core::{CancellationToken, clock::SystemClock, kind::DeviceKind};
use ferrosky_imaging::ImagingEvent;
use ferrosky_proto::Job;
use ferrosky_sequencer::Node;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

const FRAMES: u32 = 6;
/// Always above the horizon at the latitude of the test site.
const TARGET: [f64; 2] = [100.0, 80.0];

impl Rig {
    async fn offer(&self) -> Value {
        let response = self
            .request(Method::GET, "/sequencer/resume", None, None)
            .await;
        decode(response, StatusCode::OK).await["offer"].clone()
    }

    async fn resume(&self) -> Uuid {
        let response = self
            .request(Method::POST, "/sequencer/resume", None, None)
            .await;
        let job: Job =
            serde_json::from_value(decode(response, StatusCode::ACCEPTED).await).unwrap();
        job.id
    }

    async fn connect(&self, kinds: &[DeviceKind]) {
        for kind in kinds {
            let job = self.core.connect_job(*kind, None).unwrap();
            self.wait(job.id, JobStateKind::Succeeded).await;
        }
    }

    async fn unpark(&self) {
        let mount = self.core.equipment().mount().unwrap();
        mount.unpark().await.unwrap();
    }

    /// Stop the daemon and start another one on the same files.
    async fn restarted(self) -> Self {
        shutdown(&self.core, Duration::from_secs(3)).await;
        let Self { root, core, app } = self;
        drop((app, core));
        Self::in_root(
            root,
            true,
            Arc::new(SystemClock),
            json!({"width": 320, "height": 240}),
        )
        .await
    }

    fn state_file(&self) -> std::path::PathBuf {
        self.core.paths().data.join("sequence-run.json")
    }

    /// Run a target with some frames and stop the daemon after the second one.
    async fn interrupted(devices: &[DeviceKind]) -> Self {
        let rig = Self::new(true).await;
        let profile = rig.core.profiles().active();
        rig.core
            .profiles()
            .patch_settings(
                profile.id,
                &json!({"site": {"latitudeDeg": 50.0, "longitudeDeg": 8.0}}),
                None,
            )
            .unwrap();
        rig.connect(devices).await;
        rig.unpark().await;

        let mut target = Node::new("container.deepSkyObject");
        target.params = serde_json::from_value(json!({
            "name": "Test field",
            "target": {"raDeg": TARGET[0], "decDeg": TARGET[1], "epoch": "j2000"},
        }))
        .unwrap();
        let mut frames = Node::new("imaging.takeExposure");
        frames.params = serde_json::from_value(
            json!({"exposureS": 0.2, "type": "light", "count": FRAMES, "save": true}),
        )
        .unwrap();
        target.items = vec![Node::new("mount.slew"), frames];
        let mut events = rig.core.bus().subscribe();
        decode(
            rig.request(
                Method::POST,
                "/sequencer/load",
                Some(json!(document(vec![target]))),
                None,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        decode(
            rig.request(Method::POST, "/sequencer/start", Some(json!({})), None)
                .await,
            StatusCode::ACCEPTED,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(60), async {
            let mut captured = 0;
            while captured < 2 {
                if matches!(
                    events.recv().await.unwrap().event,
                    Event::Imaging(ImagingEvent::Captured(_))
                ) {
                    captured += 1;
                }
            }
        })
        .await
        .unwrap();
        rig.restarted().await
    }

    fn change_stored(&self, change: impl FnOnce(&mut Value)) {
        let path = self.state_file();
        let mut stored = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut stored);
        std::fs::write(path, stored.to_string()).unwrap();
    }

    fn failure_reason(&self, job: Uuid) -> String {
        let job = ferrosky_api::map::job_dto(&self.core.jobs().get(job).unwrap());
        job.error.unwrap().reason.unwrap()
    }
}

#[tokio::test]
async fn an_interrupted_sequence_goes_on_only_when_a_client_says_so() {
    let rig = Rig::interrupted(&[DeviceKind::Camera, DeviceKind::Mount]).await;

    let offer = rig.offer().await;
    assert_eq!(offer["earlierNight"], false);
    assert_eq!(offer["next"]["kind"], "imaging.takeExposure");
    assert_eq!(offer["next"]["count"], FRAMES);
    assert_eq!(offer["targetName"], "Test field");
    assert_eq!(offer["movesMount"], true);
    let completed = u32::try_from(offer["next"]["completed"].as_u64().unwrap()).unwrap();
    assert!((1..FRAMES).contains(&completed), "{offer}");
    // The offer alone connects nothing and starts no job.
    for kind in DeviceKind::ALL {
        let handle = rig.core.equipment().handle(kind);
        assert!(handle.is_none_or(|handle| !handle.is_connected()));
    }
    assert!(rig.core.jobs().list(None, None).is_empty());

    // Only a person may unpark a mount.
    rig.connect(&[DeviceKind::Mount]).await;
    let mount = rig.core.equipment().mount().unwrap();
    mount.park(&CancellationToken::new()).await.unwrap();
    let refused = rig.resume().await;
    rig.wait(refused, JobStateKind::Failed).await;
    assert_eq!(rig.failure_reason(refused), "sequence-resume-parked");
    assert_eq!(
        rig.offer().await["error"]["reason"],
        "sequence-resume-parked"
    );
    assert!(mount.state().status.unwrap().at_park);

    rig.unpark().await;
    let mut events = rig.core.bus().subscribe();
    let job = rig.resume().await;
    let job = rig
        .core
        .jobs()
        .wait(job, Duration::from_secs(90))
        .await
        .unwrap();
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let mut captured = 0;
    while let Ok(entry) = events.try_recv() {
        captured += u32::from(matches!(&entry.event,
            Event::Imaging(ImagingEvent::Captured(image)) if image.target_name.as_deref() == Some("Test field")));
    }
    assert_eq!(captured, FRAMES - completed);
    let status = mount.state().status.unwrap();
    assert!(status.tracking);
    assert!((status.coordinates_j2000.dec.deg() - TARGET[1]).abs() < 0.1);
    // A finished run leaves nothing behind.
    assert!(rig.offer().await.is_null());
    assert!(!rig.state_file().exists());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn an_old_run_is_marked_or_not_offered() {
    let rig = Rig::interrupted(&[DeviceKind::Camera, DeviceKind::Mount]).await;
    let days_ago =
        |days: i64| (Timestamp::now() - SignedDuration::from_hours(24 * days)).to_string();
    rig.change_stored(|stored| stored["savedAt"] = json!(days_ago(2)));
    assert_eq!(rig.offer().await["earlierNight"], true);
    // The daemon has read the file, so another one looks at the older date.
    rig.change_stored(|stored| stored["savedAt"] = json!(days_ago(8)));
    let rig = rig.restarted().await;
    assert!(rig.offer().await.is_null());
    assert!(rig.state_file().exists());
    let response = rig
        .request(Method::POST, "/sequencer/resume", None, None)
        .await;
    let problem = decode(response, StatusCode::NOT_FOUND).await;
    assert_eq!(problem["reason"], "sequence-resume-none");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_run_can_be_discarded_and_a_damaged_file_is_set_aside() {
    let rig = Rig::interrupted(&[DeviceKind::Camera, DeviceKind::Mount]).await;
    let response = rig
        .request(Method::DELETE, "/sequencer/resume", None, None)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(rig.offer().await.is_null());
    assert!(!rig.state_file().exists());

    std::fs::write(rig.state_file(), "{\"version\":1,\"docu").unwrap();
    let rig = rig.restarted().await;
    assert!(rig.offer().await.is_null());
    assert!(!rig.state_file().exists());
    assert!(rig.state_file().with_extension("damaged").exists());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn unsafe_conditions_keep_everything_still() {
    let rig = Rig::interrupted(&[
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::SafetyMonitor,
    ])
    .await;
    rig.connect(&[DeviceKind::Mount]).await;
    rig.unpark().await;
    let mount = rig.core.equipment().mount().unwrap();
    let before = mount.state().status.unwrap().coordinates_j2000;
    std::fs::write(rig.root.path().join("unsafe"), "").unwrap();
    let refused = rig.resume().await;
    rig.wait(refused, JobStateKind::Failed).await;
    assert_eq!(rig.failure_reason(refused), "sequence-resume-unsafe");
    let after = mount.state().status.unwrap();
    assert!(!after.slewing);
    assert!((after.coordinates_j2000.dec.deg() - before.dec.deg()).abs() < 0.01);
    assert_eq!(
        rig.offer().await["error"]["reason"],
        "sequence-resume-unsafe"
    );
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_run_that_a_person_stopped_is_not_offered() {
    let rig = Rig::new(true).await;
    let mut wait = Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(60));
    decode(
        rig.request(
            Method::POST,
            "/sequencer/load",
            Some(json!(document(vec![wait]))),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let response = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(response, StatusCode::ACCEPTED).await).unwrap();
    rig.request(Method::POST, "/sequencer/stop", None, None)
        .await;
    rig.wait(job.id, JobStateKind::Cancelled).await;
    let rig = rig.restarted().await;
    assert!(rig.offer().await.is_null());
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_closed_dome_keeps_an_interrupted_sequence_waiting() {
    let rig = Rig::interrupted(&[DeviceKind::Camera, DeviceKind::Mount, DeviceKind::Dome]).await;
    rig.connect(&[DeviceKind::Mount, DeviceKind::Dome]).await;
    rig.unpark().await;
    rig.core
        .profiles()
        .patch_settings(
            rig.core.profiles().active().id,
            &json!({"domeSafety": {"closeOnUnsafe": true}}),
            None,
        )
        .unwrap();
    let refused = rig.resume().await;
    rig.wait(refused, JobStateKind::Failed).await;
    assert_eq!(rig.failure_reason(refused), "sequence-resume-dome-closed");
    let dome = rig.core.equipment().dome().unwrap();
    dome.open_shutter(&CancellationToken::new()).await.unwrap();
    let continued = rig.resume().await;
    let done = rig
        .core
        .jobs()
        .wait(continued, Duration::from_secs(90))
        .await
        .unwrap();
    assert_eq!(done.state, JobStateKind::Succeeded, "{:?}", done.outcome);
    shutdown(&rig.core, Duration::from_secs(3)).await;
}
