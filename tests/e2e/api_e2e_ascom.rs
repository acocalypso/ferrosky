// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared real-daemon acceptance for the official ASCOM Alpaca and Windows simulators.

use ferrosky_client::{Client, ClientConfig, ClientError, job_result};
use ferrosky_proto::{
    CaptureRequest, CaptureResult, DeviceKindDto, GenericDeviceStateDto, JobState, ProblemCode,
};
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);

const DEVICES: &[(DeviceKindDto, &str)] = &[
    (DeviceKindDto::Camera, "camera"),
    (DeviceKindDto::GuideCamera, "camera"),
    (DeviceKindDto::Mount, "telescope"),
    (DeviceKindDto::Focuser, "focuser"),
    (DeviceKindDto::FilterWheel, "filterwheel"),
    (DeviceKindDto::Rotator, "rotator"),
    (DeviceKindDto::Dome, "dome"),
    (DeviceKindDto::FlatDevice, "covercalibrator"),
    (DeviceKindDto::Switch, "switch"),
    (DeviceKindDto::Weather, "observingconditions"),
    (DeviceKindDto::SafetyMonitor, "safetymonitor"),
];

#[tokio::test]
#[ignore = "requires a dedicated Alpaca OmniSim or Windows ASCOM Platform simulator installation"]
async fn official_simulators_through_named_daemons() {
    let (backend, deployment) = match std::env::var("FERROSKY_OMNISIM_URL") {
        Ok(endpoint) => (
            "alpaca",
            format!(
                "[alpaca]\ndiscover = false\ndirect = [{}]\n",
                json!(endpoint)
            ),
        ),
        Err(_) if cfg!(windows) => ("ascom", "[ascom]\nenabled = true\n".to_owned()),
        Err(error) => panic!("set FERROSKY_OMNISIM_URL to the dedicated simulator: {error}"),
    };
    let temp = tempfile::tempdir().unwrap();
    let binary = daemon::binary().await.unwrap();
    let first = daemon::spawn(binary, temp.path(), "vendor-a", options(&deployment))
        .await
        .unwrap();
    let second = daemon::spawn(binary, temp.path(), "vendor-b", options(&deployment))
        .await
        .unwrap();
    let primary = client(&first);
    let secondary = client(&second);
    let camera = discover(&primary, backend, DeviceKindDto::Camera, "camera").await;
    primary
        .connect_and_wait(DeviceKindDto::Camera, Some(&camera), WAIT)
        .await
        .unwrap();
    claim_is_shared(&secondary, &camera).await;
    capture(&primary).await;
    primary.disconnect(DeviceKindDto::Camera).await.unwrap();
    secondary
        .connect_and_wait(DeviceKindDto::GuideCamera, Some(&camera), WAIT)
        .await
        .unwrap();
    secondary
        .disconnect(DeviceKindDto::GuideCamera)
        .await
        .unwrap();

    for &(kind, class) in &DEVICES[2..] {
        let id = discover(&primary, backend, kind, class).await;
        primary
            .connect_and_wait(kind, Some(&id), WAIT)
            .await
            .unwrap_or_else(|error| panic!("connect {kind:?}: {error:?}"));
        let state: GenericDeviceStateDto = primary.device_state(kind).await.unwrap();
        assert!(
            state.connected && state.status.is_some(),
            "{kind:?}: {state:?}"
        );
        primary.disconnect(kind).await.unwrap();
    }
    let profile = primary
        .system_info()
        .await
        .unwrap()
        .active_profile_id
        .unwrap();
    let settings: Value = primary
        .get_json(&format!("/profiles/{profile}/settings"))
        .await
        .unwrap();
    assert_eq!(settings["devices"]["camera"]["deviceId"], camera);
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

fn options(deployment: &str) -> SpawnOptions {
    SpawnOptions {
        sim: false,
        port: Some(0),
        deployment: Some(deployment.to_owned()),
        ..SpawnOptions::default()
    }
}

fn client(daemon: &Daemon) -> Client {
    Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap()
}

async fn discover(client: &Client, backend: &str, kind: DeviceKindDto, class: &str) -> String {
    let devices = client.rescan(kind).await.unwrap();
    let prog_id = format!("ascom:ascom.simulator.{class}");
    devices
        .items
        .into_iter()
        .find(|device| device.backend == backend && (backend != "ascom" || device.id == prog_id))
        .unwrap_or_else(|| panic!("official {backend} simulator for {kind:?} is unavailable"))
        .id
}

async fn claim_is_shared(client: &Client, id: &str) {
    let guide = client.rescan(DeviceKindDto::GuideCamera).await.unwrap();
    let camera = guide
        .items
        .into_iter()
        .find(|device| device.id == id)
        .unwrap();
    assert_eq!(camera.claimed_by.unwrap().instance, "vendor-a");
    let result = client.connect(DeviceKindDto::GuideCamera, Some(id)).await;
    match result.unwrap_err() {
        ClientError::Problem(problem) => {
            assert_eq!(problem.status, StatusCode::CONFLICT.as_u16());
            assert_eq!(problem.code, ProblemCode::DeviceClaimed);
        }
        error => panic!("expected a shared claim conflict: {error:?}"),
    }
}

async fn capture(client: &Client) {
    let request: CaptureRequest = serde_json::from_value(json!({
        "exposureS": 0.1,
        "type": "light",
        "save": false,
        "binning": 1,
        "subframe": {"xPx": 0, "yPx": 0, "widthPx": 24, "heightPx": 16}
    }))
    .unwrap();
    let job = client.capture(&request, Some(WAIT)).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let id = job_result::<CaptureResult>(&job).unwrap().image_id.unwrap();
    let pixels = client.pixels(id).await.unwrap();
    assert_eq!((pixels.width, pixels.height), (24, 16));
}
