// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Incidents/IncidentRecorderTests.cs

//! Port of `Incidents/IncidentRecorderTests.cs`: the flight recorder in the closed-loop simulator
//! (docs/INCIDENTS.md §6): one incident per injected fault with the right triggers, windows, end
//! reasons and likely causes (the diagnoser's rules are tested there).
//!
//! A panicking tag provider is reported with the type `panic` (C# reports the exception type).

#![allow(clippy::float_cmp, reason = "exact C# comparisons")]

mod support;

#[path = "support/incident_recorder_harness.rs"]
mod harness;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::guiding::{GuideErrorCode, GuiderEvent, GuiderSettings, GuiderState};
use ferrosky_guide_engine::incidents::recorder::IncidentRecorder;
use ferrosky_guide_engine::incidents::{
    Incident, IncidentCause, IncidentEndReason, IncidentImageKind, IncidentKind,
    IncidentMarkerType, IncidentSettings,
};
use ferrosky_guide_engine::simulation::config::SkyOffset;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::SimulatorFault;

use harness::{Harness, secs};

fn single(mut list: Vec<Incident>) -> Incident {
    assert_eq!(list.len(), 1, "exactly one incident");
    list.remove(0)
}

fn alerts(h: &Harness) -> Vec<ferrosky_guide_engine::guiding::AlertEvent> {
    h.events()
        .into_iter()
        .filter_map(|e| match e {
            GuiderEvent::Alert(a) => Some(a),
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "1:1 port of the C# test")]
async fn clouds_record_one_star_lost_incident_until_recovered() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || sim.inject_fault(SimulatorFault::Clouds));
    h.start_guiding();
    h.run_for(Duration::from_mins(12)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::StarLost);
    assert_eq!(incident.triggers[0].code, Some(GuideErrorCode::StarLost));
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::Clouds)
    );
    assert!(
        incident
            .triggers
            .iter()
            .all(|t| t.kind == IncidentKind::StarLost || t.kind == IncidentKind::Spike)
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
    assert_eq!(incident.occurrences, 1);
    assert!(incident.tags.simulator);
    assert!(
        (incident.tags.pixel_scale - h.guider.pixel_scale()).abs() <= 1e-9,
        "filled in by the guider"
    );

    // window: 2 minutes before the trigger, until 30 s after the recovery
    let trigger = incident.triggers[0].time;
    let before = secs(trigger, incident.start);
    assert!((116.0..=122.5).contains(&before), "{before}");
    let recovered: Vec<_> = incident
        .markers
        .iter()
        .filter(|m| m.marker_type == IncidentMarkerType::Recovered)
        .collect();
    assert_eq!(recovered.len(), 1);
    let tail = secs(incident.end, recovered[0].time);
    assert!((30.0..=33.0).contains(&tail), "{tail}");
    for t in [
        IncidentMarkerType::Trigger,
        IncidentMarkerType::Recovered,
        IncidentMarkerType::End,
    ] {
        assert!(incident.markers.iter().any(|m| m.marker_type == t));
    }
    assert!(
        !incident
            .markers
            .iter()
            .any(|m| m.marker_type == IncidentMarkerType::Gap)
    );

    // every frame with telemetry and images; the lost frames say why
    let frames = &incident.frames;
    assert!(frames.windows(2).all(|w| w[0].frame < w[1].frame));
    assert_eq!(
        frames[frames.len() - 1].frame - frames[0].frame,
        i64::try_from(frames.len()).unwrap() - 1,
        "no frame is missing"
    );
    assert!(frames.iter().all(|f| f.has_context && f.crops > 0));
    assert!(frames.iter().any(|f| !f.star_found
        && f.lost_status.is_some()
        && (f.state == GuiderState::LostLock || f.state == GuiderState::Reacquiring)));
    let guided: Vec<_> = frames
        .iter()
        .filter(|f| f.star_found && f.ra_distance_raw.is_some())
        .collect();
    assert_ne!(guided.len(), 0);
    assert!(guided.iter().all(|f| f.stars.len() > 1
        && f.mount.is_some()
        && f.snr.is_some_and(|s| s > 0.0)
        && f.measurement_sigma_px.is_some_and(|s| s > 0.0)));
    assert!(
        frames
            .iter()
            .filter(|f| !f.star_found)
            .all(|f| f.measurement_sigma_px.is_none())
    );
    let keys = frames.iter().filter(|f| f.has_key).count();
    assert!(
        (3..=IncidentRecorder::MAX_KEY_FRAMES).contains(&keys),
        "the last good frame, the trigger frame and the recovery: {keys}"
    );
    let trigger_frame = incident.triggers[0].frame;
    assert!(
        frames
            .iter()
            .find(|f| Some(f.frame) == trigger_frame)
            .unwrap()
            .has_key
    );

    assert_eq!(incident.sensor_width, 1936);
    assert_eq!(incident.context_binning, 4);
    let context = h
        .store
        .read_image(&incident.id, IncidentImageKind::Context, frames[0].frame)
        .unwrap();
    assert_eq!(
        (context.width, context.height, context.binning),
        (484, 304, 4)
    );
    let crops = h.store.read_crops(&incident.id, frames[0].frame);
    assert_eq!(crops[0].width, 31, "2 × 15 + 1");
    assert_eq!(incident.context.search_region_px, 15);
    assert!(incident.context.ra_rate_px_per_ms.is_some_and(|r| r > 0.0));
    assert!(
        incident
            .settings_json
            .as_deref()
            .unwrap()
            .contains("\"exposureMs\":2000")
    );

    // events: the alert names the incident, started and saved were raised
    let alerts = alerts(&h);
    assert!(
        alerts
            .iter()
            .filter(|a| a.code == GuideErrorCode::StarLost)
            .all(|a| a.incident_id.as_deref() == Some(incident.id.as_str()))
    );
    assert!(
        alerts
            .iter()
            .filter(|a| a.incident_id.is_some())
            .all(|a| a.incident_id.as_deref() == Some(incident.id.as_str()))
    );
    let events = h.events();
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GuiderEvent::IncidentStarted { id, kind, .. } => Some((id.clone(), *kind)),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![(incident.id.clone(), IncidentKind::StarLost)]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GuiderEvent::IncidentSaved { summary, .. }
        if summary.id == incident.id && summary.frames.is_empty()
            && usize::try_from(summary.frame_count).unwrap() == frames.len()))
    );
    assert_eq!(h.guider.recording_incident_id(), None);
}

#[tokio::test]
#[ignore = "slow"]
async fn repeated_clouds_reopen_one_ongoing_incident() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || sim.inject_fault(SimulatorFault::Clouds));
    let sim = h.sim.clone();
    let mut after: i32 = -1;
    h.set_on_event(move |e| {
        if matches!(e, GuiderEvent::IncidentSaved { .. }) && after < 0 {
            after = 0;
        } else if matches!(e, GuiderEvent::GuideStep(_)) && after >= 0 {
            after += 1;
            if after == 45 {
                sim.inject_fault(SimulatorFault::Clouds);
            }
        }
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(18)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.occurrences, 2);
    assert!(incident.ongoing());
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::Clouds)
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
    assert_eq!(
        incident
            .triggers
            .iter()
            .filter(|t| t.code == Some(GuideErrorCode::StarLost))
            .count(),
        2
    );
    let count = |t: IncidentMarkerType| {
        incident
            .markers
            .iter()
            .filter(|m| m.marker_type == t)
            .count()
    };
    assert_eq!(count(IncidentMarkerType::Recovered), 2);
    assert_eq!(count(IncidentMarkerType::End), 1);
    assert!(count(IncidentMarkerType::Gap) > 0);
    let gap = incident
        .markers
        .iter()
        .find(|m| m.marker_type == IncidentMarkerType::Gap)
        .unwrap();

    let frames = &incident.frames;
    assert_eq!(
        frames[frames.len() - 1].frame - frames[0].frame,
        i64::try_from(frames.len()).unwrap() - 1,
        "the telemetry of the gap is complete"
    );
    let gap_frames: Vec<_> = frames
        .iter()
        .filter(|f| Some(f.frame) == gap.frame)
        .collect();
    assert_eq!(gap_frames.len(), 1);
    assert!(!gap_frames[0].has_context);
    let second = incident
        .triggers
        .iter()
        .rev()
        .find(|t| t.code == Some(GuideErrorCode::StarLost))
        .and_then(|t| t.frame)
        .unwrap();
    let r = i64::try_from(IncidentRecorder::REPEAT_IMAGE_FRAMES).unwrap();
    let around: Vec<_> = frames
        .iter()
        .filter(|f| f.frame >= second - r && f.frame <= second + 2)
        .collect();
    assert_eq!(around.len(), IncidentRecorder::REPEAT_IMAGE_FRAMES + 3);
    assert!(
        around.iter().all(|f| f.has_context),
        "images around the repeat"
    );
    assert!(frames.iter().filter(|f| !f.has_context).count() > 20);
    assert_eq!(
        h.events()
            .iter()
            .filter(|e| matches!(e, GuiderEvent::IncidentSaved { summary, .. } if summary.id == incident.id))
            .count(),
        2,
        "saved again after the repeat"
    );
}

#[tokio::test]
async fn bump_records_a_spike() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || sim.inject_fault(SimulatorFault::Bump));
    h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::Spike);
    assert_eq!(incident.triggers[0].code, None);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::FieldJump)
    );
    assert!(incident.triggers[0].message.starts_with("Spike"));
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
    let spike = incident
        .frames
        .iter()
        .find(|f| Some(f.frame) == incident.triggers[0].frame)
        .unwrap();
    let (ra, dec) = (
        spike.ra_distance_raw.unwrap(),
        spike.dec_distance_raw.unwrap(),
    );
    assert!((ra * ra + dec * dec).sqrt() > 8.0);
    assert!(spike.has_key);
    assert!(
        incident
            .frames
            .iter()
            .find(|f| f.frame == spike.frame - 1)
            .unwrap()
            .has_key,
        "the last good frame before it"
    );
}

#[tokio::test]
async fn bump_beyond_the_search_region_records_a_lost_star_from_a_field_jump() {
    // 33 px: the primary and the secondaries leave their search boxes; the reacquire finds the
    // star again at the new place
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let pixel = h.sim.camera.config.pixel_scale();
    let sim = h.sim.clone();
    h.at_guide_step(40, move || {
        sim.mount.bump(SkyOffset {
            ra: 32.0 * pixel,
            dec: 10.0 * pixel,
        });
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::StarLost);
    let d = incident.diagnosis.as_ref().unwrap();
    assert_eq!(
        d.cause,
        IncidentCause::FieldJump,
        "not clouds: the stars left their boxes, they did not fade"
    );
    assert_eq!(
        d.evidence[0].frame, incident.triggers[0].frame,
        "the frame where the star was lost"
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
}

#[tokio::test]
#[ignore = "slow"]
async fn calm_hour_records_nothing() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    h.start_guiding();
    h.run_for(Duration::from_mins(63)).await;

    assert_eq!(
        h.incidents().await,
        Vec::<ferrosky_guide_engine::incidents::Incident>::new()
    );
    let events = h.events();
    assert!(
        events
            .iter()
            .filter(|e| matches!(e, GuiderEvent::GuideStep(_)))
            .count()
            > 1700
    );
    assert!(!alerts(&h).iter().any(|a| a.incident_id.is_some()));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, GuiderEvent::IncidentStarted { .. }))
    );
}

#[tokio::test]
async fn mount_that_stops_responding_records_one_incident() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || {
        sim.inject_fault(SimulatorFault::MountStopsResponding);
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::MountNotResponding);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::MountNotMoving)
    );
    assert!(
        incident
            .triggers
            .iter()
            .any(|t| t.kind == IncidentKind::Spike),
        "the jump came first and joined"
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Stopped);
    assert_eq!(h.guider.state(), GuiderState::Failed);
    assert_eq!(
        incident.frames[incident.frames.len() - 1].state,
        GuiderState::Failed,
        "the frame that ended guiding is part of it"
    );
}

#[tokio::test]
async fn runaway_records_one_incident() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || sim.inject_fault(SimulatorFault::Runaway));
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::Runaway);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::CalibrationMismatch)
    );
    assert_eq!(
        incident.triggers[0].code,
        Some(GuideErrorCode::RunawayDetected)
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Stopped);
}

#[tokio::test]
async fn camera_failures_record_one_incident_until_recovered() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || sim.inject_fault(SimulatorFault::CameraFailure));
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::CameraFailure);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::Camera)
    );
    let codes: Vec<_> = incident.triggers.iter().map(|t| t.code).collect();
    assert_eq!(
        codes,
        vec![
            Some(GuideErrorCode::CameraCaptureFailed),
            Some(GuideErrorCode::CameraCaptureFailed),
            Some(GuideErrorCode::CameraReconnecting)
        ]
    );
    assert!(
        incident.triggers.iter().all(|t| t.frame.is_some()),
        "a trigger between frames belongs to the next frame"
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
    assert_eq!(h.guider.state(), GuiderState::Stopped);
}

#[tokio::test]
async fn calibration_failure_records_the_calibration() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    h.sim.mount.set_not_responding(true);
    h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::CalibrationFailed);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::MountNotMoving)
    );
    assert_eq!(
        incident.triggers[0].code,
        Some(GuideErrorCode::CalibrationFailedRaNoMove)
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Stopped);
    let calibrating: Vec<_> = h
        .events()
        .into_iter()
        .filter_map(|e| match e {
            GuiderEvent::Calibrating(c) => Some(c),
            _ => None,
        })
        .collect();
    assert!(
        incident
            .frames
            .iter()
            .any(|f| f.calibration_direction.as_deref() == Some("West")
                && f.calibration_step.is_some_and(|s| s > 0)
                && f.ra_duration_ms > 0)
    );
    assert!(
        incident.frames[0].time <= calibrating[0].t,
        "from the calibration's first frame"
    );
    assert!(secs(calibrating[0].t, incident.frames[0].time) < 5.0);
    if secs(incident.end, incident.start) > 300.0 {
        assert!(
            incident
                .markers
                .iter()
                .any(|m| m.marker_type == IncidentMarkerType::Gap),
            "a long calibration keeps its start and its end with images"
        );
    }
}

#[tokio::test]
async fn slew_pauses_and_recovers() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let sim = h.sim.clone();
    h.at_guide_step(40, move || {
        sim.mount
            .start_slew(SkyOffset { ra: 0.0, dec: 0.0 }, Duration::from_secs(10));
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    assert_eq!(incident.kind, IncidentKind::MountPaused);
    assert_eq!(
        incident.diagnosis.as_ref().map(|d| d.cause),
        Some(IncidentCause::MountMoved)
    );
    assert_eq!(
        incident.triggers[0].code,
        Some(GuideErrorCode::MountSlewing)
    );
    assert_eq!(incident.end_reason, IncidentEndReason::Recovered);
    assert!(
        incident
            .frames
            .iter()
            .any(|f| f.state == GuiderState::Paused && f.mount.is_some_and(|m| m.is_slewing))
    );
}

#[tokio::test]
async fn manual_mark_records_two_minutes_before_and_30_seconds_after() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let early = h.guider.mark_incident(Some("too early")).unwrap_err();
    assert!(early.contains("guiding"));
    let marked: Arc<Mutex<Option<(String, ferrosky_guide_engine::core::Time)>>> =
        Arc::new(Mutex::new(None));
    {
        let (guider, clock, marked) = (h.guider.clone(), h.clock.clone(), marked.clone());
        h.at_guide_step(80, move || {
            let marked_at = ferrosky_guide_engine::core::Clock::utc_now(clock.as_ref());
            let id = guider.mark_incident(Some("  wind gust? ")).expect("marked");
            assert_eq!(guider.recording_incident_id().as_deref(), Some(id.as_str()));
            *marked.lock().unwrap() = Some((id, marked_at));
        });
    }
    h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    let incident = single(h.incidents().await);
    h.describe(&incident);
    let (id, marked_at) = marked.lock().unwrap().clone().expect("the mark was made");
    assert_eq!(incident.id, id);
    assert!(incident.id.ends_with("-Manual"));
    assert_eq!(incident.kind, IncidentKind::Manual);
    assert_eq!(incident.end_reason, IncidentEndReason::Manual);
    assert_eq!(incident.note.as_deref(), Some("wind gust?"));
    assert!(
        incident
            .markers
            .iter()
            .any(|m| m.marker_type == IncidentMarkerType::Note
                && m.text.as_deref() == Some("wind gust?"))
    );
    let before = secs(marked_at, incident.start);
    assert!((116.0..=122.5).contains(&before), "{before}");
    let after = secs(incident.end, marked_at);
    assert!((30.0..=32.5).contains(&after), "{after}");
    assert!(incident.triggers[0].frame.is_some());
}

#[tokio::test]
async fn stopping_guiding_ends_an_incident_as_stopped() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    let guider = h.guider.clone();
    h.at_guide_step(40, move || {
        let _ = guider.mark_incident(None);
    });
    let guider = h.guider.clone();
    h.at_guide_step(45, move || guider.stop_guiding());
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    let incident = single(h.incidents().await);
    assert_eq!(incident.end_reason, IncidentEndReason::Stopped);
    assert!(
        incident
            .frames
            .iter()
            .all(|f| IncidentRecorder::is_recording_state(f.state)),
        "looping frames are not recorded"
    );
}

#[tokio::test]
async fn a_failing_tag_provider_is_reported_and_recording_goes_on() {
    let h = Harness::new(SimulatorScenario::good_mount(), None);
    h.guider.set_incident_store(
        Some(h.store.clone()),
        Some(Box::new(|| panic!("no profile"))),
    );
    let guider = h.guider.clone();
    h.at_guide_step(40, move || {
        let _ = guider.mark_incident(None);
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(6)).await;

    assert_eq!(
        h.incidents().await.len(),
        1,
        "the recorder keeps the previous tags"
    );
    let faults: Vec<_> = h
        .events()
        .into_iter()
        .filter_map(|e| match e {
            GuiderEvent::EngineFault {
                source, message, ..
            } => Some((source, message)),
            _ => None,
        })
        .collect();
    assert_ne!(faults.len(), 0);
    assert!(
        faults
            .iter()
            .all(|(s, m)| s == "IncidentRecorder.Tags" && m == "panic: no profile"),
        "{faults:?}"
    );
}

#[tokio::test]
async fn turned_off_records_and_buffers_nothing() {
    let off = |s: GuiderSettings| GuiderSettings {
        incidents: IncidentSettings {
            enabled: false,
            ..s.incidents.clone()
        },
        ..s
    };
    let h = Harness::new(SimulatorScenario::good_mount(), Some(&off));
    let (sim, guider) = (h.sim.clone(), h.guider.clone());
    let checked = Arc::new(Mutex::new(false));
    let done = checked.clone();
    h.at_guide_step(40, move || {
        sim.inject_fault(SimulatorFault::Clouds);
        let error = guider.mark_incident(None).unwrap_err();
        assert!(error.contains("off"));
        assert_eq!(
            guider.with_incident_recorder(|r| r.buffered_bytes()),
            Some(0)
        );
        *done.lock().unwrap() = true;
    });
    h.start_guiding();
    h.run_for(Duration::from_mins(8)).await;

    assert!(*checked.lock().unwrap());
    assert_eq!(
        h.incidents().await,
        Vec::<ferrosky_guide_engine::incidents::Incident>::new()
    );
    let alerts = alerts(&h);
    assert!(alerts.iter().any(|a| a.code == GuideErrorCode::StarLost));
    assert!(alerts.iter().all(|a| a.incident_id.is_none()));
}
