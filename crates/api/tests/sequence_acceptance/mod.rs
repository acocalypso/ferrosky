// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Acceptance of unmodified N.I.N.A. exports through the simulator router.

use super::{Rig, decode};
use axum::{
    http::{Method, StatusCode},
    response::Response,
};
use ferrosky_app::{Event, jobs::JobStateKind, shutdown::shutdown};
use ferrosky_core::kind::DeviceKind;
use ferrosky_guiding::GuiderSource;
use ferrosky_nina_import::{Disposition, ImportResult};
use ferrosky_proto::Job;
use ferrosky_sequencer::{
    MAX_DOCUMENT_BYTES, Node, SequenceDoc,
    registry::{Availability, Registry},
    runtime::{NodeStatus, RunStatus},
};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::HashSet,
    fmt::Write as _,
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::broadcast::error::TryRecvError;

const STARTUP: &str = "Basic Sequence Startup.template.json";
const END: &str = "Basic Sequence End.template.json";
const TARGET: &str = "Basic Sequence Target.template.json";
const OWNER_CORPUS_SIZE: usize = 21;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example(file: &str) -> PathBuf {
    repo()
        .join("reference/nina/NINA/Sequencer/Examples")
        .join(file)
}

fn read_source(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    File::open(path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .take(u64::try_from(MAX_DOCUMENT_BYTES).unwrap() + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(
        bytes.len() <= MAX_DOCUMENT_BYTES,
        "{} exceeds 8 MiB",
        path.display()
    );
    bytes
}

fn source_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).unwrap()
}

fn invalid_nodes(node: &Node, registry: &Registry, errors: &mut Vec<String>) {
    if !node.enabled {
        return;
    }
    if registry
        .get(&node.kind)
        .is_none_or(|item| item.availability != Availability::Available)
    {
        errors.push(format!(
            "{} ({}) has no execution support",
            node.kind, node.id
        ));
    }
    if node.kind == "equipment.connectEquipment"
        && let Some(device) = node.params.get("deviceId")
        && !device.is_null()
        && !device.as_str().is_some_and(|id| id.starts_with("sim:"))
    {
        errors.push(format!("{} selects a non-simulator device", node.id));
    }
    node.items
        .iter()
        .chain(&node.conditions)
        .chain(&node.triggers)
        .for_each(|child| invalid_nodes(child, registry, errors));
}

async fn run_export(rig: &Rig, source: Value, timeout: Duration) -> Result<(), String> {
    let response = rig
        .request(Method::POST, "/sequences/import/nina", Some(source), None)
        .await;
    if response.status() != StatusCode::OK {
        return Err(http_error("import", response).await);
    }
    let imported: ImportResult = serde_json::from_value(decode(response, StatusCode::OK).await)
        .map_err(|error| error.to_string())?;
    let mut errors: Vec<_> = imported
        .report
        .iter()
        .filter(|entry| {
            entry.disposition == Disposition::Unknown
                && entry
                    .source_type
                    .as_deref()
                    .is_none_or(|kind| kind.starts_with("NINA.Sequencer."))
        })
        .map(|entry| {
            format!(
                "unrecognized native step at {}: {:?}",
                entry.source_path, entry.source_type
            )
        })
        .collect();
    let document: SequenceDoc =
        serde_json::from_value(imported.document).map_err(|error| error.to_string())?;
    invalid_nodes(&document.root, &Registry::default(), &mut errors);
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let loaded = rig
        .request(Method::POST, "/sequencer/load", Some(json!(document)), None)
        .await;
    if loaded.status() != StatusCode::OK {
        return Err(http_error("load", loaded).await);
    }
    let events = rig.core.bus().subscribe();
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    if started.status() != StatusCode::ACCEPTED {
        return Err(http_error("start", started).await);
    }
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await)
        .map_err(|error| error.to_string())?;
    wait_for_run(rig, job.id, timeout, events).await
}

async fn http_error(operation: &str, response: Response) -> String {
    let (parts, body) = response.into_parts();
    let detail = match body.collect().await {
        Ok(body) => String::from_utf8_lossy(&body.to_bytes()).into_owned(),
        Err(error) => error.to_string(),
    };
    format!("{operation} returned {}: {detail}", parts.status)
}

async fn wait_for_run(
    rig: &Rig,
    id: uuid::Uuid,
    timeout: Duration,
    mut events: ferrosky_core::bus::Subscription<Event>,
) -> Result<(), String> {
    let wait = rig.core.jobs().wait(id, timeout);
    let mut failure = None;
    tokio::pin!(wait);
    let completed = loop {
        tokio::select! {
            done = &mut wait => break done.ok_or("sequence job disappeared")?,
            event = events.recv() => remember_failure(event.map(|item| item.event).map_err(|error| error.to_string()), &mut failure),
        }
    };
    loop {
        match events.try_recv() {
            Ok(event) => remember_failure(Ok(event.event), &mut failure),
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            Err(error) => remember_failure(Err(error.to_string()), &mut failure),
        }
    }
    if !completed.state.is_finished() {
        let participants = rig
            .core
            .jobs()
            .list(Some(JobStateKind::Running), None)
            .into_iter()
            .filter(|job| job.id != id)
            .map(|job| {
                job.progress.message.map_or_else(
                    || job.kind.to_owned(),
                    |message| format!("{} ({message})", job.kind),
                )
            })
            .collect::<Vec<_>>();
        let _ = rig.core.jobs().cancel(id);
        let _ = rig.core.jobs().wait(id, Duration::from_secs(10)).await;
        let mut message = format!("sequence timed out after {timeout:?}");
        if !participants.is_empty() {
            let _ = write!(message, " with active jobs: {}", participants.join(", "));
        }
        if let Some(error) = failure {
            let _ = write!(message, "; {error}");
        }
        return Err(message);
    }
    if completed.state != JobStateKind::Succeeded {
        return Err(format!(
            "run ended {:?}: {:?}",
            completed.state, completed.outcome
        ));
    }
    if let Some(error) = failure {
        return Err(error);
    }
    let state: ferrosky_sequencer::runtime::State = serde_json::from_value(
        decode(
            rig.request(Method::GET, "/sequencer/state", None, None)
                .await,
            StatusCode::OK,
        )
        .await,
    )
    .map_err(|error| error.to_string())?;
    if state.status == RunStatus::Finished {
        Ok(())
    } else {
        Err(format!("run state ended {:?}", state.status))
    }
}

fn remember_failure(event: Result<Event, String>, failure: &mut Option<String>) {
    if failure.is_some() {
        return;
    }
    match event {
        Ok(Event::SequenceNode { id, state }) if state.status == NodeStatus::Failed => {
            *failure = Some(format!("node {id} failed: {:?}", state.error));
        }
        Err(error) => *failure = Some(format!("lost sequence acceptance events: {error}")),
        _ => {}
    }
}

async fn run_path(path: &Path, timeout: Duration) -> Result<(), String> {
    let source = source_json(&read_source(path));
    let rig = Rig::with_camera(
        true,
        std::sync::Arc::new(ferrosky_core::clock::SystemClock),
        // Match the optics of the default autofocus sweep to sample seeing across several pixels.
        json!({"width": 1024, "height": 768, "focalLengthMm": 800, "apertureMm": 110}),
    )
    .await;
    for kind in DeviceKind::ALL
        .into_iter()
        .filter(|kind| *kind != DeviceKind::Guider)
    {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.wait(job.id, JobStateKind::Succeeded).await;
    }
    let guider = rig
        .core
        .guider_job("guider.connect", |guider, cancel| async move {
            guider
                .connect(Some(GuiderSource::Simulator), cancel)
                .await?;
            Ok(Value::Null)
        })
        .unwrap();
    rig.wait(guider.id, JobStateKind::Succeeded).await;
    let result = run_export(&rig, source, timeout).await;
    shutdown(&rig.core, Duration::from_secs(3)).await;
    result
}

#[tokio::test]
async fn synthetic_nina_export_preserves_two_independent_targets() {
    let rig = Rig::new(true).await;
    let camera = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    rig.wait(camera.id, JobStateKind::Succeeded).await;
    let target = |name, hours| {
        json!({
            "$type": "NINA.Sequencer.Container.DeepSkyObjectContainer, NINA.Sequencer",
            "Target": {"TargetName":name, "InputCoordinates":{"RAHours":hours,"DecDegrees":30}},
            "Items": {"$values":[{
                "$type": "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, NINA.Sequencer",
                "ExposureTime": 0.1
            }]}
        })
    };
    let source = json!({
        "$type": "NINA.Sequencer.Container.SequenceRootContainer, NINA.Sequencer",
        "Items": {"$values":[
            {"$type": "NINA.Sequencer.Container.StartAreaContainer, NINA.Sequencer", "Items":[]},
            {"$type": "NINA.Sequencer.Container.TargetAreaContainer, NINA.Sequencer",
                "Items": [target("Fixture A", 5), target("Fixture B", 6)]},
            {"$type": "NINA.Sequencer.Container.EndAreaContainer, NINA.Sequencer", "Items":[]}
        ]}
    });
    run_export(&rig, source, Duration::from_secs(8))
        .await
        .unwrap();
    let images = decode(
        rig.request(Method::GET, "/images", None, None).await,
        StatusCode::OK,
    )
    .await;
    let mut names: Vec<_> = images["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|image| image["targetName"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Fixture A", "Fixture B"]);
    // The pictures know where their target is, not only its name.
    for image in images["items"].as_array().unwrap() {
        let id = image["id"].as_str().unwrap().parse().unwrap();
        let record = rig.core.imaging().record(id).unwrap();
        let at = record.meta.target.coordinates.unwrap();
        let hours = if image["targetName"] == "Fixture A" {
            5.0
        } else {
            6.0
        };
        assert!((at.ra.deg() - hours * 15.0).abs() < 1e-6);
        assert!((at.dec.deg() - 30.0).abs() < 1e-6);
    }
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn imported_legacy_switch_requires_explicit_simulator_binding() {
    let rig = Rig::new(true).await;
    let switch = rig.core.connect_job(DeviceKind::Switch, None).unwrap();
    rig.wait(switch.id, JobStateKind::Succeeded).await;
    let source = json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Items": [{
            "$type": "NINA.Sequencer.SequenceItem.Switch.SetSwitchValue, NINA.Sequencer",
            "SwitchIndex": 0,
            "Value": 0.0
        }]
    });
    let imported: ImportResult = serde_json::from_value(
        decode(
            rig.request(Method::POST, "/sequences/import/nina", Some(source), None)
                .await,
            StatusCode::OK,
        )
        .await,
    )
    .unwrap();
    let item = &imported.document["root"]["items"][0];
    let id = item["id"].as_str().unwrap();
    let path = format!("/sequencer/nodes/{id}");
    let loaded = rig
        .request(
            Method::POST,
            "/sequencer/load",
            Some(imported.document),
            None,
        )
        .await;
    assert_eq!(loaded.status(), StatusCode::OK);
    let unresolved = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let problem = decode(unresolved, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(
        problem["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("channel")
    );

    let patched = rig
        .request(
            Method::PATCH,
            &path,
            Some(json!({"params": {"channel": "power", "value": 0.0}})),
            Some(&loaded.headers()[axum::http::header::ETAG]),
        )
        .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let events = rig.core.bus().subscribe();
    let started = rig
        .request(Method::POST, "/sequencer/start", Some(json!({})), None)
        .await;
    let job: Job = serde_json::from_value(decode(started, StatusCode::ACCEPTED).await).unwrap();
    wait_for_run(&rig, job.id, Duration::from_secs(8), events)
        .await
        .unwrap();
    let state = decode(
        rig.request(Method::GET, "/devices/switch/state", None, None)
            .await,
        StatusCode::OK,
    )
    .await;
    let power = state["status"]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|channel| channel["id"] == "power")
        .unwrap();
    assert_eq!(power["value"], json!(0.0));
    shutdown(&rig.core, Duration::from_secs(3)).await;
}

#[tokio::test]
#[ignore = "requires N.I.N.A.'s bundled startup template in the local reference checkout"]
async fn upstream_startup_template_runs_unmodified() {
    run_path(&example(STARTUP), Duration::from_secs(45))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires N.I.N.A.'s bundled templates in the local reference checkout"]
async fn all_upstream_templates_run_unmodified() {
    let failures = run_exports([STARTUP, END, TARGET].map(example), timeout()).await;
    assert_eq!(failures, [] as [String; 0], "{}", failures.join("\n"));
}

#[tokio::test]
#[ignore = "requires FERROSKY_NINA_SAMPLE_DIR pointing to real local N.I.N.A. exports"]
async fn local_nina_exports_run_unmodified() {
    let root = PathBuf::from(
        std::env::var_os("FERROSKY_NINA_SAMPLE_DIR").expect("set FERROSKY_NINA_SAMPLE_DIR"),
    );
    let exports = corpus_exports(&root);
    let failures = run_exports(exports, timeout()).await;
    assert_eq!(failures, [] as [String; 0], "{}", failures.join("\n"));
}

fn corpus_exports(root: &Path) -> Vec<PathBuf> {
    let mut paths = local_exports(root, false);
    let templates = root.join("Templates");
    if templates
        .symlink_metadata()
        .is_ok_and(|entry| entry.file_type().is_dir())
    {
        paths.extend(local_exports(&templates, true));
    }
    paths.sort_unstable();
    let mut hashes = HashSet::new();
    let exports: Vec<_> = paths
        .into_iter()
        .filter(|path| {
            let bytes = read_source(path);
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
                return false;
            };
            if !is_sequence_export(&value) {
                return false;
            }
            value.sort_all_objects();
            hashes.insert(Sha256::digest(serde_json::to_vec(&value).unwrap()))
        })
        .collect();
    assert!(
        !exports.is_empty(),
        "no N.I.N.A. sequence or template exports found in {}",
        root.display()
    );
    eprintln!(
        "Found {} distinct N.I.N.A. sequence and template exports",
        exports.len()
    );
    exports
}

fn local_exports(directory: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut directories = vec![directory.to_path_buf()];
    let mut paths = Vec::new();
    while let Some(directory) = directories.pop() {
        let entries = std::fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("{}: {error}", directory.display()));
        for entry in entries {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            if recursive && kind.is_dir() {
                directories.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                && entry.metadata().is_ok_and(|metadata| {
                    usize::try_from(metadata.len()).is_ok_and(|length| length <= MAX_DOCUMENT_BYTES)
                })
            {
                paths.push(path);
            }
        }
    }
    paths
}

fn is_sequence_export(value: &Value) -> bool {
    let is_nina = |node: &Value| {
        node.get("$type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.starts_with("NINA.Sequencer."))
    };
    is_nina(value)
        || value
            .as_array()
            .or_else(|| value.get("$values").and_then(Value::as_array))
            .is_some_and(|nodes| nodes.iter().any(is_nina))
}

#[test]
fn owner_corpus_includes_nested_templates_and_deduplicates_exports() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let templates = root.join("Templates/Custom");
    let other = root.join("Other");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let original =
        r#"{"$type":"NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer","Name":"A"}"#;
    let copy =
        r#"{"Name": "A", "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer"}"#;
    let sequence = root.join("A.json");
    let template = templates.join("B.template.json");
    std::fs::write(&sequence, original).unwrap();
    std::fs::write(templates.join("A-copy.json"), copy).unwrap();
    std::fs::write(&template, original.replace("\"A\"", "\"B\"")).unwrap();
    std::fs::write(other.join("C.json"), original.replace("\"A\"", "\"C\"")).unwrap();
    std::fs::write(root.join("settings.json"), r#"{"Name":"Profile"}"#).unwrap();

    assert_eq!(corpus_exports(root), [sequence, template]);
}

fn timeout() -> Duration {
    let seconds = std::env::var("FERROSKY_NINA_ACCEPTANCE_TIMEOUT_S")
        .ok()
        .map_or(900, |value| {
            value.parse::<u64>().expect("positive timeout in seconds")
        });
    assert!(seconds > 0);
    Duration::from_secs(seconds)
}

#[tokio::test]
#[ignore = "M8 acceptance requires the upstream templates and the owner's local exports"]
async fn complete_nina_acceptance() {
    let directory = std::env::var_os("FERROSKY_NINA_ACCEPTANCE_CORPUS")
        .map_or_else(|| repo().join("testdata/nina-seq"), PathBuf::from);
    let mut corpus = corpus_exports(&directory);
    assert!(
        corpus.len() >= OWNER_CORPUS_SIZE,
        "M8 acceptance requires the full owner corpus of {OWNER_CORPUS_SIZE} distinct exports, found {}",
        corpus.len()
    );
    corpus.splice(0..0, [STARTUP, END, TARGET].map(example));
    let failures = run_exports(corpus, timeout()).await;
    assert_eq!(failures, [] as [String; 0], "{}", failures.join("\n"));
}

async fn run_exports(paths: impl IntoIterator<Item = PathBuf>, timeout: Duration) -> Vec<String> {
    let mut failures = Vec::new();
    for path in paths {
        match run_path(&path, timeout).await {
            Ok(()) => eprintln!("PASS {}", path.display()),
            Err(error) => {
                let failure = format!("{}: {error}", path.display());
                eprintln!("FAIL {failure}");
                failures.push(failure);
            }
        }
    }
    failures
}
