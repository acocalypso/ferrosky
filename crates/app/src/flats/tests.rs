// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat run state machine on the simulator: every phase, transition, cancellation point and
//! cover prompt outcome, plus sky flats converging on a changing sky.

use super::*;
use crate::{
    Core, CoreOptions, InstanceIdentity, config::DaemonConfig, events::Event, jobs::JobStateKind,
    logging, paths::Roots, prompt::PromptEvent, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{CancellationToken, kind::DeviceKind, meta::ImageType};
use ferrosky_equipment::{CalibratorState, CoverState};
use ferrosky_imaging::history::ImageFilter;
use ferrosky_proto::{FlatFrameEvent, FlatRunStatus};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

const PANEL_RIG: [DeviceKind; 4] = [
    DeviceKind::Camera,
    DeviceKind::FilterWheel,
    DeviceKind::FlatDevice,
    DeviceKind::SafetyMonitor,
];
const SKY_RIG: [DeviceKind; 2] = [DeviceKind::Camera, DeviceKind::SafetyMonitor];
const RUN_LIMIT: Duration = Duration::from_secs(60);

struct Rig {
    _data: tempfile::TempDir,
    core: CoreHandle,
    frames: Arc<Mutex<Vec<FlatFrameEvent>>>,
}

impl Rig {
    async fn start(kinds: &[DeviceKind], sky_change_per_s: f64) -> Self {
        Self::start_with(kinds, sky_change_per_s, true).await
    }

    /// A rig whose main camera has no mechanical shutter, so dark flats need a cover.
    async fn shutterless(kinds: &[DeviceKind]) -> Self {
        Self::start_with(kinds, 0.0, false).await
    }

    async fn start_with(kinds: &[DeviceKind], sky_change_per_s: f64, shutter: bool) -> Self {
        let data = tempfile::tempdir().unwrap();
        let paths = Roots::under(data.path()).paths("flat-run-test");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(data.path().join("claims"));
        config.sim = Some(json!({
            "camera": {"width": 64, "height": 48, "mechanicalShutter": shutter},
            "sky": {
                "skyEPerArcsec2S": 26000.0,
                "starDensityPerSqDeg": 0.0,
                "skyChangePerS": sky_change_per_s
            }
        }));
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "flat-run-test".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        for &kind in kinds {
            let job = core.connect_job(kind, None).unwrap();
            let connected = core
                .jobs()
                .wait(job.id, Duration::from_secs(8))
                .await
                .unwrap();
            assert_eq!(connected.state, JobStateKind::Succeeded, "{connected:?}");
        }
        let frames = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&frames);
        let mut events = core.bus().subscribe();
        tokio::spawn(async move {
            while let Ok(entry) = events.recv().await {
                if let Event::FlatFrame(frame) = &entry.event {
                    seen.lock().push(frame.as_ref().clone());
                }
            }
        });
        Self {
            _data: data,
            core,
            frames,
        }
    }

    fn start_run(&self, entries: Vec<PlannedEntry>, cover: CoverPolicy) -> Uuid {
        self.start_plan(FlatRunPlan {
            entries,
            keep_panel_closed: None,
            cover,
            stop_on_failure: false,
            dither: true,
        })
    }

    fn start_plan(&self, plan: FlatRunPlan) -> Uuid {
        self.core.flat_run_job(RUN_KIND, plan).unwrap().id
    }

    async fn finish(&self, id: Uuid) -> JobSnapshot {
        let job = tokio::time::timeout(RUN_LIMIT, async {
            loop {
                let job = self.core.jobs().wait(id, Duration::from_secs(1)).await;
                if let Some(job) = job.filter(|job| job.state.is_finished()) {
                    return job;
                }
            }
        })
        .await
        .expect("the flat run did not finish");
        self.core.imaging().flush().await;
        job
    }

    fn status(&self, id: Uuid) -> FlatRunStatus {
        let job = self.core.jobs().get(id).unwrap();
        serde_json::from_value(job.progress.detail.unwrap()).unwrap()
    }

    async fn wait_for(&self, id: Uuid, what: &str, done: impl Fn(&FlatRunStatus) -> bool) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if self
                    .core
                    .jobs()
                    .get(id)
                    .and_then(|job| job.progress.detail)
                    .and_then(|detail| serde_json::from_value::<FlatRunStatus>(detail).ok())
                    .is_some_and(|status| done(&status))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the run never reached {what}"));
    }

    fn images(&self) -> Vec<Arc<ferrosky_imaging::ImageRecord>> {
        self.core
            .imaging()
            .catalog()
            .list(&ImageFilter::default(), None, 500)
            .0
    }

    fn calibrator(&self) -> Option<CalibratorState> {
        self.core
            .equipment()
            .flat_device()?
            .state()
            .status?
            .calibrator
    }

    fn cover(&self) -> Option<CoverState> {
        self.core.equipment().flat_device()?.state().status?.cover
    }

    async fn stop(self) {
        shutdown(&self.core, Duration::from_secs(3)).await;
    }
}

fn result(job: &JobSnapshot) -> FlatRunStatus {
    match &job.outcome {
        Some(JobOutcome::Succeeded(value)) => serde_json::from_value(value.clone()).unwrap(),
        Some(JobOutcome::Failed { extra, .. }) => {
            serde_json::from_value(extra.get("run").cloned().unwrap()).unwrap()
        }
        other => panic!("no run result: {other:?}"),
    }
}

fn failure(job: &JobSnapshot) -> String {
    match &job.outcome {
        Some(JobOutcome::Failed { message, .. }) => message.clone(),
        other => panic!("expected a failed run: {other:?}"),
    }
}

fn entry(mode: FlatMode, filter: Option<&str>, params: &Value) -> PlannedEntry {
    let mut request: FlatEntryRequest = serde_json::from_value(params.clone()).unwrap();
    request.mode = mode;
    request.filter = filter.map(str::to_owned);
    let mut capture = CaptureRequest::new(Duration::from_secs(1), ImageType::Flat);
    capture.filter = if mode.is_dark() {
        None
    } else {
        request.filter.clone()
    };
    capture.save = false;
    check_entry(&request).unwrap();
    PlannedEntry { request, capture }
}

/// Full panel output lands the first probe (the midpoint 0.45 s) on 50 % through L.
fn panel(count: u32, dark_count: u32) -> Value {
    json!({"mode": "autoExposure", "count": count, "darkCount": dark_count,
           "minExposureS": 0.2, "maxExposureS": 0.7, "brightness": 255})
}

fn sky(count: u32, dark_count: u32) -> Value {
    json!({"mode": "sky", "count": count, "darkCount": dark_count,
           "minExposureS": 0.01, "maxExposureS": 3.0})
}

const UNATTENDED: CoverPolicy = CoverPolicy::Unattended { confirmed: false };

fn prompt(timeout: Duration) -> CoverPolicy {
    CoverPolicy::Prompt { timeout }
}

/// Exit criterion: sim sky flats converge to the target ADU while the sky darkens.
#[tokio::test]
async fn sky_flats_converge_on_a_darkening_sky() {
    // The sky loses 14 % of its brightness per second, a fast dusk.
    let rig = Rig::start(&SKY_RIG, -0.15).await;
    let id = rig.start_run(
        vec![entry(FlatMode::Sky, None, &sky(8, 0))],
        prompt(Duration::from_secs(5)),
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let status = result(&job);
    let entry = &status.entries[0];
    assert_eq!(entry.state, FlatItemState::Succeeded);
    assert_eq!(entry.frames_done, 8);
    let frames = rig.frames.lock().clone();
    let kept: Vec<_> = frames.iter().filter(|frame| frame.accepted).collect();
    assert_eq!(kept.len(), 8);
    for frame in &kept {
        let target = frame.target_adu.unwrap();
        assert!(
            (frame.adu - target).abs() <= 0.1 * target,
            "frame {} ADU is off target {target}",
            frame.adu
        );
    }
    // The exposure follows the darkening sky.
    assert!(
        kept.last().unwrap().exposure_s > kept[0].exposure_s * 1.3,
        "{kept:?}"
    );
    // The trend prediction keeps the frames centred on the target, not lagging behind it.
    let mean = kept.iter().map(|frame| frame.level).sum::<f64>() / 8.0;
    assert!((mean - 0.5).abs() < 0.015, "mean level {mean}");
    // The last retained frame, measured again independently, matches the live reading.
    let image = rig.core.imaging().last_captured().unwrap();
    let last = kept.last().unwrap();
    assert_eq!(Some(image.id()), last.image_id);
    let raw = &image.frame;
    let stats = ferrosky_image::statistics(&raw.pixels, raw.width, raw.height, raw.bit_depth);
    assert!((stats.mean - last.adu).abs() < 1e-6);
    rig.stop().await;
}

#[tokio::test]
async fn sky_flats_follow_a_brightening_dawn() {
    let rig = Rig::start(&SKY_RIG, 0.08).await;
    let id = rig.start_run(
        vec![entry(FlatMode::Sky, None, &sky(5, 0))],
        prompt(Duration::from_secs(5)),
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let frames = rig.frames.lock().clone();
    let kept: Vec<_> = frames.iter().filter(|frame| frame.accepted).collect();
    assert_eq!(kept.len(), 5);
    assert!(kept.last().unwrap().exposure_s < kept[0].exposure_s);
    rig.stop().await;
}

/// Every sky flat sees the stars somewhere else, close to the first position.
#[tokio::test]
async fn a_tracking_mount_moves_a_little_between_sky_flats() {
    let rig = Rig::start(
        &[
            DeviceKind::Camera,
            DeviceKind::SafetyMonitor,
            DeviceKind::Mount,
        ],
        0.0,
    )
    .await;
    let mount = rig.core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    mount
        .set_tracking(ferrosky_equipment::TrackingMode::Sidereal)
        .await
        .unwrap();
    let mut spreads = Vec::new();
    for dither in [true, false] {
        let id = rig
            .core
            .flat_run_job(
                RUN_KIND,
                FlatRunPlan {
                    entries: vec![entry(FlatMode::Sky, None, &sky(3, 0))],
                    keep_panel_closed: None,
                    cover: UNATTENDED,
                    stop_on_failure: false,
                    dither,
                },
            )
            .unwrap()
            .id;
        let job = rig.finish(id).await;
        assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
        assert_eq!(result(&job).warnings, Vec::<String>::new());
        let positions: Vec<_> = result(&job).entries[0]
            .image_ids
            .iter()
            .map(|id| {
                let image = rig.core.imaging().catalog().get(*id).unwrap();
                let at = image.meta.telescope.coordinates.unwrap();
                (at.ra.deg(), at.dec.deg())
            })
            .collect();
        assert_eq!(positions.len(), 3);
        // Declination between two frames, arcseconds.
        let steps: Vec<f64> = positions
            .windows(2)
            .map(|pair| (pair[1].1 - pair[0].1).abs() * 3600.0)
            .collect();
        spreads.push(steps);
    }
    // The direction is random, so a single step can go almost along right ascension.
    assert!(
        spreads[0].iter().all(|step| *step < 200.0) && spreads[0].iter().any(|step| *step > 0.1),
        "{spreads:?}"
    );
    assert!(spreads[1].iter().all(|step| *step < 0.1), "{spreads:?}");
    rig.stop().await;
}

/// Multi-filter run with dark flats: phases in order, darks after all lights with each
/// entry's own exposure, light off and the cover restored.
#[tokio::test]
async fn multi_filter_run_with_dark_flats() {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    let panel_device = rig.core.equipment().flat_device().unwrap();
    panel_device
        .open_cover(&CancellationToken::new())
        .await
        .unwrap();
    let wide = json!({"mode": "autoExposure", "count": 1, "darkCount": 1,
                      "minExposureS": 0.2, "maxExposureS": 2.0, "brightness": 255});
    let id = rig.start_run(
        vec![
            entry(FlatMode::AutoExposure, Some("L"), &panel(2, 2)),
            entry(FlatMode::AutoExposure, Some("R"), &wide),
        ],
        prompt(Duration::from_secs(5)),
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let status = result(&job);
    assert_eq!(status.phase, FlatRunPhase::Finished);
    for entry in &status.entries {
        assert_eq!(entry.state, FlatItemState::Succeeded);
        assert_eq!(entry.dark_state, Some(FlatItemState::Succeeded));
        assert_eq!(entry.frames_done, entry.count);
        assert_eq!(entry.dark_frames_done, entry.dark_count);
    }
    let images = rig.images();
    let darks: Vec<_> = images
        .iter()
        .filter(|image| image.image_type == ImageType::DarkFlat)
        .collect();
    let flats: Vec<_> = images
        .iter()
        .filter(|image| image.image_type == ImageType::Flat)
        .collect();
    assert_eq!((flats.len(), darks.len()), (3, 3));
    // Every dark flat comes after the last light flat.
    let last_flat = flats.iter().map(|image| image.captured_at).max().unwrap();
    assert!(darks.iter().all(|image| image.captured_at > last_flat));
    // The R filter passes about half the light of L, so its flats and darks are longer.
    let frames = rig.frames.lock().clone();
    let exposure = |index: u32, dark: bool| {
        frames
            .iter()
            .find(|frame| frame.accepted && frame.entry_index == index && frame.dark == dark)
            .unwrap()
            .exposure_s
    };
    assert!(exposure(1, false) > 1.5 * exposure(0, false));
    assert!((exposure(0, true) - exposure(0, false)).abs() < 1e-9);
    assert!((exposure(1, true) - exposure(1, false)).abs() < 1e-9);
    assert!(
        frames
            .iter()
            .filter(|frame| frame.dark)
            .all(|frame| frame.target_adu.is_none())
    );
    assert_eq!(rig.calibrator(), Some(CalibratorState::Off));
    assert_eq!(rig.cover(), Some(CoverState::Open));
    // Both light entries were trained.
    assert_eq!(rig.core.flat_trained_exposures().await.unwrap().len(), 2);
    rig.stop().await;
}

/// A failed entry skips its dark flats and the run continues; the job fails and names it.
#[tokio::test]
async fn failed_entry_does_not_stop_the_run() {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    let id = rig.start_run(
        vec![
            entry(
                FlatMode::Trained,
                Some("Ha"),
                &json!({"mode": "trained", "count": 1, "darkCount": 1}),
            ),
            entry(FlatMode::AutoExposure, Some("L"), &panel(1, 0)),
        ],
        prompt(Duration::from_secs(5)),
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Failed);
    assert!(
        failure(&job).starts_with("flat entry 1: no trained flat"),
        "{}",
        failure(&job)
    );
    let status = result(&job);
    assert_eq!(status.entries[0].state, FlatItemState::Failed);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Skipped));
    assert_eq!(status.entries[1].state, FlatItemState::Succeeded);
    assert_eq!(rig.calibrator(), Some(CalibratorState::Off));
    // A failed run leaves a motorized cover closed.
    assert_eq!(rig.cover(), Some(CoverState::Closed));
    rig.stop().await;
}

#[tokio::test]
async fn stop_on_failure_skips_the_remaining_entries() {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    let id = rig.start_plan(FlatRunPlan {
        entries: vec![
            entry(
                FlatMode::Trained,
                None,
                &json!({"mode": "trained", "count": 1}),
            ),
            entry(FlatMode::AutoExposure, Some("L"), &panel(1, 1)),
        ],
        keep_panel_closed: None,
        cover: prompt(Duration::from_secs(5)),
        dither: false,
        stop_on_failure: true,
    });
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Failed);
    let status = result(&job);
    assert_eq!(status.entries[0].state, FlatItemState::Failed);
    assert_eq!(status.entries[1].state, FlatItemState::Skipped);
    assert_eq!(status.entries[1].dark_state, Some(FlatItemState::Skipped));
    assert!(rig.images().is_empty());
    rig.stop().await;
}

/// Trained and trained-dark entries reuse what an earlier run stored.
#[tokio::test]
async fn trained_entries_reuse_stored_exposures() {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    let first = rig.start_run(
        vec![entry(FlatMode::AutoExposure, Some("L"), &panel(1, 0))],
        UNATTENDED,
    );
    assert_eq!(rig.finish(first).await.state, JobStateKind::Succeeded);
    let id = rig.start_run(
        vec![
            entry(
                FlatMode::TrainedDark,
                Some("L"),
                &json!({"mode": "trainedDark", "count": 2}),
            ),
            entry(
                FlatMode::Trained,
                Some("L"),
                &json!({"mode": "trained", "count": 2}),
            ),
        ],
        UNATTENDED,
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let status = result(&job);
    assert!(status.entries.iter().all(|entry| entry.frames_done == 2));
    let frames = rig.frames.lock().clone();
    let trained: Vec<_> = frames.iter().filter(|frame| frame.job_id == id).collect();
    // Light flats first, the trained dark entry in the dark phase.
    assert!(!trained[0].dark && trained[3].dark);
    assert!(
        trained
            .iter()
            .all(|frame| (frame.exposure_s - trained[0].exposure_s).abs() < 1e-9)
    );
    let dark = rig
        .images()
        .into_iter()
        .filter(|image| image.image_type == ImageType::DarkFlat)
        .count();
    assert_eq!(dark, 2);
    rig.stop().await;
}

/// Sky flats then dark flats without a flat device or shutter: the dark cover is confirmed
/// through a `flatCover` prompt whose id is in the run status.
async fn dark_prompt_run(rig: &Rig, timeout: Duration) -> (Uuid, crate::prompt::Prompt) {
    let id = rig.start_run(
        vec![entry(FlatMode::Sky, None, &sky(1, 1))],
        prompt(timeout),
    );
    rig.wait_for(id, "the cover prompt", |status| {
        status.phase == FlatRunPhase::AwaitingCover && status.prompt_id.is_some()
    })
    .await;
    let status = rig.status(id);
    let open = rig.core.prompts().open();
    assert_eq!(open.len(), 1);
    assert_eq!(Some(open[0].id), status.prompt_id);
    assert_eq!(open[0].kind, PromptKind::FlatCover);
    assert_eq!(status.entries[0].state, FlatItemState::Succeeded);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Running));
    (id, open[0].clone())
}

use crate::prompt::PromptKind;

#[tokio::test]
async fn cover_prompt_confirmed_runs_the_dark_flats() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let (id, prompt) = dark_prompt_run(&rig, Duration::from_secs(30)).await;
    rig.core.prompts().answer(prompt.id, 0).unwrap();
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let status = result(&job);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Succeeded));
    assert_eq!(status.prompt_id, None);
    rig.stop().await;
}

#[tokio::test]
async fn cover_prompt_skip_skips_the_dark_flats() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let (id, prompt) = dark_prompt_run(&rig, Duration::from_secs(30)).await;
    rig.core.prompts().answer(prompt.id, 1).unwrap();
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let status = result(&job);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Skipped));
    assert!(
        status.entries[0]
            .error
            .as_deref()
            .unwrap()
            .contains("skipped")
    );
    rig.stop().await;
}

#[tokio::test]
async fn cover_prompt_timeout_fails_the_dark_flats() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let closed = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&closed);
    let mut events = rig.core.bus().subscribe();
    tokio::spawn(async move {
        while let Ok(entry) = events.recv().await {
            if let Event::Prompt(PromptEvent::Closed { by_timeout, .. }) = &entry.event {
                seen.lock().push(*by_timeout);
            }
        }
    });
    let (id, _) = dark_prompt_run(&rig, Duration::from_millis(600)).await;
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Failed);
    assert!(failure(&job).contains("timed out"), "{}", failure(&job));
    let status = result(&job);
    assert_eq!(status.entries[0].state, FlatItemState::Succeeded);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Failed));
    assert_eq!(closed.lock().as_slice(), &[true]);
    rig.stop().await;
}

#[tokio::test]
async fn cover_prompt_abort_cancels_the_run() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let (id, prompt) = dark_prompt_run(&rig, Duration::from_secs(30)).await;
    rig.core.prompts().answer(prompt.id, 2).unwrap();
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Cancelled);
    let status = rig.status(id);
    assert_eq!(status.phase, FlatRunPhase::Finished);
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Cancelled));
    rig.stop().await;
}

#[tokio::test]
async fn cancelling_while_awaiting_the_cover_closes_the_prompt() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let (id, _) = dark_prompt_run(&rig, Duration::from_secs(30)).await;
    let _ = rig.core.jobs().cancel(id);
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Cancelled);
    assert_eq!(rig.core.prompts().open().len(), 0);
    assert_eq!(
        rig.status(id).entries[0].dark_state,
        Some(FlatItemState::Cancelled)
    );
    rig.stop().await;
}

/// Unattended runs (sequencer instructions) never prompt: uncovered dark flats fail.
#[tokio::test]
async fn unattended_dark_flats_need_a_cover() {
    let rig = Rig::shutterless(&SKY_RIG).await;
    let id = rig.start_run(vec![entry(FlatMode::Sky, None, &sky(1, 1))], UNATTENDED);
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Failed);
    assert!(failure(&job).contains("closed cover"), "{}", failure(&job));
    assert_eq!(rig.core.prompts().open().len(), 0);
    let confirmed = rig.start_run(
        vec![entry(FlatMode::Sky, None, &sky(1, 1))],
        CoverPolicy::Unattended { confirmed: true },
    );
    assert_eq!(rig.finish(confirmed).await.state, JobStateKind::Succeeded);
    rig.stop().await;
}

/// Interactive sky flats open a closed motorized cover and switch the panel light off.
#[tokio::test]
async fn interactive_sky_flats_open_the_cover_and_restore_it() {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    assert_eq!(rig.cover(), Some(CoverState::Closed));
    let id = rig.start_run(
        vec![
            entry(FlatMode::AutoExposure, Some("L"), &panel(1, 0)),
            entry(FlatMode::Sky, Some("L"), &sky(1, 0)),
        ],
        prompt(Duration::from_secs(5)),
    );
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    // The cover was closed at the start, so it is closed again.
    assert_eq!(rig.cover(), Some(CoverState::Closed));
    assert_eq!(rig.calibrator(), Some(CalibratorState::Off));
    rig.stop().await;
}

async fn cancel_in_phase(phase: FlatRunPhase, entries: Vec<PlannedEntry>) {
    let rig = Rig::start(&PANEL_RIG, 0.0).await;
    let panel_device = rig.core.equipment().flat_device().unwrap();
    panel_device
        .open_cover(&CancellationToken::new())
        .await
        .unwrap();
    let id = rig.start_run(entries, prompt(Duration::from_secs(30)));
    rig.wait_for(id, &format!("{phase:?}"), |status| status.phase == phase)
        .await;
    let cancelled = rig.core.jobs().cancel(id).unwrap();
    assert!(!cancelled.state.is_finished() || cancelled.state == JobStateKind::Cancelled);
    let job = rig.finish(id).await;
    assert_eq!(job.state, JobStateKind::Cancelled, "{phase:?}");
    let status = rig.status(id);
    assert_eq!(status.phase, FlatRunPhase::Finished);
    for entry in &status.entries {
        assert!(entry.state.is_terminal(), "{phase:?}: {entry:?}");
        assert!(entry.dark_state.is_none_or(FlatItemState::is_terminal));
        assert_ne!(entry.state, FlatItemState::Pending);
    }
    assert!(
        status
            .entries
            .iter()
            .any(|entry| entry.state == FlatItemState::Cancelled
                || entry.dark_state == Some(FlatItemState::Cancelled))
    );
    // The light goes off; a cancelled run leaves the cover as it is (closed for the panel).
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.calibrator() != Some(CalibratorState::Off) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the flat illuminator stayed on after cancellation");
    assert_eq!(rig.cover(), Some(CoverState::Closed));
    rig.stop().await;
}

#[tokio::test]
async fn cancel_while_calibrating() {
    let slow = json!({"mode": "autoExposure", "count": 1,
                      "minExposureS": 5.0, "maxExposureS": 5.0, "brightness": 255});
    cancel_in_phase(
        FlatRunPhase::Calibrating,
        vec![
            entry(FlatMode::AutoExposure, Some("L"), &slow),
            entry(FlatMode::AutoExposure, Some("R"), &panel(1, 0)),
        ],
    )
    .await;
}

#[tokio::test]
async fn cancel_while_acquiring() {
    cancel_in_phase(
        FlatRunPhase::Acquiring,
        vec![entry(FlatMode::AutoExposure, Some("L"), &panel(30, 2))],
    )
    .await;
}

#[tokio::test]
async fn cancel_while_taking_dark_flats() {
    cancel_in_phase(
        FlatRunPhase::DarkFlats,
        vec![entry(FlatMode::AutoExposure, Some("L"), &panel(1, 30))],
    )
    .await;
}

#[test]
fn entry_checks_point_at_the_field() {
    let mut request = FlatEntryRequest::new(FlatMode::AutoExposure);
    assert!(check_entry(&request).is_ok());
    request.count = 0;
    assert_eq!(check_entry(&request).unwrap_err().pointer, "/count");
    request.count = 1;
    request.min_exposure_s = Some(2.0);
    request.max_exposure_s = Some(1.0);
    let problem = check_entry(&request).unwrap_err();
    assert_eq!(problem.pointer, "/minExposureS");
    assert!(problem.message.contains("reversed"));
    request.min_exposure_s = None;
    request.target_fraction = 0.95;
    assert_eq!(
        check_entry(&request).unwrap_err().pointer,
        "/targetFraction"
    );
    let mut dark = FlatEntryRequest::new(FlatMode::TrainedDark);
    dark.dark_count = 1;
    assert_eq!(check_entry(&dark).unwrap_err().pointer, "/darkCount");
}
