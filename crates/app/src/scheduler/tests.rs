// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The scheduler service on the simulator daemon, with a manual clock on the night of
//! 2027-03-20 at the default site (Munich).

use super::*;
use crate::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind,
    logging, paths::Roots, tokens::TokenStore,
};
use ferrosky_core::clock::ManualClock;
use ferrosky_core::meta::ImageMetadata;
use ferrosky_profile::settings::FilterSettings;
use ferrosky_scheduler::planner::Decision;
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

struct Rig {
    _data: tempfile::TempDir,
    flag: PathBuf,
    clock: Arc<ManualClock>,
    core: CoreHandle,
}

fn at(text: &str) -> Timestamp {
    format!("2027-03-20T{text}:00Z").parse().expect("time")
}

impl Rig {
    async fn start() -> Self {
        let data = tempfile::tempdir().expect("tempdir");
        let paths = Roots::under(data.path()).paths("s1-sched");
        paths.ensure_dirs().expect("dirs");
        let flag = data.path().join("unsafe.flag");
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(data.path().join("claims"));
        config.sim = Some(json!({
            "camera": {"width": 64, "height": 48},
            "safety": {"unsafeFlagFile": flag}
        }));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).expect("tokens");
        let clock = Arc::new(ManualClock::new(at("22:00")));
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "s1-sched".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        options.clock = clock.clone();
        let core = Core::start(options).await.expect("core");
        let id = core.profiles().active().id;
        core.profiles()
            .update_settings(id, |settings| {
                settings.filters = vec![FilterSettings {
                    id: Uuid::now_v7(),
                    name: "L".into(),
                    slot: 0,
                    focus_offset_steps: 0,
                    autofocus: None,
                }];
            })
            .expect("filters");
        Self {
            _data: data,
            flag,
            clock,
            core,
        }
    }

    fn scheduler(&self) -> &Arc<SchedulerService> {
        self.core.scheduler()
    }

    async fn connect(&self, kind: DeviceKind) {
        let job = self.core.connect_job(kind, None).expect("connect job");
        let done = self
            .core
            .jobs()
            .wait(job.id, Duration::from_secs(10))
            .await
            .expect("job");
        assert_eq!(done.state, JobStateKind::Succeeded, "{done:?}");
    }

    /// A project with one target (M81, always up at the site) and one L goal.
    async fn project(&self, wanted: u32, grading: bool) -> StoredProject {
        let project: Project = serde_json::from_value(json!({
            "name": "M81",
            "constraints": {"useHorizon": false},
            "grading": {"enabled": grading},
            "targets": [{
                "name": "M81",
                "coordinates": {"raDeg": 148.888, "decDeg": 69.065},
                "goals": [{"filter": "L", "exposureS": 120.0, "wanted": wanted}]
            }]
        }))
        .expect("project");
        self.scheduler()
            .create_project(project)
            .await
            .expect("created")
    }

    /// A saved light frame as the imaging service reports it.
    fn saved(captured_at: Timestamp, exposure_s: f64) -> Arc<ImageRecord> {
        Arc::new(ImageRecord {
            id: Uuid::now_v7(),
            captured_at,
            image_type: ImageType::Light,
            exposure: Duration::from_secs_f64(exposure_s),
            filter: Some("L".into()),
            target_name: Some("M81".into()),
            camera_name: "sim".into(),
            width: 64,
            height: 48,
            binning: 1,
            gain: Some(100),
            offset: Some(30),
            sensor_temperature_c: None,
            stats: None,
            stars: None,
            saved: true,
            file: None,
            meta: Arc::new(ImageMetadata::default()),
        })
    }

    fn emit_saved(&self, record: Arc<ImageRecord>) {
        self.core
            .bus()
            .emit(Event::Imaging(ImagingEvent::Saved(record)));
    }
}

async fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn acquired(service: &SchedulerService, project: Uuid) -> u32 {
    service
        .progress(project)
        .expect("progress")
        .iter()
        .flat_map(|t| t.goals.iter())
        .map(|g| g.acquired)
        .sum()
}

#[tokio::test]
async fn completed_light_in_a_visit_is_booked() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    let outcome = rig.scheduler().next().await.expect("decision");
    assert!(
        matches!(outcome.decision, Decision::Exposure { .. }),
        "{:?}",
        outcome.decision
    );
    rig.emit_saved(Rig::saved(at("22:00"), 120.0));
    let id = stored.project.id;
    until("the frame is booked", || {
        (acquired(rig.scheduler(), id) == 1).then_some(())
    })
    .await;
    let page = rig
        .scheduler()
        .frames(id, &FrameQuery::default())
        .expect("frames");
    assert_eq!(page.frames.len(), 1);
    assert_eq!(page.frames[0].grade, Grade::Accepted);
}

#[tokio::test]
async fn cancelled_exposure_books_nothing() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    rig.scheduler().next().await.expect("decision");
    // A cancelled exposure never reaches `Saved`; a captured but unsaved frame is no booking.
    let mut unsaved = (*Rig::saved(at("22:00"), 120.0)).clone();
    unsaved.saved = false;
    rig.emit_saved(Arc::new(unsaved));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(acquired(rig.scheduler(), stored.project.id), 0);
}

#[tokio::test]
async fn frame_outside_a_visit_is_ignored() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    // No decision was made, so there is no visit.
    rig.emit_saved(Rig::saved(at("22:00"), 120.0));
    tokio::time::sleep(Duration::from_millis(300)).await;
    // A frame with another exposure inside a visit does not match the decided goal.
    rig.scheduler().next().await.expect("decision");
    rig.emit_saved(Rig::saved(at("22:00"), 30.0));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(acquired(rig.scheduler(), stored.project.id), 0);
}

#[tokio::test]
async fn booking_is_flushed_before_the_next_decision() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    rig.scheduler().next().await.expect("decision");
    rig.emit_saved(Rig::saved(at("22:00"), 120.0));
    until("the frame is booked", || {
        (acquired(rig.scheduler(), stored.project.id) == 1).then_some(())
    })
    .await;
    // The ledger line is on disk (synced) before the next decision can use the progress.
    let file = rig
        .core
        .paths()
        .data
        .join("scheduler")
        .join("ledger")
        .join(format!("{}.jsonl", stored.project.id));
    let text = std::fs::read_to_string(file).expect("ledger file");
    assert!(text.contains("\"booked\""), "{text}");
    assert!(text.contains("\"cadence\""), "{text}");
    let outcome = rig.scheduler().next().await.expect("second decision");
    assert!(matches!(outcome.decision, Decision::Exposure { .. }));
    assert_eq!(acquired(rig.scheduler(), stored.project.id), 1);
}

#[tokio::test]
async fn grading_runs_off_the_capture_path() {
    let rig = Rig::start().await;
    let stored = rig.project(3, true).await;
    rig.scheduler().next().await.expect("decision");
    rig.emit_saved(Rig::saved(at("22:00"), 120.0));
    let id = stored.project.id;
    // Grading is asynchronous: the frame is booked (pending or already graded) and then graded
    // by the worker; without comparable frames it is accepted.
    let page = until("the frame is graded", || {
        let page = rig.scheduler().frames(id, &FrameQuery::default()).ok()?;
        (page.frames.first()?.grade == Grade::Accepted).then_some(page)
    })
    .await;
    assert_eq!(page.frames.len(), 1);
}

#[tokio::test]
async fn unsafe_event_invalidates_the_visit() {
    let rig = Rig::start().await;
    rig.connect(DeviceKind::SafetyMonitor).await;
    rig.project(3, false).await;
    rig.scheduler().next().await.expect("decision");
    assert!(rig.scheduler().visit_valid());
    std::fs::write(&rig.flag, b"unsafe").expect("flag");
    until("the visit is invalidated", || {
        (!rig.scheduler().visit_valid()).then_some(())
    })
    .await;
    let outcome = rig.scheduler().evaluate(None).await.expect("evaluate");
    assert!(
        matches!(outcome.decision, Decision::Wait { .. }),
        "{:?}",
        outcome.decision
    );
}

#[tokio::test]
async fn project_edit_ends_the_running_visit() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    rig.scheduler().next().await.expect("decision");
    assert!(rig.scheduler().visit_valid());
    let mut edited = stored.project.clone();
    edited.name = "M81 renamed".into();
    rig.scheduler()
        .replace_project(stored.project.id, Some(&stored.revision), edited)
        .await
        .expect("replaced");
    assert!(!rig.scheduler().visit_valid());
    // The running project cannot be deleted during its visit.
    let err = rig
        .scheduler()
        .delete_project(stored.project.id, None)
        .await
        .expect_err("active");
    assert!(matches!(err, SchedulerError::ProjectActive(_)), "{err:?}");
}

#[tokio::test]
async fn profile_site_change_invalidates_the_cache() {
    let rig = Rig::start().await;
    rig.project(3, false).await;
    rig.scheduler().next().await.expect("decision");
    assert!(rig.scheduler().visit_valid());
    let id = rig.core.profiles().active().id;
    rig.core
        .profiles()
        .update_settings(id, |settings| settings.site.longitude_deg = -100.0)
        .expect("site");
    until("the visit is invalidated", || {
        (!rig.scheduler().visit_valid()).then_some(())
    })
    .await;
    // The night was recomputed for the new site: it ends at the new local noon.
    let outcome = rig.scheduler().evaluate(None).await.expect("evaluate");
    let night = &rig.scheduler().night.lock();
    let slot = night.as_ref().expect("night cached");
    assert!(slot.night.night.end > at("22:00"));
    drop(outcome);
}

#[tokio::test]
async fn no_timer_drives_replanning() {
    let rig = Rig::start().await;
    rig.project(3, false).await;
    let mut events = rig.core.bus().subscribe();
    rig.scheduler().next().await.expect("decision");
    // The decision of this call may be published after it returns: wait for it first.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::Scheduler(event) = events.recv().await.expect("bus").event
                && matches!(*event, SchedulerEvent::Decision(_))
            {
                break;
            }
        }
    })
    .await
    .expect("the decision is published");
    tokio::time::sleep(Duration::from_millis(200)).await;
    while events.try_recv().is_ok() {}
    rig.clock.advance(Duration::from_secs(3600));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    while let Ok(stamped) = events.try_recv() {
        assert!(
            !matches!(stamped.event, Event::Scheduler(_)),
            "an event without a trigger: {:?}",
            stamped.event
        );
    }
}

#[tokio::test]
async fn keywords_written_only_in_a_visit() {
    let rig = Rig::start().await;
    let stored = rig.project(3, false).await;
    let headers = rig.scheduler().headers();
    let (start, end) = (at("22:00"), at("22:02"));
    assert!(headers(start, end).is_empty(), "no visit yet");
    rig.scheduler().next().await.expect("decision");
    let cards = headers(start, end);
    let keys: Vec<&str> = cards.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["FSKPROJ", "FSKTARG"]);
    match &cards[0].value {
        HeaderValue::Str(value) => assert_eq!(*value, stored.project.id.simple().to_string()),
        other => panic!("{other:?}"),
    }
    assert!(
        headers(at("21:00"), at("21:02")).is_empty(),
        "before the visit"
    );
    rig.scheduler().end_visit(VisitEnd::Stopped);
    until("the visit is cleared", || {
        headers(start, end).is_empty().then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_decision_does_not_replace_a_newer_one() {
    let rig = Rig::start().await;
    let scheduler = rig.scheduler();
    let old = scheduler.evaluate(None).await.expect("without projects");
    rig.project(1, false).await;
    let slow = scheduler.decision_number();
    let new = scheduler.next().await.expect("decision");
    assert_ne!(old, new);
    scheduler.publish_decision(slow, rig.clock.now(), &old);
    assert_eq!(scheduler.decision().expect("shown"), new);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_the_morning_the_preview_shows_the_coming_night() {
    let rig = Rig::start().await;
    rig.project(20, false).await;
    rig.clock.set(at("09:00"));
    let plan = rig.scheduler().preview(None, None).await.expect("preview");
    assert!(plan.blocks.len() > 1, "{plan:?}");
    // a run does not wait for the evening, and an explicit time is taken as it is
    let asked = rig
        .scheduler()
        .preview(Some(at("09:00")), None)
        .await
        .expect("preview");
    assert!(asked.blocks.is_empty(), "{asked:?}");
}
