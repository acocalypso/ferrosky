// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plate-solving jobs against the simulator: centering convergence with a mount pointing
//! error, the offset fallback, center-and-rotate, solve-and-sync, events and resource claims.
//!
//! The simulator's truth solver reports the simulated optical axis with up to 2 arcseconds of
//! deterministic noise, so these tests exercise the control loops rather than star matching.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_app::config::{DaemonConfig, LogConfig, PlateSolveConfig};
use ferrosky_app::core::{CenterOptions, PlateSolveError};
use ferrosky_app::jobs::{JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, Event, InstanceIdentity, logging, paths::Roots,
    tokens::TokenStore,
};
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::ImageType;
use ferrosky_core::units::Angle;
use ferrosky_imaging::CaptureRequest;
use serde_json::{Value, json};
use uuid::Uuid;

/// Configured pointing error: 15 arcminutes in RA and 10 in declination.
const ERROR_RA_ARCSEC: f64 = 900.0;
const ERROR_DEC_ARCSEC: f64 = 600.0;

struct Rig {
    core: CoreHandle,
    _dir: tempfile::TempDir,
}

async fn rig() -> Rig {
    rig_with(false).await
}

async fn rig_with(unsynced: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = Roots::under(dir.path()).paths("test");
    paths.ensure_dirs().unwrap();
    {
        let store = ferrosky_profile::ProfileStore::open(
            &paths.profiles,
            Arc::new(ferrosky_core::clock::SystemClock),
        )
        .unwrap();
        let id = store.active().id;
        store
            .update_settings(id, |s| s.app.polling_interval_s = 0.1)
            .unwrap();
        store.flush().await.unwrap();
    }
    let log = logging::init(&paths, &LogConfig::default(), false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let config = DaemonConfig {
        sim: Some(json!({
            "mount": {
                "slewRateDegS": 30.0,
                "pointingErrorRaArcsec": ERROR_RA_ARCSEC,
                "pointingErrorDecArcsec": ERROR_DEC_ARCSEC,
                "unsynced": unsynced,
            }
        })),
        platesolve: Some(PlateSolveConfig {
            simulator: true,
            ..PlateSolveConfig::default()
        }),
        ..DaemonConfig::default()
    };
    let mut opts = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "test".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    opts.sim = true;
    let core = Core::start(opts).await.unwrap();
    for kind in [DeviceKind::Camera, DeviceKind::Mount, DeviceKind::Rotator] {
        let job = core.connect_job(kind, None).unwrap();
        let job = done(&core, &job).await;
        assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    }
    Rig { core, _dir: dir }
}

async fn done(core: &CoreHandle, snap: &JobSnapshot) -> JobSnapshot {
    core.jobs()
        .wait(snap.id, Duration::from_secs(120))
        .await
        .expect("job exists")
}

fn result(job: &JobSnapshot) -> Value {
    match &job.outcome {
        Some(JobOutcome::Succeeded(value)) => value.clone(),
        other => panic!("{} failed: {other:?}", job.kind),
    }
}

fn capture() -> CaptureRequest {
    let mut request = CaptureRequest::new(Duration::from_millis(100), ImageType::Snapshot);
    request.binning = Some(4);
    request.save = false;
    request
}

fn target() -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(12.5),
        dec: Angle::from_deg(42.0),
        epoch: Epoch::J2000,
    }
}

fn corrections(result: &Value) -> Vec<String> {
    result["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|iteration| iteration["correction"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn center_converges_on_a_pointing_error_within_three_iterations() {
    let rig = rig().await;
    let mut events = rig.core.bus().subscribe();
    let job = rig
        .core
        .center_job(CenterOptions::new(target(), capture()))
        .unwrap();
    let job = done(&rig.core, &job).await;
    let value = result(&job);
    let iterations = value["iterations"].as_u64().unwrap();
    println!(
        "center (sync): {iterations} iterations, final error {:.2}\", history {:?}",
        value["errorArcsec"].as_f64().unwrap(),
        value["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|iteration| iteration["errorArcsec"].as_f64().unwrap())
            .collect::<Vec<_>>()
    );
    assert!(iterations <= 3, "{value}");
    assert!(value["errorArcsec"].as_f64().unwrap() <= 30.0);
    let first_error = value["history"][0]["errorArcsec"].as_f64().unwrap();
    assert!(
        (first_error - ERROR_DEC_ARCSEC.hypot(ERROR_RA_ARCSEC * 42_f64.to_radians().cos())).abs()
            < 60.0,
        "{first_error}"
    );
    assert_eq!(corrections(&value)[0], "sync");
    assert_eq!(value["solution"]["solver"], "simulator");

    // Each solve publishes a start and a finish carrying its result.
    let (mut started, mut finished) = (0, 0);
    while let Ok(stamped) = events.try_recv() {
        if let Event::PlateSolve {
            job_id,
            started: is_start,
            result,
            ..
        } = stamped.event
        {
            assert_eq!(job_id, job.id);
            if is_start {
                started += 1;
            } else {
                finished += 1;
                assert!(result.as_deref().is_some_and(Result::is_ok));
            }
        }
    }
    assert_eq!((started, finished), (iterations, iterations));
}

#[tokio::test(flavor = "multi_thread")]
async fn centering_first_finds_out_where_an_unsynced_mount_points() {
    let rig = rig_with(true).await;
    let mount = rig.core.equipment().mount().unwrap();
    assert!(!mount.state().status.unwrap().pointing_known);
    let refused = mount
        .slew(target(), &ferrosky_core::CancellationToken::new())
        .await;
    assert!(refused.is_err());
    let job = rig
        .core
        .center_job(CenterOptions::new(target(), capture()))
        .unwrap();
    let value = result(&done(&rig.core, &job).await);
    assert!(value["errorArcsec"].as_f64().unwrap() <= 30.0, "{value}");
    assert!(mount.state().status.unwrap().pointing_known);
}

#[tokio::test(flavor = "multi_thread")]
async fn center_without_sync_converges_with_offset_corrections() {
    let rig = rig().await;
    let job = rig
        .core
        .center_job(CenterOptions {
            sync: false,
            tolerance: Angle::from_arcsec(10.0),
            ..CenterOptions::new(target(), capture())
        })
        .unwrap();
    let value = result(&done(&rig.core, &job).await);
    let iterations = value["iterations"].as_u64().unwrap();
    println!("center (offset): {iterations} iterations, {value}");
    assert!(iterations <= 3, "{value}");
    assert!(
        corrections(&value)
            .iter()
            .take(iterations as usize - 1)
            .all(|c| c == "offset")
    );
    // The mount model was left alone, so it still reports the pointing error.
    let mount = rig.core.equipment().mount().unwrap();
    let reported = mount.state().status.unwrap().coordinates_j2000;
    let offset_arcsec = (reported.dec - target().dec).deg() * 3600.0;
    assert!(
        (offset_arcsec - ERROR_DEC_ARCSEC).abs() < 30.0,
        "{offset_arcsec}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn center_and_rotate_reaches_the_requested_angle() {
    let rig = rig().await;
    let job = rig
        .core
        .center_job(CenterOptions {
            position_angle: Some(Angle::from_deg(100.0)),
            rotation_tolerance: Angle::from_deg(0.5),
            ..CenterOptions::new(target(), capture())
        })
        .unwrap();
    assert_eq!(job.kind, "observatory.center-and-rotate");
    let value = result(&done(&rig.core, &job).await);
    println!("center-and-rotate: {value}");
    assert!(value["iterations"].as_u64().unwrap() <= 3, "{value}");
    assert!(value["rotationErrorDeg"].as_f64().unwrap().abs() <= 0.5);
    let angle = value["solution"]["positionAngleDeg"].as_f64().unwrap();
    assert!((angle - 100.0).abs() <= 0.5, "{angle}");
}

#[tokio::test(flavor = "multi_thread")]
async fn solve_and_sync_measures_and_removes_the_pointing_error() {
    let rig = rig().await;
    let job = rig.core.solve_and_sync_job(capture()).unwrap();
    let value = result(&done(&rig.core, &job).await);
    let error = value["pointingErrorArcsec"].as_f64().unwrap();
    // Initial pointing is M31 at declination 41.3 degrees.
    let expected = ERROR_DEC_ARCSEC.hypot(ERROR_RA_ARCSEC * 41.269_f64.to_radians().cos());
    assert!((error - expected).abs() < 30.0, "{error} vs {expected}");
    let again = rig.core.solve_and_sync_job(capture()).unwrap();
    let value = result(&done(&rig.core, &again).await);
    assert!(
        value["pointingErrorArcsec"].as_f64().unwrap() < 10.0,
        "{value}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn centering_holds_the_mount_camera_and_solver() {
    let rig = rig().await;
    let center = rig
        .core
        .center_job(CenterOptions::new(target(), capture()))
        .unwrap();
    assert!(matches!(
        rig.core.solve_and_sync_job(capture()),
        Err(PlateSolveError::Job(_))
    ));
    assert!(matches!(
        rig.core.capture_solve_job(capture()),
        Err(PlateSolveError::Job(_))
    ));
    let _ = rig.core.jobs().cancel(center.id);
    let cancelled = done(&rig.core, &center).await;
    assert_eq!(
        cancelled.state,
        JobStateKind::Cancelled,
        "{:?}",
        cancelled.outcome
    );
    // Claims are released and no solver input is left behind.
    let job = rig.core.capture_solve_job(capture()).unwrap();
    result(&done(&rig.core, &job).await);
}
