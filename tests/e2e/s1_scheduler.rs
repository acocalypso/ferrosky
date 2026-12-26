// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Real, isolated scheduler nights using only simulator equipment.

use ferrosky_client::{Client, ClientConfig};
use ferrosky_proto::{DeviceKindDto, JobState};
use ferrosky_scheduler::{
    planner::Decision,
    wire::{FrameQuery, GradeChoice},
};
use ferrosky_testkit::{
    daemon::{self, Daemon, SpawnOptions},
    scheduler_projects_at_zenith,
};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(60);
const SITE: (f64, f64) = (48.137, 11.575);
const INSTANCE: &str = "s1-sched";

fn fields() -> [Value; 3] {
    scheduler_projects_at_zenith(jiff::Timestamp::now(), SITE)
}
fn single(wanted: u32) -> Value {
    let [mut p, _, _] = fields();
    let goals = p["targets"][0]["goals"].as_array_mut().unwrap();
    goals.truncate(1);
    goals[0]["wanted"] = json!(wanted);
    p
}
struct Night {
    client: Client,
    daemon: Daemon,
    root: tempfile::TempDir,
}

impl Night {
    async fn connect(daemon: &Daemon) -> Client {
        let client = Client::with_http_builder(
            ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
            reqwest::Client::builder().no_proxy(),
        )
        .unwrap();
        for kind in [
            DeviceKindDto::Camera,
            DeviceKindDto::Mount,
            DeviceKindDto::FilterWheel,
            DeviceKindDto::SafetyMonitor,
        ] {
            let job = client.connect_and_wait(kind, None, WAIT).await.unwrap();
            assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
        }
        client
    }
    async fn new(throttle: u32) -> Self {
        let root = tempfile::tempdir().unwrap();
        let flag = root.path().join("unsafe");
        let daemon = daemon::spawn(
            daemon::binary().await.unwrap(),
            root.path(),
            INSTANCE,
            SpawnOptions {
                port: Some(0),
                deployment: Some(format!(
                    "[sim.safety]\nunsafe_flag_file = {}\n",
                    json!(flag)
                )),
                ..SpawnOptions::default()
            },
        )
        .await
        .unwrap();
        let client = Self::connect(&daemon).await;
        let id = client.active_profile().await.unwrap().id;
        let filters = ["L", "R"].into_iter().enumerate().map(|(slot,name)| {
            json!({"id":Uuid::now_v7(),"name":name,"slot":slot,"focusOffsetSteps":0})
        }).collect::<Vec<_>>();
        let settings = json!({
            "guiding": {
                "internal":{"exposureS":0.1},
                "dither":{"settle":{"pixels":2.0,"timeS":0.0,"timeoutS":20.0}}
            },
            "site":{"latitudeDeg":SITE.0,"longitudeDeg":SITE.1},
            "scheduler":{
                "exposureThrottlePercent":throttle,
                "overheads":{"targetChangeS":2.0,"filterChangeS":1.0,"autofocusS":0.0,"flipS":5.0,"ditherS":0.0}
            },
            "filters":filters
        });
        client.patch_profile_settings(id, &settings).await.unwrap();
        Self {
            client,
            daemon,
            root,
        }
    }
    async fn add(&self, field: Value) -> Uuid {
        self.client
            .scheduler()
            .create_project(&serde_json::from_value(field).unwrap())
            .await
            .unwrap()
            .value
            .project
            .id
    }
    async fn start(&self) -> Uuid {
        self.start_with(false, None).await
    }
    async fn start_with(&self, guiding: bool, dither: Option<u32>) -> Uuid {
        if guiding {
            use ferrosky_proto::{GuiderConnectionRequest, GuiderSourceDto};
            let job = self
                .client
                .guider_connect(
                    &GuiderConnectionRequest {
                        source: Some(GuiderSourceDto::Simulator),
                    },
                    Some(WAIT),
                )
                .await
                .unwrap();
            assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
        }
        let mut doc = self
            .client
            .scheduler()
            .build(
                &serde_json::from_value(json!({
                    "options":{"unparkAtStart":false,"parkAtEnd":true},
                    "scheduler":{"targetOptions":{"acquisition":"none","startGuiding":guiding,"ditherEvery":dither}}
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        doc.root.triggers[0]
            .params
            .insert("maxWaitS".into(), json!(120));
        self.client.sequencer_load(&doc, None).await.unwrap();
        self.client.sequencer_start(false, None).await.unwrap().id
    }
    async fn finish(&self, id: Uuid) {
        let job = self.client.wait_job(id, WAIT).await.unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    }
    async fn acquired(&self, id: Uuid) -> u32 {
        self.client.scheduler().progress(id).await.unwrap()[0].goals[0].acquired
    }
}

#[tokio::test]
async fn throttle_without_grading() {
    let night = Night::new(125).await;
    let id = night.add(single(4)).await;
    night.finish(night.start().await).await;
    assert_eq!(night.acquired(id).await, 5);
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn regrade_updates_progress_and_decision() {
    let night = Night::new(100).await;
    let mut field = single(1);
    field["grading"] = json!({"enabled":true});
    let id = night.add(field).await;
    night.finish(night.start().await).await;
    let scheduler = night.client.scheduler();
    let frame = scheduler
        .frames(id, &FrameQuery::default())
        .await
        .unwrap()
        .frames[0]
        .image_id;
    scheduler
        .grade_frame(id, frame, GradeChoice::Rejected)
        .await
        .unwrap();
    assert_eq!(
        scheduler.progress(id).await.unwrap()[0].goals[0].rejected,
        1
    );
    assert!(matches!(
        scheduler.evaluate(None).await.unwrap().decision,
        Decision::Exposure { .. }
    ));
    scheduler
        .grade_frame(id, frame, GradeChoice::Accepted)
        .await
        .unwrap();
    assert!(matches!(
        scheduler.evaluate(None).await.unwrap().decision,
        Decision::Done
    ));
    night.daemon.shutdown().await.unwrap();
}

impl Night {
    async fn check_running(&self) {
        let s = self.client.sequencer_state().await.unwrap();
        assert_eq!(
            s.status,
            ferrosky_sequencer::runtime::RunStatus::Running,
            "{s:?}"
        );
    }
    async fn exposing(&self) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !self
                .client
                .camera_state()
                .await
                .unwrap()
                .status
                .is_some_and(|s| s.state == ferrosky_proto::CameraStateKind::Exposing)
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn aborted_exposure_is_not_booked() {
    let night = Night::new(100).await;
    let mut field = single(1);
    field["targets"][0]["goals"][0]["exposureS"] = json!(15.);
    let id = night.add(field).await;
    let job = night.start().await;
    night.exposing().await;
    night.client.sequencer_stop().await.unwrap();
    let stopped = night.client.wait_job(job, WAIT).await.unwrap();
    assert_eq!(stopped.state, JobState::Cancelled, "{stopped:?}");
    assert_eq!(night.acquired(id).await, 0);
    night.daemon.shutdown().await.unwrap();
}

fn choice(d: &Decision) -> (Uuid, Uuid) {
    let Decision::Exposure {
        target_id, goal_id, ..
    } = d
    else {
        panic!("expected an exposure, got {d:?}")
    };
    (*target_id, *goal_id)
}

#[tokio::test]
async fn preview_matches_the_run() {
    let night = Night::new(100).await;
    let id = night.add(fields()[0].clone()).await;
    let scheduler = night.client.scheduler();
    let preview = scheduler.preview(None, None).await.unwrap();
    assert_eq!(night.acquired(id).await, 0);
    let job = night.start().await;
    night.exposing().await;
    assert_eq!(
        choice(&preview.first.decision),
        choice(&scheduler.decision().await.unwrap().decision)
    );
    night.finish(job).await;
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn decision_reasons_are_exposed() {
    use ferrosky_scheduler::planner::Rejection;
    let night = Night::new(100).await;
    let mut low = fields()[1].clone();
    low["targets"][0]["coordinates"]["decDeg"] = json!(-85.);
    let below = night.add(low).await;
    night.add(single(2)).await;
    let job = night.start().await;
    night.exposing().await;
    let outcome = night.client.scheduler().decision().await.unwrap();
    assert!(
        outcome.rejections.iter().any(|row| row.project_id == below
            && matches!(
                row.reason,
                Rejection::NotVisible | Rejection::VisibleLater { .. }
            )),
        "{outcome:?}"
    );
    night.finish(job).await;
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn progress_matches_saved_frames() {
    let night = Night::new(100).await;
    let id = night.add(fields()[0].clone()).await;
    night.finish(night.start().await).await;
    let scheduler = night.client.scheduler();
    let progress = scheduler.progress(id).await.unwrap();
    let frames = scheduler
        .frames(id, &FrameQuery::default())
        .await
        .unwrap()
        .frames;
    let images = night
        .client
        .images(&ferrosky_proto::ImageListQuery::default())
        .await
        .unwrap()
        .items;
    assert_eq!(images.len(), 2);
    assert_eq!(frames.len(), images.len());
    for goal in &progress[0].goals {
        assert_eq!(goal.acquired, goal.accepted + goal.rejected + goal.pending);
        assert_eq!(goal.acquired, 1);
        let frame = frames.iter().find(|f| f.goal_id == goal.goal_id).unwrap();
        let image = images.iter().find(|i| i.id == frame.image_id).unwrap();
        assert!(image.saved);
        assert_eq!(image.filter, frame.filter);
        let file = night
            .daemon
            .images_dir
            .join(image.file_name.as_ref().unwrap());
        let bytes = tokio::fs::read(file).await.unwrap();
        for (key, value) in [("FSKPROJ", id), ("FSKTARG", progress[0].target_id)] {
            let card = bytes
                .as_chunks::<80>()
                .0
                .iter()
                .copied()
                .find(|card| card.starts_with(key.as_bytes()))
                .unwrap();
            assert!(String::from_utf8_lossy(&card).contains(&value.simple().to_string()));
        }
    }
    assert!(
        night
            .client
            .mount_state()
            .await
            .unwrap()
            .status
            .unwrap()
            .at_park
    );
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn progress_survives_restart() {
    let mut night = Night::new(100).await;
    let mut project = fields()[0].clone();
    project["exposureOrder"] = json!({"cycle":{"framesPerSwitch":1}});
    for goal in project["targets"][0]["goals"].as_array_mut().unwrap() {
        goal["wanted"] = json!(2);
    }
    let id = night.add(project).await;
    night.start().await;
    tokio::time::timeout(Duration::from_secs(15), async {
        while night.acquired(id).await == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    night.daemon.kill().await.unwrap();
    night.daemon = daemon::respawn(
        daemon::binary().await.unwrap(),
        night.root.path(),
        INSTANCE,
        0,
        true,
        night.daemon.admin_token.clone(),
        night.daemon.read_token.clone(),
    )
    .await
    .unwrap();
    night.client = Night::connect(&night.daemon).await;
    let scheduler = night.client.scheduler();
    let progress = scheduler.progress(id).await.unwrap();
    assert_eq!(progress[0].goals[0].acquired, 1);
    assert_eq!(progress[0].goals[1].acquired, 0);
    assert_eq!(
        choice(&scheduler.evaluate(None).await.unwrap().decision).1,
        progress[0].goals[1].goal_id
    );
    night.finish(night.start().await).await;
    assert!(
        scheduler.progress(id).await.unwrap()[0]
            .goals
            .iter()
            .all(|goal| goal.acquired == 2)
    );
    assert_eq!(
        scheduler
            .frames(id, &FrameQuery::default())
            .await
            .unwrap()
            .frames
            .len(),
        4
    );
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejected_frames_get_more_time() {
    let night = Night::new(100).await;
    let mut field = single(1);
    field["name"] = json!("C");
    field["grading"] = json!({"enabled":true,"maxGuideRmsArcsec":0.0001});
    // Long enough for a guide step during every frame, also on a busy computer: a frame without
    // one has no guiding value to be rejected for.
    field["targets"][0]["goals"][0]["exposureS"] = json!(3.0);
    let id = night.add(field).await;
    let job = night.start_with(true, None).await;
    tokio::time::timeout(Duration::from_secs(105), async {
        loop {
            night.check_running().await;
            let progress = night.client.scheduler().progress(id).await.unwrap();
            let goal = &progress[0].goals[0];
            assert_eq!(goal.accepted, 0, "{goal:?}");
            if goal.rejected > goal.wanted {
                assert!(goal.acquired > goal.wanted);
                assert!(!goal.complete);
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap();
    night.client.sequencer_stop().await.unwrap();
    night.client.wait_job(job, WAIT).await.unwrap();
    night.daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn three_projects_run_with_an_unsafe_period() {
    use ferrosky_scheduler::planner::WaitReason;
    let night = Night::new(100).await;
    let [a, b, c] = fields();
    let projects = [night.add(a).await, night.add(b).await, night.add(c).await];
    let scheduler = night.client.scheduler();
    scheduler.set_priorities(&projects).await.unwrap();
    let job = night.start_with(true, Some(2)).await;
    // The full-resolution simulated guider calibrates in real time. Watch the
    // actual visit, since the decision shown can already refer to the next field.
    tokio::time::timeout(Duration::from_secs(85), async {
        loop {
            night.check_running().await;
            let current = scheduler.status().await.unwrap().visit;
            if current.is_some_and(|visit| visit.project_id == projects[1])
                && night
                    .client
                    .camera_state()
                    .await
                    .unwrap()
                    .status
                    .is_some_and(|s| s.state == ferrosky_proto::CameraStateKind::Exposing)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("project B did not start an exposure");
    let flag = night.root.path().join("unsafe");
    tokio::fs::write(&flag, b"unsafe").await.unwrap();
    let start = jiff::Timestamp::now();
    tokio::time::sleep(Duration::from_secs(20)).await;
    let status = scheduler.status().await.unwrap();
    let unsafe_decision = scheduler.decision().await.unwrap().decision;
    let end = jiff::Timestamp::now();
    tokio::fs::remove_file(flag).await.unwrap();
    assert!(!status.running, "{status:?}");
    assert!(matches!(
        unsafe_decision,
        Decision::Wait {
            reason: WaitReason::Unsafe,
            ..
        }
    ));
    night.finish(job).await;
    for id in projects {
        let frames = scheduler
            .frames(id, &FrameQuery::default())
            .await
            .unwrap()
            .frames;
        assert_eq!(frames.len(), 2);
        assert!(
            frames
                .iter()
                .all(|f| f.captured_at < start || f.captured_at >= end)
        );
    }
    assert!(
        night
            .client
            .mount_state()
            .await
            .unwrap()
            .status
            .unwrap()
            .at_park
    );
    night.daemon.shutdown().await.unwrap();
}
