// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Representative flows through the typed client against a real simulator daemon.

use ferrosky_client::{Client, ClientConfig, job_result};
use ferrosky_proto::catalog::{CatalogQuery, TargetFavoriteRequest};
use ferrosky_proto::{
    CaptureRequest, CaptureResult, DeviceKindDto, DitherRequest, FocuserMoveRequest,
    GuiderConnectionRequest, GuiderSourceDto, GuiderStartRequest, GuiderStateKind, ImageListQuery,
    JobListQuery, JobState, LogQuery, Phd2ConnectRequest, Phd2EquipmentRequest,
    Phd2ProfileSelectRequest, SettleDto, SettleResultDto, StarSelectRequest, StepsQuery,
};
use ferrosky_testkit::daemon::{self, SpawnOptions};
use serde_json::json;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

fn target_request(name: &str, rotation: Option<f64>) -> TargetFavoriteRequest {
    TargetFavoriteRequest {
        name: name.into(),
        ra_deg: 10.68,
        dec_deg: 41.27,
        rotation_deg: rotation,
        notes: None,
        catalog_object_id: None,
    }
}

// One end-to-end walkthrough against a single daemon; the steps share its state.
#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn client_flows() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "clientflows",
        SpawnOptions {
            port: Some(0),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let client = Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();

    // system
    assert_eq!(client.system_health().await.unwrap().status, "ok");
    client.system_capabilities().await.unwrap();
    client.system_time().await.unwrap();
    client.system_metrics().await.unwrap();
    client.system_logs(&LogQuery::default()).await.unwrap();

    // devices
    for (kind, id) in [
        (DeviceKindDto::Camera, "sim:camera"),
        (DeviceKindDto::Mount, "sim:mount"),
        (DeviceKindDto::Focuser, "sim:focuser"),
        (DeviceKindDto::FilterWheel, "sim:filter-wheel"),
    ] {
        client.connect_and_wait(kind, Some(id), WAIT).await.unwrap();
    }
    assert!(client.camera_state().await.unwrap().connected);
    assert!(client.mount_state().await.unwrap().connected);
    assert_ne!(client.filter_wheel_filters().await.unwrap().len(), 0);
    client
        .device_properties(DeviceKindDto::Camera)
        .await
        .unwrap();
    let position = client
        .focuser_state()
        .await
        .unwrap()
        .status
        .unwrap()
        .position;
    let moved = client
        .focuser_move(&FocuserMoveRequest {
            position: Some(position + 10),
            delta: None,
        })
        .await
        .unwrap();
    client.wait_job(moved.id, WAIT).await.unwrap();
    client.mount_stop().await.unwrap();
    guider_flow(&client).await;

    // capture and pixels
    let request: CaptureRequest =
        serde_json::from_value(json!({"exposureS": 0.2, "type": "light", "save": true})).unwrap();
    let job = client.capture(&request, Some(WAIT)).await.unwrap();
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let id = job_result::<CaptureResult>(&job).unwrap().image_id.unwrap();
    let pixels = client.pixels(id).await.unwrap();
    assert_eq!(
        pixels.data.len(),
        pixels.width as usize * pixels.height as usize
    );
    client.image_stats(id, Some(64)).await.unwrap();
    client.image_stars(id, Some(20)).await.unwrap();
    assert_eq!(client.image_tilt(id).await.unwrap().zones.len(), 9);
    assert!(!client.image_aberration(id).await.unwrap().is_empty());
    assert!(!client.image_thumbnail(id).await.unwrap().is_empty());
    let page = client.images(&ImageListQuery::default()).await.unwrap();
    assert!(page.items.iter().any(|i| i.id == id));
    client.imaging_state().await.unwrap();
    let jobs = client.jobs(&JobListQuery::default()).await.unwrap();
    assert!(jobs.items.iter().any(|j| j.id == job.id));

    // catalogue, targets, night, solar system
    client.catalog_packs().await.unwrap();
    let hits = client
        .catalog_search(&CatalogQuery {
            q: Some("M31".into()),
            limit: Some(5),
            ..CatalogQuery::default()
        })
        .await
        .unwrap();
    if let Some(hit) = hits.first() {
        client.catalog_object(&hit.id).await.unwrap();
        client.catalog_visibility(&hit.id, None).await.unwrap();
    }
    let created = client
        .create_target(&target_request("Test target", None))
        .await
        .unwrap();
    assert_eq!(client.target(created.id).await.unwrap().name, "Test target");
    assert!(
        client
            .targets()
            .await
            .unwrap()
            .iter()
            .any(|t| t.id == created.id)
    );
    let updated = client
        .update_target(created.id, &target_request("Renamed", Some(12.0)))
        .await
        .unwrap();
    assert_eq!(updated.name, "Renamed");
    client.delete_target(created.id).await.unwrap();
    assert!(client.target(created.id).await.is_err());
    client.night(None).await.unwrap();
    client.solar_system_bodies(None).await.unwrap();

    // profiles, site, client data, files, prompts
    client.active_profile().await.unwrap();
    client.site().await.unwrap();
    client.settings_schema().await.unwrap();
    client
        .put_client_data("gui", "layout", &json!({"zoom": 2}))
        .await
        .unwrap();
    assert_eq!(
        client.client_data("gui", "layout").await.unwrap()["zoom"],
        2
    );
    client.delete_client_data("gui", "layout").await.unwrap();
    client.file_roots().await.unwrap();
    client.prompts().await.unwrap();

    daemon.shutdown().await.unwrap();
}

async fn guider_flow(client: &Client) {
    let connected = client
        .guider_connect(
            &GuiderConnectionRequest {
                source: Some(GuiderSourceDto::Simulator),
            },
            Some(WAIT),
        )
        .await
        .unwrap();
    assert_eq!(
        connected.state,
        JobState::Succeeded,
        "{:?}",
        connected.error
    );
    let settle = SettleDto {
        pixels: 2.0,
        time_s: 0.0,
        timeout_s: 120.0,
    };
    guide_and_dither(client, settle, 1.0).await;
    assert!(client.guider_frame().await.unwrap().image_id.is_some());
    client.guider_stop().await.unwrap();
    client.guider_disconnect().await.unwrap();
    assert!(!client.guider_state().await.unwrap().connected);
}

async fn guide_and_dither(client: &Client, settle: SettleDto, pixels: f64) {
    let start = client
        .guider_start(
            &GuiderStartRequest {
                force_calibration: false,
                settle: Some(settle),
            },
            None,
        )
        .await
        .unwrap();
    let start = client
        .wait_job(start.id, Duration::from_secs(180))
        .await
        .unwrap();
    assert!(job_result::<SettleResultDto>(&start).unwrap().success);
    assert_eq!(
        client.guider_state().await.unwrap().state,
        GuiderStateKind::Guiding
    );
    let dither = client
        .guider_dither(
            &DitherRequest {
                pixels: Some(pixels),
                ra_only: None,
                settle: Some(settle),
            },
            None,
        )
        .await
        .unwrap();
    let dither = client
        .wait_job(dither.id, Duration::from_secs_f64(settle.timeout_s + 10.0))
        .await
        .unwrap();
    assert!(job_result::<SettleResultDto>(&dither).unwrap().success);
    let steps = client.guider_steps(&StepsQuery::default()).await.unwrap();
    assert!(steps.last_seq > 0);
}

#[tokio::test]
#[ignore = "needs a dedicated, already running PHD2 simulator with its event server enabled"]
async fn live_phd2_through_daemon() {
    let host = std::env::var("FERROSKY_PHD2_HOST").expect("PHD2 simulator host");
    let port = std::env::var("FERROSKY_PHD2_PORT")
        .expect("PHD2 simulator event-server port")
        .parse()
        .unwrap();
    let profile = std::env::var("FERROSKY_PHD2_PROFILE").expect("PHD2 simulator profile");
    let temp = tempfile::tempdir().unwrap();
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "phd2flows",
        SpawnOptions {
            port: Some(0),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap();
    let client = Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();
    let connected = client
        .phd2_connect(
            &Phd2ConnectRequest {
                host: Some(host),
                port: Some(port),
                instance: Some(1),
                launch: Some(false),
            },
            Some(WAIT),
        )
        .await
        .unwrap();
    assert_eq!(
        connected.state,
        JobState::Succeeded,
        "{:?}",
        connected.error
    );
    client
        .phd2_select_profile(&Phd2ProfileSelectRequest {
            id: None,
            name: Some(profile),
        })
        .await
        .unwrap();
    let equipment = client.phd2_equipment().await.unwrap();
    assert_eq!(equipment.camera.unwrap().name, "Simulator");
    assert!(
        client
            .phd2_set_equipment(&Phd2EquipmentRequest { connected: true })
            .await
            .unwrap()
            .connected
    );
    client.guider_loop().await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    client
        .guider_select_star(&StarSelectRequest::default())
        .await
        .unwrap();
    guide_and_dither(
        &client,
        SettleDto {
            pixels: 1.5,
            time_s: 10.0,
            timeout_s: 60.0,
        },
        3.0,
    )
    .await;
    client.guider_stop().await.unwrap();
    client
        .phd2_set_equipment(&Phd2EquipmentRequest { connected: false })
        .await
        .unwrap();
    client.phd2_disconnect(false).await.unwrap();
    daemon.shutdown().await.unwrap();
}
