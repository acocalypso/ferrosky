// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/flats/*` over a real HTTP server and the typed client: validation, run lifecycle, cover
//! prompts, trained exposures, and runs that outlive the client that started them.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind,
    logging, paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_client::{Client, ClientConfig, ClientError, flat_run_status};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::{
    FlatEntryRequest, FlatItemState, FlatMode, FlatRunPhase, FlatRunRequest, JobState, ProblemCode,
};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _};
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    addr: SocketAddr,
    server: tokio::task::JoinHandle<()>,
}

impl Rig {
    async fn new(kinds: &[DeviceKind], shutter: bool) -> Self {
        Self::with(kinds, json!({"mechanicalShutter": shutter})).await
    }

    /// `camera` adds to the configuration of the simulated camera.
    async fn with(kinds: &[DeviceKind], camera: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-flats");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(root.path().join("claims"));
        let mut simulated = json!({"width": 64, "height": 48});
        if let (Value::Object(all), Value::Object(more)) = (&mut simulated, camera) {
            all.extend(more);
        }
        config.sim = Some(json!({
            "camera": simulated,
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
                name: "routes-flats".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        for &kind in kinds {
            let job = core.connect_job(kind, None).unwrap();
            let done = core
                .jobs()
                .wait(job.id, Duration::from_secs(8))
                .await
                .unwrap();
            assert_eq!(done.state, JobStateKind::Succeeded, "{done:?}");
        }
        let app = ferrosky_api::router(core.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            _root: root,
            core,
            addr,
            server,
        }
    }

    fn client(&self) -> Client {
        Client::new(ClientConfig::new(
            format!("http://{}", self.addr).parse().unwrap(),
        ))
        .unwrap()
    }

    async fn finished(&self, id: Uuid) -> ferrosky_app::jobs::JobSnapshot {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Some(job) = self
                    .core
                    .jobs()
                    .wait(id, Duration::from_secs(1))
                    .await
                    .filter(|job| job.state.is_finished())
                {
                    return job;
                }
            }
        })
        .await
        .expect("the flat run did not finish")
    }

    async fn stop(self) {
        self.server.abort();
        shutdown(&self.core, Duration::from_secs(3)).await;
    }
}

const PANEL_RIG: [DeviceKind; 3] = [
    DeviceKind::Camera,
    DeviceKind::FilterWheel,
    DeviceKind::FlatDevice,
];

fn panel_entry(filter: &str, count: u32, dark_count: u32) -> FlatEntryRequest {
    let mut entry = FlatEntryRequest::new(FlatMode::AutoExposure);
    entry.filter = Some(filter.into());
    entry.count = count;
    entry.dark_count = dark_count;
    entry.min_exposure_s = Some(0.2);
    entry.max_exposure_s = Some(0.7);
    entry.brightness = Some(255);
    entry
}

fn run(entries: Vec<FlatEntryRequest>) -> FlatRunRequest {
    FlatRunRequest {
        entries,
        save: false,
        keep_panel_closed: None,
        cover_prompt_timeout_s: None,
        stop_on_failure: false,
        dither: true,
    }
}

fn problem(error: ClientError) -> ferrosky_proto::Problem {
    match error {
        ClientError::Problem(problem) => problem,
        other => panic!("expected a problem: {other:?}"),
    }
}

fn pointers(problem: &ferrosky_proto::Problem) -> Vec<String> {
    problem.extensions["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| error["pointer"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn invalid_runs_are_rejected_with_entry_pointers() {
    let rig = Rig::new(&PANEL_RIG, true).await;
    let client = rig.client();
    let empty = problem(client.flats_start(&run(vec![]), None).await.unwrap_err());
    assert_eq!(empty.code, ProblemCode::ValidationFailed);
    assert_eq!(pointers(&empty), ["/entries"]);

    let mut reversed = panel_entry("L", 1, 0);
    reversed.min_exposure_s = Some(2.0);
    reversed.max_exposure_s = Some(1.0);
    let error = problem(
        client
            .flats_start(&run(vec![panel_entry("L", 1, 0), reversed]), None)
            .await
            .unwrap_err(),
    );
    assert_eq!(pointers(&error), ["/entries/1/minExposureS"]);

    let mut binning = panel_entry("L", 1, 0);
    binning.binning = Some(9);
    let error = problem(
        client
            .flats_start(&run(vec![binning]), None)
            .await
            .unwrap_err(),
    );
    assert_eq!(pointers(&error), ["/entries/0/binning"]);

    let mut timeout = run(vec![panel_entry("L", 1, 0)]);
    timeout.cover_prompt_timeout_s = Some(1.0);
    let error = problem(client.flats_start(&timeout, None).await.unwrap_err());
    assert_eq!(pointers(&error), ["/coverPromptTimeoutS"]);

    // Unknown fields are refused.
    let raw = reqwest::Client::new()
        .post(format!("http://{}/api/v1/flats/runs", rig.addr))
        .json(&json!({"entries": [{"mode": "sky", "exposure": 1}]}))
        .send()
        .await
        .unwrap();
    assert!(raw.status().is_client_error());

    let missing = problem(client.flat_run(Uuid::now_v7()).await.unwrap_err());
    assert_eq!(missing.code, ProblemCode::NotFound);
    // Jobs of other kinds are not runs.
    let connect = rig.core.jobs().list(None, Some("device.connect"))[0].id;
    assert_eq!(
        problem(client.flat_run(connect).await.unwrap_err()).code,
        ProblemCode::NotFound
    );
    assert_eq!(client.flat_runs().await.unwrap().items.len(), 0);
    rig.stop().await;
}

#[tokio::test]
async fn camera_must_be_connected() {
    let rig = Rig::new(&[], true).await;
    let error = problem(
        rig.client()
            .flats_start(&run(vec![panel_entry("L", 1, 0)]), None)
            .await
            .unwrap_err(),
    );
    assert_eq!(error.code, ProblemCode::NotConnected);
    rig.stop().await;
}

async fn next_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("no event")
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["topic"] == "flats.frame" {
            return value;
        }
    }
}

/// A run keeps going after its client, its event stream and the server connection are gone.
#[tokio::test]
async fn run_survives_client_disconnect() {
    let rig = Rig::new(&PANEL_RIG, true).await;
    let mut request = format!("ws://{}/api/v1/ws", rig.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "ferrosky.v1".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    ws.send(Message::text(
        json!({"op": "subscribe", "id": "1", "topics": ["flats.*", "job.*"]}).to_string(),
    ))
    .await
    .unwrap();

    let client = rig.client();
    let job = client
        .flats_start(
            &run(vec![panel_entry("L", 6, 2), {
                let mut green = panel_entry("G", 2, 0);
                green.max_exposure_s = Some(2.0);
                green
            }]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(job.kind, "flats.run");
    let frame = next_frame(&mut ws).await;
    assert_eq!(frame["data"]["jobId"], job.id.to_string());
    assert!(frame["data"]["adu"].as_f64().unwrap() > 0.0);
    assert!(frame["data"]["targetAdu"].as_f64().is_some());

    // Live ADU, exposure and phase are in the job progress.
    let live = client.flat_run(job.id).await.unwrap();
    let status = flat_run_status(&live).unwrap();
    assert!(status.entries[0].adu.is_some());
    assert!(status.entries[0].exposure_s.is_some());
    assert_eq!(client.flat_runs().await.unwrap().items[0].id, job.id);

    // Every client goes away and the server stops accepting connections.
    drop(ws);
    drop(client);
    rig.server.abort();

    let done = rig.finished(job.id).await;
    assert_eq!(done.state, JobStateKind::Succeeded, "{:?}", done.outcome);
    let result = serde_json::to_value(match done.outcome {
        Some(ferrosky_app::jobs::JobOutcome::Succeeded(value)) => value,
        other => panic!("{other:?}"),
    })
    .unwrap();
    assert_eq!(result["imageIds"].as_array().unwrap().len(), 10);
    assert_eq!(result["phase"], "finished");
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn cover_prompt_is_answered_through_the_prompt_api() {
    let rig = Rig::new(&[DeviceKind::Camera, DeviceKind::SafetyMonitor], false).await;
    let client = rig.client();
    let mut sky = FlatEntryRequest::new(FlatMode::Sky);
    sky.count = 1;
    sky.dark_count = 2;
    sky.min_exposure_s = Some(0.01);
    sky.max_exposure_s = Some(3.0);
    let job = client.flats_start(&run(vec![sky]), None).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = client.flat_run(job.id).await.unwrap();
            assert!(!job.state.is_terminal(), "{job:?}");
            if let Some(status) = flat_run_status(&job).filter(|status| status.prompt_id.is_some())
            {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("no cover prompt");
    assert_eq!(status.phase, FlatRunPhase::AwaitingCover);
    let prompts = client.prompts().await.unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].kind, "flatCover");
    assert_eq!(Some(prompts[0].id), status.prompt_id);
    assert_eq!(prompts[0].options, ["Done", "Skip", "Abort run"]);
    client
        .answer_prompt(prompts[0].id, &ferrosky_proto::PromptAnswer { option: 0 })
        .await
        .unwrap();
    let finished = rig.finished(job.id).await;
    assert_eq!(
        finished.state,
        JobStateKind::Succeeded,
        "{:?}",
        finished.outcome
    );
    let job = client.flat_run(job.id).await.unwrap();
    let status = flat_run_status(&job).unwrap();
    assert_eq!(status.entries[0].dark_state, Some(FlatItemState::Succeeded));
    assert_eq!(status.entries[0].dark_frames_done, 2);
    rig.stop().await;
}

#[tokio::test]
async fn busy_devices_cancel_and_trained_exposures() {
    let rig = Rig::new(&PANEL_RIG, true).await;
    let client = rig.client();
    let job = client
        .flats_start(&run(vec![panel_entry("L", 40, 0)]), None)
        .await
        .unwrap();
    let busy = problem(
        client
            .flats_start(&run(vec![panel_entry("R", 1, 0)]), None)
            .await
            .unwrap_err(),
    );
    assert_eq!(busy.code, ProblemCode::ResourceBusy);
    // Wait until the first frame trained the exposure, then cancel.
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = client.flat_run(job.id).await.unwrap();
            if flat_run_status(&job).is_some_and(|status| status.entries[0].frames_done > 0) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("no flat frame");
    let cancelled = client.cancel_flat_run(job.id).await.unwrap();
    assert!(matches!(
        cancelled.state,
        JobState::Running | JobState::Cancelled
    ));
    assert_eq!(rig.finished(job.id).await.state, JobStateKind::Cancelled);
    let again = client.cancel_flat_run(job.id).await.unwrap();
    assert_eq!(again.state, JobState::Cancelled);

    let trained = client.trained_flat_exposures().await.unwrap().items;
    assert_eq!(trained.len(), 1);
    assert_eq!(trained[0].camera_id.as_deref(), Some("sim:camera"));
    assert_eq!(trained[0].brightness, Some(255));
    client
        .delete_trained_flat_exposure(&trained[0].id)
        .await
        .unwrap();
    assert_eq!(
        problem(
            client
                .delete_trained_flat_exposure(&trained[0].id)
                .await
                .unwrap_err()
        )
        .code,
        ProblemCode::NotFound
    );
    assert_eq!(
        problem(
            client
                .delete_trained_flat_exposure("../outside")
                .await
                .unwrap_err()
        )
        .code,
        ProblemCode::NotFound
    );
    let finished = client
        .flats_start(
            &run(vec![panel_entry("L", 1, 0)]),
            Some(Duration::from_secs(30)),
        )
        .await
        .unwrap();
    assert_eq!(finished.state, JobState::Succeeded);
    assert_eq!(
        client.clear_trained_flat_exposures().await.unwrap().deleted,
        1
    );
    assert_eq!(
        client.trained_flat_exposures().await.unwrap().items.len(),
        0
    );
    rig.stop().await;
}

/// The panel is bluish: at half scale on average its blue pixels are full.
#[tokio::test(flavor = "multi_thread")]
async fn a_flat_with_a_saturated_colour_is_not_kept() {
    let camera = json!({"color": true, "panelColor": [0.6, 0.6, 3.0]});
    let rig = Rig::with(&PANEL_RIG, camera).await;
    let client = rig.client();
    let mut entry = panel_entry("L", 2, 0);
    entry.min_exposure_s = Some(0.05);
    entry.max_exposure_s = Some(3.0);
    let job = client.flats_start(&run(vec![entry]), None).await.unwrap();
    rig.finished(job.id).await;
    let status = flat_run_status(&client.job(job.id).await.unwrap()).unwrap();
    let entry = &status.entries[0];
    assert_eq!(entry.state, FlatItemState::Failed, "{entry:?}");
    assert_eq!(entry.error_reason.as_deref(), Some("flat-blue-clipped"));
    assert_eq!(entry.frames_done, 0);
    rig.stop().await;

    // The same panel with a level that leaves room for the blue channel.
    let camera = json!({"color": true, "panelColor": [0.6, 0.6, 3.0]});
    let rig = Rig::with(&PANEL_RIG, camera).await;
    let client = rig.client();
    let mut entry = panel_entry("L", 2, 0);
    entry.min_exposure_s = Some(0.05);
    entry.max_exposure_s = Some(3.0);
    entry.target_fraction = 0.2;
    let job = client.flats_start(&run(vec![entry]), None).await.unwrap();
    rig.finished(job.id).await;
    let status = flat_run_status(&client.job(job.id).await.unwrap()).unwrap();
    assert_eq!(status.entries[0].frames_done, 2, "{:?}", status.entries[0]);
    rig.stop().await;
}
