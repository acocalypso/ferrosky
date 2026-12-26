// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T75: the internal guider's M7 host side against the engine simulator in virtual time: a
//! Guiding Coach session, a simulated fault recorded as an incident (list, detail, images,
//! archive) and the stored periodic error with `ForgetPeriodicError`.

use std::io::{Read as _, Write};
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guide_engine::algorithms::periodic_error::PeriodicErrorModel;
use ferrosky_guide_engine::algorithms::periodic_error_store::{
    PeriodicErrorKey, PeriodicErrorStore,
};
use ferrosky_guide_engine::coach::models::CoachOptions;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use ferrosky_guiding::internal::internal_guider::{InternalGuiderConfig, PERIODIC_ERROR_STORE};
use ferrosky_guiding::sim::{SimGuider, SimGuiderConfig};
use ferrosky_guiding::{GuideIncidentAction, Guider, GuiderNotification, GuiderState, SettleSpec};
use ferrosky_profile::settings::GuideAlgorithmChoice;
use parking_lot::Mutex;
use tokio::sync::broadcast;

const PROFILE: &str = "sim-profile";

const SETTLE: SettleSpec = SettleSpec {
    pixels: 1.5,
    time_s: 5.0,
    timeout_s: 120.0,
};

fn guider(dir: &std::path::Path, predictive: bool) -> SimGuider {
    let mut base = InternalGuiderConfig::new(dir, PROFILE);
    base.profile_name = "Rig A".into();
    base.options.exposure_s = 1.0;
    if predictive {
        base.options.ra.algorithm = GuideAlgorithmChoice::Predictive;
    }
    SimGuider::new(SimGuiderConfig {
        base,
        scenario: Some(SimulatorScenario::good_mount()),
        virtual_clock: Some(Arc::new(VirtualClock::new(None))),
    })
}

/// Waits for the first notification matching `f`.
async fn wait_for<T>(
    rx: &mut broadcast::Receiver<GuiderNotification>,
    within: Duration,
    mut f: impl FnMut(&GuiderNotification) -> Option<T>,
) -> Option<T> {
    tokio::time::timeout(within, async {
        loop {
            match rx.recv().await {
                Ok(n) => {
                    if let Some(v) = f(&n) {
                        return v;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("notifications closed"),
            }
        }
    })
    .await
    .ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_coach_session_produces_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let g = guider(dir.path(), false);
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    let coach = g.coach().expect("the internal guider has a coach");
    let mut rx = g.notifications();

    let r = coach.start_coach(Some(CoachOptions {
        steps: vec!["CameraCheck".into()],
        exposure_seconds: vec![1.0],
        frames_per_combination: 3,
        ..CoachOptions::default()
    }));
    assert!(r.accepted, "{r:?}");
    assert_eq!(r.status.phase, "Running");
    assert!(coach.coach_status().phase == "Running" || coach.coach_status().report.is_some());

    let done = wait_for(&mut rx, Duration::from_secs(120), |n| match n {
        GuiderNotification::Coach(s) if s.phase != "Running" => Some((**s).clone()),
        _ => None,
    })
    .await
    .expect("the session ends");
    assert_eq!(done.phase, "Complete", "{done:?}");
    let report = done.report.expect("a completed session has a report");
    assert_eq!(report.profile_name.as_deref(), Some("Rig A"));
    assert!(
        report.steps.iter().any(|s| s == "CameraCheck"),
        "{report:?}"
    );
    assert!(done.camera.is_some());
    assert_eq!(coach.coach_status().phase, "Complete");

    let history = coach.coach_history(10).await;
    assert_eq!(
        history.first().map(|h| h.id.as_str()),
        Some(report.id.as_str())
    );
    assert!(dir.path().join("coach").is_dir());

    // the report stays readable after a disconnect
    g.disconnect().await.unwrap();
    assert_eq!(
        coach_history_ids(&g).await,
        std::slice::from_ref(&report.id)
    );
}

async fn coach_history_ids(g: &SimGuider) -> Vec<String> {
    g.coach()
        .unwrap()
        .coach_history(10)
        .await
        .into_iter()
        .map(|r| r.id)
        .collect()
}

/// A write-only sink like an HTTP response body.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_simulated_fault_is_recorded_as_an_incident() {
    let dir = tempfile::tempdir().unwrap();
    let g = guider(dir.path(), false);
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    let adv = g.advanced().unwrap();
    let recorder = g
        .incident_recorder()
        .expect("the internal guider records incidents");

    let r = g.start_guiding(false, SETTLE, &ct).await.unwrap();
    assert!(r.success, "{r:?}");
    let mut rx = g.notifications();
    adv.try_set_setting("SimulateFault", "Bump").unwrap();
    // A slow runner can lag the broadcast past the Started notification, so the recorder is
    // asked as well.
    let id = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let started = wait_for(&mut rx, Duration::from_secs(1), |n| match n {
                GuiderNotification::Incident(e) if e.action == GuideIncidentAction::Started => {
                    Some(e.id.clone())
                }
                _ => None,
            })
            .await;
            if let Some(id) = started {
                return id;
            }
            let list = recorder.incidents().await;
            if let Some(id) = list
                .recording_id
                .clone()
                .or_else(|| list.incidents.first().map(|i| i.id.clone()))
            {
                return id;
            }
        }
    })
    .await
    .expect("the fault starts an incident");
    // in virtual time the incident may already be over
    let recording = recorder.incidents().await.recording_id;
    assert!(recording.as_ref().is_none_or(|r| *r == id), "{recording:?}");

    // recovered (with its tail) while guiding, or saved as stopped by the disconnect
    let saved = wait_for(&mut rx, Duration::from_secs(60), |n| match n {
        GuiderNotification::Incident(e) if e.action == GuideIncidentAction::Saved => {
            Some(e.summary.clone())
        }
        _ => None,
    })
    .await;
    g.stop_guiding().await.unwrap();
    g.disconnect().await.unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
    if let Some(Some(summary)) = saved {
        assert_eq!(summary.id, id);
        assert!(summary.tags.simulator);
    }

    let list = recorder.incidents().await;
    let summary = list
        .incidents
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("{id} in {list:?}"));
    assert_ne!(summary.end_reason, "recording");
    assert!(summary.tags.simulator);
    assert_eq!(summary.tags.mount.as_deref(), Some("Simulator"));
    assert!(list.simulator_used_bytes > 0);

    let detail = recorder.incident(&id).await.expect("detail");
    assert_ne!(detail.frames.len(), 0);
    assert_ne!(detail.triggers.len(), 0);
    let with_context = detail
        .frames
        .iter()
        .find(|f| f.has_context)
        .expect("a frame with a context image");
    let image = recorder
        .incident_image(&id, "context", with_context.frame)
        .await
        .expect("the context image");
    assert_eq!(image.kind, "context");
    assert_eq!(
        image.pixels.len(),
        usize::try_from(image.width * image.height).unwrap()
    );

    let out = Sink::default();
    assert!(
        recorder
            .write_incident_archive(&id, Box::new(out.clone()))
            .await
    );
    let bytes = out.0.lock().clone();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a valid zip");
    let mut json = String::new();
    zip.by_name("incident.json")
        .unwrap()
        .read_to_string(&mut json)
        .unwrap();
    assert!(json.contains(&id));
    assert!(zip.by_name("context.fits").is_ok());
    assert!(zip.by_name("guide-log.txt").is_ok());
    assert!(zip.by_name("settings.json").is_ok());
}

fn model(period_seconds: f64) -> PeriodicErrorModel {
    PeriodicErrorModel {
        period_seconds,
        sin: vec![1.5, 0.2, 0.1],
        cos: vec![0.3, 0.1, 0.05],
        cycles: 6.0,
        learned_at: "2026-09-26T22:00:00Z".parse().unwrap(),
        ..PeriodicErrorModel::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stored_periodic_error_is_restored_and_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let key = PeriodicErrorKey {
        profile_id: PROFILE.into(),
        mount_name: "Simulator".into(),
    };
    let other = PeriodicErrorKey {
        mount_name: "EQ6-R".into(),
        ..key.clone()
    };
    let mut store = PeriodicErrorStore::new();
    store.set(key.clone(), model(478.7));
    store.set(other.clone(), model(600.0));
    let path = dir.path().join(PERIODIC_ERROR_STORE);
    std::fs::write(&path, store.to_json().unwrap()).unwrap();

    let g = guider(dir.path(), true);
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    let mut rx = g.notifications();
    g.start_guiding(false, SETTLE, &ct).await.unwrap();
    for _ in 0..3 {
        wait_for(&mut rx, Duration::from_secs(30), |n| {
            matches!(n, GuiderNotification::Step(_)).then_some(())
        })
        .await
        .expect("guide steps");
    }
    let adv = g.advanced().unwrap();
    let pe = adv
        .advanced_status()
        .ra_algorithm_state
        .expect("Predictive on RA")
        .periodic_error
        .expect("RA learns the periodic error");
    assert!(
        pe.period_seconds.is_some_and(|p| (p - 478.7).abs() < 1e-6),
        "the stored curve is restored: {pe:?}"
    );

    adv.try_set_setting("ForgetPeriodicError", "").unwrap();
    g.internal().flush_stores().await;
    let stored = PeriodicErrorStore::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(stored.get(&key).is_none(), "the mount's curve is forgotten");
    assert_eq!(
        stored.get(&other),
        Some(&model(600.0)),
        "other mounts keep theirs"
    );
    // steps after the forget (the old receiver still holds earlier ones)
    let mut rx = g.notifications();
    for _ in 0..2 {
        wait_for(&mut rx, Duration::from_secs(30), |n| {
            matches!(n, GuiderNotification::Step(_)).then_some(())
        })
        .await
        .expect("guide steps");
    }
    let pe = adv
        .advanced_status()
        .ra_algorithm_state
        .and_then(|s| s.periodic_error)
        .expect("still learning");
    assert!(
        pe.period_seconds.is_none_or(|p| (p - 478.7).abs() > 1e-6),
        "the engine forgot it too: {pe:?}"
    );
    g.stop_guiding().await.unwrap();
    g.disconnect().await.unwrap();
}
