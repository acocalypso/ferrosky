// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, flats::require_safe,
    jobs::JobStateKind, logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{kind::DeviceKind, meta::ImageType};
use ferrosky_equipment::{CalibratorState, CoverState};
use ferrosky_imaging::history::ImageFilter;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

/// Upper bound for one flat instruction in these tests. The simulator panel reaches half the
/// well in about 1 s at half output (0.45 s at full output) and the bright simulated sky
/// needs about 0.2 s, so every mode converges within a few short probes.
const STEP: Duration = Duration::from_secs(20);

const PANEL_RIG: [DeviceKind; 3] = [
    DeviceKind::Camera,
    DeviceKind::FlatDevice,
    DeviceKind::SafetyMonitor,
];

async fn simulator(kinds: &[DeviceKind]) -> (tempfile::TempDir, CoreHandle) {
    let data = tempfile::tempdir().unwrap();
    let paths = Roots::under(data.path()).paths("flat-test");
    paths.ensure_dirs().unwrap();
    let mut config = DaemonConfig::default();
    config.api.mdns.enabled = false;
    config.ascom.enabled = false;
    config.paths.claim_runtime_dir = Some(data.path().join("claims"));
    config.sim = Some(json!({
        "camera": {"width": 64, "height": 48},
        "sky": {"skyEPerArcsec2S": 26000.0, "starDensityPerSqDeg": 0.0}
    }));
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut options = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "flat-test".into(),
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
    (data, core)
}

fn flat_host(core: &CoreHandle) -> AppHost {
    AppHost::new(core.clone())
}

fn flat_node(kind: &str, params: Value) -> Node {
    let mut node = Node::new(kind);
    node.params = serde_json::from_value(params).unwrap();
    node
}

async fn run_flat(host: &AppHost, kind: &str, params: Value) -> Result<(), String> {
    let node = flat_node(kind, params);
    validate(host, &node)?;
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(STEP, execute(host, &node, &CancellationToken::new()))
        .await
        .unwrap_or_else(|_| panic!("{kind} took longer than {STEP:?}"));
    eprintln!("{kind}: {:?}", started.elapsed());
    result
}

async fn execute_flat(host: &AppHost, kind: &str, params: Value) {
    run_flat(host, kind, params)
        .await
        .unwrap_or_else(|error| panic!("{kind}: {error}"));
}

fn images(core: &CoreHandle) -> Vec<Arc<ferrosky_imaging::ImageRecord>> {
    core.imaging()
        .catalog()
        .list(&ImageFilter::default(), None, 50)
        .0
}

fn calibrator(core: &CoreHandle) -> Option<CalibratorState> {
    core.equipment().flat_device()?.state().status?.calibrator
}

/// Configure a safety monitor that is not connected, which reads as unsafe.
fn make_unsafe(core: &CoreHandle) {
    let active = core.profiles().active().id;
    core.profiles()
        .update_settings(active, |settings| {
            settings.devices.safety_monitor.device_id = Some("sim:unplugged".into());
        })
        .unwrap();
}

/// Without a connected safety monitor, [`make_unsafe`] reads as unsafe.
const UNMONITORED_RIG: [DeviceKind; 2] = [DeviceKind::Camera, DeviceKind::FlatDevice];

const AUTO_EXPOSURE: &str = "flatDevice.autoExposureFlat";
/// At full brightness the first probe, the midpoint 0.45 s, lands on the 50 % target.
fn auto_exposure() -> Value {
    json!({"minExposureS": 0.2, "maxExposureS": 0.7, "brightness": 255, "save": false})
}

#[tokio::test]
async fn auto_exposure_flat_measures_and_stores_training() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    execute_flat(&host, AUTO_EXPOSURE, auto_exposure()).await;
    let trained = std::fs::read_dir(core.paths().data.join("flat-training"))
        .unwrap()
        .count();
    assert_eq!(trained, 1);
    assert_eq!(calibrator(&core), Some(CalibratorState::Off));
    assert_eq!(
        images(&core).len(),
        1,
        "rejected exposure probes must stay out of the image catalog"
    );
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn trained_flat_reuses_the_measured_exposure() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    assert!(
        run_flat(
            &host,
            "flatDevice.trainedFlatExposure",
            json!({"save": false})
        )
        .await
        .unwrap_err()
        .contains("no trained flat")
    );
    execute_flat(&host, AUTO_EXPOSURE, auto_exposure()).await;
    execute_flat(
        &host,
        "flatDevice.trainedFlatExposure",
        json!({"count": 2, "save": false}),
    )
    .await;
    let records = images(&core);
    assert_eq!(records.len(), 3);
    assert_eq!(calibrator(&core), Some(CalibratorState::Off));
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn trained_dark_flat_runs_dark_and_while_unsafe() {
    let (_data, core) = simulator(&UNMONITORED_RIG).await;
    let host = flat_host(&core);
    execute_flat(&host, AUTO_EXPOSURE, auto_exposure()).await;
    // Rain or a closed roof does not matter for a dark flat behind a closed cover.
    make_unsafe(&core);
    assert!(require_safe(&core).is_err());
    execute_flat(
        &host,
        "flatDevice.trainedDarkFlatExposure",
        json!({"save": false}),
    )
    .await;
    let dark = images(&core)
        .into_iter()
        .filter(|image| image.image_type == ImageType::DarkFlat)
        .count();
    assert_eq!(dark, 1);
    assert_eq!(calibrator(&core), Some(CalibratorState::Off));
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn auto_brightness_flat_searches_the_panel_brightness() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    execute_flat(
        &host,
        "flatDevice.autoBrightnessFlat",
        json!({"exposureS": 0.5, "minBrightness": 64, "maxBrightness": 255, "save": false}),
    )
    .await;
    assert_eq!(images(&core).len(), 1);
    assert_eq!(calibrator(&core), Some(CalibratorState::Off));
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn sky_flat_adjusts_exposure_between_frames() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    let panel = core.equipment().flat_device().unwrap();
    panel.open_cover(&CancellationToken::new()).await.unwrap();
    execute_flat(
        &host,
        "flatDevice.skyFlat",
        json!({"count": 2, "minExposureS": 0.01, "maxExposureS": 1.0, "save": false}),
    )
    .await;
    assert_eq!(images(&core).len(), 2);
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn sky_flats_are_refused_while_unsafe() {
    let (_data, core) = simulator(&[DeviceKind::Camera]).await;
    let host = flat_host(&core);
    make_unsafe(&core);
    let error = run_flat(
        &host,
        "flatDevice.skyFlat",
        json!({"minExposureS": 0.1, "maxExposureS": 1.0, "save": false}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("safety monitor"), "{error}");
    assert_eq!(images(&core).len(), 0);
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn panel_flats_run_while_unsafe_and_leave_the_cover_closed() {
    let (_data, core) = simulator(&UNMONITORED_RIG).await;
    let host = flat_host(&core);
    let panel = core.equipment().flat_device().unwrap();
    panel.open_cover(&CancellationToken::new()).await.unwrap();
    make_unsafe(&core);
    assert!(require_safe(&core).is_err());
    // The cover was open, so it would be reopened afterwards; unsafe conditions keep it shut.
    execute_flat(&host, AUTO_EXPOSURE, auto_exposure()).await;
    assert_eq!(images(&core).len(), 1);
    assert_eq!(
        panel.state().status.and_then(|status| status.cover),
        Some(CoverState::Closed)
    );
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn panel_flats_reopen_a_cover_that_was_open() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    let panel = core.equipment().flat_device().unwrap();
    panel.open_cover(&CancellationToken::new()).await.unwrap();
    execute_flat(&host, AUTO_EXPOSURE, auto_exposure()).await;
    assert_eq!(
        panel.state().status.and_then(|status| status.cover),
        Some(CoverState::Open)
    );
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn panel_flats_need_a_connected_flat_device() {
    let (_data, core) = simulator(&[DeviceKind::Camera]).await;
    let host = flat_host(&core);
    for kind in [AUTO_EXPOSURE, "flatDevice.autoBrightnessFlat"] {
        assert!(
            run_flat(&host, kind, auto_exposure()).await.is_err(),
            "{kind}"
        );
    }
    assert_eq!(images(&core).len(), 0);
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn reversed_bounds_are_rejected_before_running() {
    let (_data, core) = simulator(&[]).await;
    let host = flat_host(&core);
    for (kind, params) in [
        (
            AUTO_EXPOSURE,
            json!({"minExposureS": 2.0, "maxExposureS": 1.0}),
        ),
        (
            "flatDevice.autoBrightnessFlat",
            json!({"minBrightness": 200, "maxBrightness": 100}),
        ),
    ] {
        let error = validate(&host, &flat_node(kind, params)).unwrap_err();
        assert!(error.contains("reversed"), "{kind}: {error}");
    }
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn cancelling_a_flat_turns_the_light_off() {
    let (_data, core) = simulator(&PANEL_RIG).await;
    let host = flat_host(&core);
    // A long fixed exposure keeps the job busy after the light is on.
    let node = flat_node(
        AUTO_EXPOSURE,
        json!({"minExposureS": 5.0, "maxExposureS": 5.0, "save": false}),
    );
    let cancel = CancellationToken::new();
    let run = execute(&host, &node, &cancel);
    let watch = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while calibrator(&core) != Some(CalibratorState::Ready) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the flat illuminator never switched on");
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(STEP, async { tokio::join!(run, watch) })
        .await
        .expect("cancellation did not stop the flat");
    assert!(result.is_ok() || cancel.is_cancelled(), "{result:?}");
    // The job's cleanup switches the light off even though it was cancelled.
    tokio::time::timeout(Duration::from_secs(10), async {
        while calibrator(&core) != Some(CalibratorState::Off) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the flat illuminator stayed on after cancellation");
    assert_eq!(images(&core).len(), 0);
    shutdown(&core, Duration::from_secs(3)).await;
}
