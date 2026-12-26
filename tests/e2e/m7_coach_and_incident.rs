// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! M7 acceptance flow (T78 item 3) through the typed client against `ferroskyd --sim`: guider
//! source `simulator`, a short Guiding Coach session with a report and findings, guiding, a
//! simulated fault, then the incident list, its detail with frames, a context image and the zip
//! archive.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Read as _;
use std::time::Duration;

use ferrosky_client::{Client, ClientConfig, job_result};
use ferrosky_proto::{
    CoachHistoryQuery, CoachStartRequest, DiagnosticsOptions, GuideIncidentImageKind,
    GuiderConnectionRequest, GuiderSettingsPatch, GuiderSourceDto, GuiderStartRequest, JobState,
    SettleDto, SettleResultDto,
};
use ferrosky_testkit::daemon::{self, SpawnOptions};

const WAIT: Duration = Duration::from_secs(30);

/// Polls `f` every 250 ms until it returns `Some`.
async fn poll<T, F, Fut>(within: Duration, what: &str, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    tokio::time::timeout(within, async {
        loop {
            if let Some(value) = f().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn m7_coach_and_incident() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = daemon::spawn(
        daemon::binary().await.unwrap(),
        temp.path(),
        "m7coach",
        SpawnOptions {
            sim: true,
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

    // a short coach session with a report and findings
    let started = client
        .guider_start_coach(&CoachStartRequest {
            steps: Some(vec!["CameraCheck".into()]),
            exposure_seconds: Some(vec![0.5]),
            frames_per_combination: Some(3),
            ..CoachStartRequest::default()
        })
        .await
        .unwrap();
    assert!(started.accepted);
    let done = poll(Duration::from_secs(180), "the coach session", || async {
        let status = client.guider_coach().await.unwrap();
        (status.phase != "Running").then_some(status)
    })
    .await;
    assert_eq!(done.phase, "Complete", "{done:?}");
    let report = done.report.expect("a report");
    assert_ne!(report.findings.len(), 0, "{report:?}");
    let history = client
        .guider_coach_history(&CoachHistoryQuery { max: Some(3) })
        .await
        .unwrap();
    assert_eq!(history[0].id, report.id);

    // guiding, then a simulated fault
    let settle = SettleDto {
        pixels: 2.0,
        time_s: 0.0,
        timeout_s: 120.0,
    };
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
    client.guider_algorithms().await.unwrap();
    // a fault does not always disturb guiding enough: try the next one
    let mut found = None;
    for fault in ["CameraFailure", "Bump", "Runaway"] {
        client
            .guider_patch_settings(&GuiderSettingsPatch {
                values: BTreeMap::from([("SimulateFault".to_owned(), fault.to_owned())]),
            })
            .await
            .unwrap();
        found = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let list = client.guider_incidents().await.unwrap();
                if let Some(id) = list
                    .recording_id
                    .or_else(|| list.incidents.first().map(|incident| incident.id.clone()))
                {
                    return id;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .ok();
        if found.is_some() {
            break;
        }
    }
    let id = found.expect("a simulated fault starts an incident");
    client.guider_stop().await.unwrap();
    client.guider_disconnect().await.unwrap();

    // the incident: list, detail with frames, a context image, the archive
    let list = poll(Duration::from_secs(60), "the saved incident", || async {
        let list = client.guider_incidents().await.unwrap();
        let saved = list.recording_id.is_none()
            && list
                .incidents
                .iter()
                .any(|incident| incident.id == id && incident.end_reason != "recording");
        saved.then_some(list)
    })
    .await;
    assert!(
        list.incidents
            .iter()
            .any(|incident| incident.id == id && incident.tags.simulator)
    );
    let incident = client.guider_incident(&id).await.unwrap();
    assert_ne!(incident.frames.len(), 0);
    let frame = incident
        .frames
        .iter()
        .find(|frame| frame.has_context)
        .expect("a frame with a context image");
    let image = client
        .guider_incident_image(&id, frame.frame, GuideIncidentImageKind::Context)
        .await
        .unwrap();
    assert!(image.width > 0 && image.height > 0);
    assert!(image.png.starts_with(b"\x89PNG"));
    let archive = client.guider_incident_archive(&id).await.unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.to_vec())).unwrap();
    let mut json = String::new();
    zip.by_name("incident.json")
        .unwrap()
        .read_to_string(&mut json)
        .unwrap();
    assert!(json.contains(&id));
    assert!(zip.by_name("context.fits").is_ok());

    diagnostics_contains_opted_in_incident(&client, &id).await;
    client.guider_delete_incident(&id).await.unwrap();
    daemon.shutdown().await.unwrap();
}

async fn diagnostics_contains_opted_in_incident(client: &Client, id: &str) {
    let options = DiagnosticsOptions {
        include_incidents: Some(true),
        ..DiagnosticsOptions::default()
    };
    let name = format!("incidents/{id}.zip");
    let preview = client.system_diagnostics_preview(&options).await.unwrap();
    assert!(
        preview
            .files
            .iter()
            .any(|file| file.path == name && file.estimated)
    );
    let diagnostics = client.system_diagnostics(&options).await.unwrap();
    let mut outer = zip::ZipArchive::new(std::io::Cursor::new(diagnostics.zip)).unwrap();
    let mut incident = Vec::new();
    outer
        .by_name(&name)
        .unwrap()
        .read_to_end(&mut incident)
        .unwrap();
    let mut inner = zip::ZipArchive::new(std::io::Cursor::new(incident)).unwrap();
    assert!(inner.by_name("context.fits").is_ok());
}
