// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The tilt of a simulated alt-azimuth mount: measuring it, corrected gotos, syncs, and the
//! drift with rates and with guide pulses.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_app::config::{DaemonConfig, LogConfig, PlateSolveConfig};
use ferrosky_app::core::TiltOptions;
use ferrosky_app::jobs::{JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, logging, paths::Roots, tokens::TokenStore,
};
use ferrosky_astrometry::Astrometry;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, Site};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::ImageType;
use ferrosky_core::units::Angle;
use ferrosky_imaging::CaptureRequest;
use ferrosky_proto::mount_tilt::MountTiltTracking;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Rig {
    core: CoreHandle,
    _dir: tempfile::TempDir,
}

/// A base that is low by 1.5 degrees in the south, turned by 3 degrees, and by 1 degree in the
/// east: together 1.76 degrees towards 148.4 degrees.
async fn rig(mount: Value) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = Roots::under(dir.path()).paths("test");
    paths.ensure_dirs().unwrap();
    let store = ferrosky_profile::ProfileStore::open(
        &paths.profiles,
        Arc::new(ferrosky_core::clock::SystemClock),
    )
    .unwrap();
    let site = store.active().settings.site.clone();
    let id = store.active().id;
    store
        .update_settings(id, |s| s.app.polling_interval_s = 0.1)
        .unwrap();
    store.flush().await.unwrap();
    drop(store);
    let mut simulated = json!({
        "slewRateDegS": 60.0,
        "altAzimuth": true,
        "polarAltitudeErrorArcmin": 90.0,
        "eastLeanArcmin": 60.0,
        "polarAzimuthErrorArcmin": 180.0,
    });
    for (key, value) in mount.as_object().unwrap() {
        simulated[key] = value.clone();
    }
    let log = logging::init(&paths, &LogConfig::default(), false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let config = DaemonConfig {
        sim: Some(json!({
            "mount": simulated,
            "site": { "latitudeDeg": site.latitude_deg, "longitudeDeg": site.longitude_deg },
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
    for kind in [DeviceKind::Camera, DeviceKind::Mount] {
        let job = core.connect_job(kind, None).unwrap();
        succeeded(&core, &job).await;
    }
    Rig { core, _dir: dir }
}

async fn finished(core: &CoreHandle, job: &JobSnapshot) -> JobSnapshot {
    core.jobs()
        .wait(job.id, Duration::from_mins(2))
        .await
        .expect("job exists")
}

async fn succeeded(core: &CoreHandle, job: &JobSnapshot) {
    let job = finished(core, job).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
}

fn capture() -> CaptureRequest {
    let mut request = CaptureRequest::new(Duration::from_millis(100), ImageType::Snapshot);
    request.binning = Some(4);
    request.save = false;
    request
}

fn options(compensate: bool) -> TiltOptions {
    TiltOptions {
        capture: capture(),
        points: 4,
        from_deg: Some(110.0),
        to_deg: Some(240.0),
        compensate,
    }
}

fn separation_arcsec(a: Equatorial, b: Equatorial) -> f64 {
    let (dec, ra) = (
        (a.dec - b.dec).arcsec(),
        (a.ra - b.ra).wrap_pm180().arcsec(),
    );
    dec.hypot(ra * a.dec.rad().cos())
}

/// A direction in the south, 45 degrees up.
fn target(core: &CoreHandle) -> Equatorial {
    let site = &core.profiles().active().settings.site;
    let place = Site {
        latitude: Angle::from_deg(site.latitude_deg),
        longitude: Angle::from_deg(site.longitude_deg),
        elevation_m: site.elevation_m,
    };
    let sky = Astrometry::new(jiff::Timestamp::now(), 0.0);
    let direction = Horizontal {
        alt: Angle::from_deg(45.0),
        az: Angle::from_deg(200.0),
    };
    sky.transform(sky.from_horizontal(direction, &place), Epoch::J2000)
}

fn truth(core: &CoreHandle) -> Equatorial {
    core.sim_world()
        .expect("simulator")
        .mount
        .lock()
        .pointing_j2000()
}

async fn slew(core: &CoreHandle, to: Equatorial) {
    let mount = core.equipment().mount().unwrap();
    mount.slew(to, &CancellationToken::new()).await.unwrap();
}

/// How far the telescope moves over the sky in `seconds`, arcseconds.
async fn drift(core: &CoreHandle, seconds: u64) -> f64 {
    let before = truth(core);
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    separation_arcsec(before, truth(core))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leaning_mount_is_measured_and_corrected_with_rates() {
    let rig = rig(json!({})).await;
    let core = &rig.core;
    assert!(core.mount_tilt().applies);
    let aim = target(core);
    slew(core, aim).await;
    let off = separation_arcsec(aim, truth(core));
    assert!(off > 3600.0, "the lean moves the goto: {off}");
    let free = drift(core, 5).await;
    assert!(free > 1.0, "the lean lets the field drift: {free}");

    succeeded(core, &core.mount_tilt_job(options(true)).unwrap()).await;
    let state = core.mount_tilt();
    let measured = state.measured.expect("a result");
    assert!((measured.lean_deg - 1.76).abs() < 0.02, "{measured:?}");
    assert!(
        (measured.low_side_azimuth_deg - 148.4).abs() < 0.5,
        "{measured:?}"
    );
    assert!(measured.residual_arcsec < 30.0, "{measured:?}");
    assert_eq!(measured.points, 4);
    assert!(state.compensate);

    slew(core, aim).await;
    let hit = separation_arcsec(aim, truth(core));
    assert!(hit < 60.0, "the goto is corrected: {hit}");
    let shown = core.equipment().mount().unwrap().state().status.unwrap();
    let shown = separation_arcsec(shown.pointing().unwrap(), truth(core));
    assert!(shown < 60.0, "the status shows the sky: {shown}");

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let state = core.mount_tilt();
    assert_eq!(state.tracking, MountTiltTracking::Rate);
    assert!(state.drift_arcsec_per_s.unwrap() > 0.2, "{state:?}");
    let held = drift(core, 5).await;
    assert!(held < free / 10.0, "{held} of {free}");

    // Off again: the mount tracks and points as before.
    assert!(core.set_mount_tilt_compensation(false).await.unwrap());
    let loose = drift(core, 5).await;
    assert!(loose > free / 2.0, "{loose} of {free}");
    // The model is kept until the connection ends.
    assert!(core.set_mount_tilt_compensation(true).await.unwrap());
    core.equipment()
        .mount()
        .unwrap()
        .disconnect(ferrosky_equipment::DisconnectReason::User)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let state = core.mount_tilt();
    assert!(state.measured.is_none() && !state.compensate && !state.applies);
}

#[tokio::test(flavor = "multi_thread")]
async fn pulses_follow_the_drift_of_a_mount_without_rates() {
    let rig = rig(json!({ "trackingOffset": false })).await;
    let core = &rig.core;
    let aim = target(core);
    slew(core, aim).await;
    let free = drift(core, 6).await;
    succeeded(core, &core.mount_tilt_job(options(true)).unwrap()).await;
    slew(core, aim).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(core.mount_tilt().tracking, MountTiltTracking::Pulses);
    let held = drift(core, 6).await;
    // A pulse of the shortest length is 0.2 arcseconds.
    assert!(held < 0.6 && held < free / 2.0, "{held} of {free}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_moves_the_model_and_keeps_the_lean() {
    let rig = rig(json!({ "trackingOffset": false, "pulseGuiding": false })).await;
    let core = &rig.core;
    succeeded(core, &core.mount_tilt_job(options(false)).unwrap()).await;
    assert!(!core.mount_tilt().compensate);
    let aim = target(core);
    let mount = core.equipment().mount().unwrap();

    // The mount takes this sync itself, so its zero points change under the resting model.
    slew(core, aim).await;
    mount.sync(truth(core)).await.unwrap();
    assert!(core.set_mount_tilt_compensation(true).await.unwrap());
    slew(core, aim).await;
    let hit = separation_arcsec(aim, truth(core));
    // The simulator shifts right ascension and declination in a sync, a real mount its axes:
    // the rest of more than a degree is what the model cannot follow.
    assert!(hit < 240.0, "{hit}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(core.mount_tilt().tracking, MountTiltTracking::GotoOnly);

    // This one goes to the model: the next goto is off by what the sync said wrongly.
    let mut wrong = truth(core);
    wrong.dec = wrong.dec + Angle::from_arcmin(10.0);
    mount.sync(wrong).await.unwrap();
    slew(core, aim).await;
    let off = separation_arcsec(aim, truth(core));
    assert!((off - 600.0).abs() < 60.0, "{off}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_equatorial_mount_has_no_tilt_to_measure() {
    let rig = rig(json!({ "altAzimuth": false })).await;
    let core = &rig.core;
    assert!(!core.mount_tilt().applies);
    let job = finished(core, &core.mount_tilt_job(options(true)).unwrap()).await;
    let Some(JobOutcome::Failed { extra, .. }) = job.outcome else {
        panic!("{:?}", job.outcome);
    };
    assert!(
        extra.values().any(|value| value == "mount-tilt-equatorial"),
        "{extra:?}"
    );
    assert!(!core.set_mount_tilt_compensation(true).await.unwrap());
}
