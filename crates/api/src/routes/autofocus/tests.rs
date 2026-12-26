// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use ferrosky_app::{
    Core, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind, logging,
    paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::kind::DeviceKind;
use serde_json::json;
use std::{sync::Arc, time::Duration};

async fn simulator(sim: serde_json::Value) -> (tempfile::TempDir, CoreHandle) {
    let data = tempfile::tempdir().unwrap();
    let paths = Roots::under(data.path()).paths("autofocus-test");
    paths.ensure_dirs().unwrap();
    let mut config = DaemonConfig::default();
    config.api.mdns.enabled = false;
    config.ascom.enabled = false;
    config.paths.claim_runtime_dir = Some(data.path().join("claims"));
    config.sim = Some(sim);
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut options = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "autofocus-test".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    options.sim = true;
    let core = Core::start(options).await.unwrap();

    for kind in [DeviceKind::Camera, DeviceKind::Focuser] {
        let job = core.connect_job(kind, None).unwrap();
        let connected = core
            .jobs()
            .wait(job.id, Duration::from_secs(8))
            .await
            .unwrap();
        assert_eq!(connected.state, JobStateKind::Succeeded, "{connected:?}");
    }
    (data, core)
}

async fn run_simulated_sweep(core: &CoreHandle, request: RunRequest) -> RunReport {
    let job = start(core, request).unwrap();
    // Nine two-second exposures plus motion, readout and fitting can outlast
    // 30 seconds in debug builds. The acceptance criterion is focus accuracy.
    let completed = core
        .jobs()
        .wait(job.id, Duration::from_secs(60))
        .await
        .unwrap();
    // Waiting can return a running snapshot. Check it before requesting a report.
    assert_eq!(completed.state, JobStateKind::Succeeded, "{completed:?}");
    let report = core.autofocus_report(job.id).await.unwrap();
    assert_eq!(report.id, job.id);
    report
}

#[tokio::test]
async fn cancelling_during_the_first_move_restores_the_original_encoder_position() {
    let (_data, core) = simulator(json!({
        "focuser": {"initialPosition": 50_200, "speedStepsS": 100.0}
    }))
    .await;
    let focuser = core.equipment().focuser().unwrap();
    let before = focuser.state().status.unwrap().position;
    let job = start(&core, RunRequest::default()).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status = focuser.state().status.unwrap();
            if status.moving && status.position != before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    core.jobs().cancel(job.id).unwrap();
    let done = core
        .jobs()
        .wait(job.id, Duration::from_secs(12))
        .await
        .unwrap();
    let report = core.autofocus_report(job.id).await.unwrap();
    let after = focuser.state().status.unwrap();
    shutdown(&core, Duration::from_secs(3)).await;
    assert_eq!(done.state, JobStateKind::Cancelled);
    assert_eq!(report.points.len(), 0, "{report:?}");
    assert_eq!(report.restoration_error, None);
    assert_eq!(report.final_position, Some(before));
    assert!(!after.moving);
    assert_eq!(after.position, before);
}

#[tokio::test]
async fn simulator_sweep_converges_and_persists_the_report() {
    let (_data, core) = simulator(json!({
        "camera": {"width": 512, "height": 384, "focalLengthMm": 400, "apertureMm": 110},
        "focuser": {"initialPosition": 50_200}
    }))
    .await;
    let request = serde_json::from_value(json!({
        "exposureS": 0.6,
        "options": {
            "stepSize": 140,
            "samples": 7,
            "metric": "contrast",
            "fit": "gaussian",
            "minRSquared": 0.55
        }
    }))
    .unwrap();
    let report = run_simulated_sweep(&core, request).await;
    shutdown(&core, Duration::from_secs(3)).await;

    // The best point is the second or third of the seven, depending on the noise. As the
    // second it has too few points below it, and the sweep measures one more on that side.
    assert!((7..=8).contains(&report.points.len()), "{report:?}");
    assert!(
        report.final_position.unwrap().abs_diff(50_000) <= 140,
        "{report:?}"
    );
}

#[tokio::test]
async fn simulator_sweep_with_profile_default_options() {
    // 800 mm gives about 1 arcsec per pixel, so 2.5 arcsec seeing is sampled over
    // several pixels, and the 1024 x 768 frame holds enough stars for a stable median
    // HFR. With 512 x 384 at 400 mm the stars were undersampled and few, the curve was
    // nearly flat and noisy around focus, and the default R² threshold was missed.
    let (_data, core) = simulator(json!({
        "camera": {"width": 1024, "height": 768, "focalLengthMm": 800, "apertureMm": 110}
    }))
    .await;
    let report = run_simulated_sweep(&core, RunRequest::default()).await;
    shutdown(&core, Duration::from_secs(3)).await;
    assert_eq!(report.points.len(), 9);
    assert!(
        report.final_position.unwrap().abs_diff(50_000) <= 100,
        "{report:?}"
    );
}

/// M9 exit criterion: autofocus converges within one step size of the simulator's
/// best focus (50 000) for every fitting, starting 200 steps away from it.
#[tokio::test]
async fn simulator_sweep_converges_within_one_step_for_every_fitting() {
    const STEP: u32 = 100;
    for (fit, metric) in [
        ("trendLines", "hfr"),
        ("quadratic", "hfr"),
        ("trendQuadratic", "hfr"),
        ("hyperbolic", "hfr"),
        ("trendHyperbolic", "hfr"),
        ("gaussian", "contrast"),
    ] {
        let (_data, core) = simulator(json!({
            "camera": {"width": 1024, "height": 768, "focalLengthMm": 800, "apertureMm": 110},
            "focuser": {"initialPosition": 50_200}
        }))
        .await;
        let request = serde_json::from_value(json!({
            // 0.6 s left the median HFR too noisy near focus; trend lines missed by 13 steps.
            "exposureS": 2.0,
            "options": {
                "stepSize": STEP,
                "samples": 9,
                "metric": metric,
                "fit": fit,
                "minRSquared": 0.55
            }
        }))
        .unwrap();
        let report = run_simulated_sweep(&core, request).await;
        shutdown(&core, Duration::from_secs(3)).await;
        let position = report.final_position.unwrap();
        assert!(
            position.abs_diff(50_000) <= STEP,
            "{fit}/{metric}: final {position}, {report:?}"
        );
    }
}

fn seven_step_request() -> RunRequest {
    serde_json::from_value(json!({
        "exposureS": 0.6,
        "options": {
            "stepSize": 140,
            "samples": 7,
            "metric": "contrast",
            "fit": "gaussian",
            "minRSquared": 0.55
        }
    }))
    .unwrap()
}

fn jpeg_size(bytes: &[u8]) -> (u32, u32) {
    let mut at = 2;
    while at + 9 < bytes.len() {
        let length = usize::from(bytes[at + 2]) << 8 | usize::from(bytes[at + 3]);
        if (0xC0..=0xC3).contains(&bytes[at + 1]) {
            return (
                u32::from(bytes[at + 7]) << 8 | u32::from(bytes[at + 8]),
                u32::from(bytes[at + 5]) << 8 | u32::from(bytes[at + 6]),
            );
        }
        at += 2 + length;
    }
    panic!("no start of frame");
}

#[tokio::test]
async fn steps_previews_and_stars_are_served_and_evicted_after_two_more_runs() {
    let (_data, core) = simulator(json!({
        "camera": {"width": 1024, "height": 768, "focalLengthMm": 800, "apertureMm": 110},
        "focuser": {"initialPosition": 50_200}
    }))
    .await;
    let first = run_simulated_sweep(&core, seven_step_request()).await;
    assert_eq!(first.steps.len(), 7);
    assert_eq!(
        first.curve.as_ref().map(|curve| curve.samples.len()),
        Some(64)
    );
    for (index, step) in first.steps.iter().enumerate() {
        assert_eq!(usize::from(step.index), index);
        assert_eq!(step.position, first.points[index].position);
        assert_eq!(step.value, first.points[index].value);
        assert!(step.exposure_s > 0.5 && step.exposure_s < 0.7);
        let info = step.preview.expect("preview info");
        assert!(info.width <= 512 && info.height <= 512, "{info:?}");
    }
    for index in 0..7u16 {
        let response = step_preview(
            State(core.clone()),
            Path((first.id, index)),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert!(response.headers().contains_key(header::ETAG));
        let width: u32 = response.headers()["x-width"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(body.len() <= 64 * 1024);
        let (w, h) = jpeg_size(&body);
        assert_eq!(w, width);
        assert!(w.max(h) <= 512);
    }
    let cached = step_preview(
        State(core.clone()),
        Path((first.id, 0)),
        HeaderMap::from_iter([(
            header::IF_NONE_MATCH,
            HeaderValue::from_static(
                // The ETag is derived from run and step.
                "\"af-placeholder\"",
            ),
        )]),
    )
    .await
    .unwrap();
    assert_eq!(cached.status(), StatusCode::OK);
    let etag = step_preview(State(core.clone()), Path((first.id, 0)), HeaderMap::new())
        .await
        .unwrap()
        .headers()[header::ETAG]
        .clone();
    let revalidated = step_preview(
        State(core.clone()),
        Path((first.id, 0)),
        HeaderMap::from_iter([(header::IF_NONE_MATCH, etag)]),
    )
    .await
    .unwrap();
    assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
    let stars = step_stars(State(core.clone()), Path((first.id, 3)))
        .await
        .unwrap();
    assert!(stars.0.items.len() <= 64);

    assert!(
        step_preview(State(core.clone()), Path((first.id, 7)), HeaderMap::new())
            .await
            .is_err()
    );
    run_simulated_sweep(&core, seven_step_request()).await;
    assert!(core.autofocus_step_preview(first.id, 0).is_some());
    run_simulated_sweep(&core, seven_step_request()).await;
    let evicted = step_preview(State(core.clone()), Path((first.id, 0)), HeaderMap::new()).await;
    assert!(evicted.is_err());
    assert!(
        step_stars(State(core.clone()), Path((first.id, 0)))
            .await
            .is_err()
    );
    shutdown(&core, Duration::from_secs(3)).await;
}

#[test]
fn reports_and_events_without_step_data_still_deserialize() {
    let report = json!({
        "id": Uuid::now_v7(),
        "startedAt": "2026-01-01T00:00:00Z",
        "finishedAt": "2026-01-01T00:01:00Z",
        "options": {},
        "filter": null,
        "originalPosition": 100,
        "finalPosition": 100,
        "points": [{"position": 100, "value": 2.0}],
        "fit": null,
        "outcome": {"status": "cancelled"},
        "restorationError": null
    });
    let report: RunReport = serde_json::from_value(report).unwrap();
    assert_eq!(report.steps.len(), 0);
    assert!(report.curve.is_none());
    assert!(report.star_detection.is_none());
    assert!(report.options.step_previews);
    let event: ferrosky_autofocus::run::FocusPointEvent = serde_json::from_value(json!({
        "runId": Uuid::now_v7(),
        "point": {"position": 1, "value": 2.0}
    }))
    .unwrap();
    assert!(event.step.is_none());
}
