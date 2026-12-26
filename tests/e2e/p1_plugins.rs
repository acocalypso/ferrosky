// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The example plugin (`examples/plugin-hello`) in a real daemon with simulated devices: install,
//! settings, panel, a step in a sequence, a frame stream, a crash, and its life from a local catalogue.

use ferrosky_client::{Client, ClientConfig, PluginUpload, StreamItem};
use ferrosky_plugin_meta::{PluginManifest, current_target, file_sha256};
use ferrosky_proto::{
    DeviceKindDto, Job, JobListQuery, JobState, PluginInstallRequest, PluginRunState,
    PluginTrustDto, PluginUpdateRequest, PromptAnswer,
};
use ferrosky_sequencer::runtime::RunStatus;
use ferrosky_sequencer::{Node, SequenceDoc};
use ferrosky_testkit::daemon::{self, SpawnOptions};
use futures::StreamExt as _;
use reqwest::Method;
use serde_json::{Value, json};
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);
/// The version in `plugin.toml` of the example.
const VERSION: &str = "0.1.0";
const HELLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plugin-hello");

/// The program from `FERROSKY_PLUGIN_HELLO_BIN`, or built like the daemon.
async fn program() -> PathBuf {
    if let Some(path) = std::env::var_os("FERROSKY_PLUGIN_HELLO_BIN") {
        return path.into();
    }
    let output = ferrosky_testkit::daemon::cargo()
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["build", "-p", "ferrosky-example-plugin-hello", "--locked"])
        .arg("--message-format=json-render-diagnostics")
        .output()
        .await
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["target"]["name"] == "plugin-hello")
        .find_map(|event| event["executable"].as_str().map(PathBuf::from))
        .expect("Cargo reports the program")
}

fn keys() -> minisign::KeyPair {
    minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
}

fn sign(keys: &minisign::KeyPair, data: &[u8]) -> String {
    minisign::sign(Some(&keys.pk), &keys.sk, Cursor::new(data), None, None)
        .unwrap()
        .into_string()
}

/// The example plugin as a package. Only a package of [`VERSION`] can run: the program knows its own.
fn package(program: &Path, version: &str, keys: &minisign::KeyPair) -> PluginUpload {
    let manifest = std::fs::read_to_string(format!("{HELLO}/plugin.toml"))
        .unwrap()
        .replace(
            &format!("version = \"{VERSION}\""),
            &format!("version = \"{version}\""),
        );
    let parsed = PluginManifest::parse(&manifest).unwrap();
    let entry = parsed.entry[current_target()].clone();
    let mut archive = tar::Builder::new(Vec::new());
    for (name, data, mode) in [
        ("plugin.toml", manifest.into_bytes(), 0o644),
        ("LICENSE", b"MPL-2.0".to_vec(), 0o644),
        (entry.as_str(), std::fs::read(program).unwrap(), 0o755),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_entry_type(tar::EntryType::Regular);
        archive
            .append_data(&mut header, name, data.as_slice())
            .unwrap();
    }
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    packed.write_all(&archive.into_inner().unwrap()).unwrap();
    let archive = packed.finish().unwrap();
    PluginUpload {
        file_name: "hello.tar.gz".into(),
        signature: sign(keys, &archive),
        archive: archive.into(),
        public_key: Some(keys.pk.to_base64()),
        enable: true,
    }
}

async fn ended(client: &Client, job: Job) -> Job {
    let kind = job.kind.clone();
    let Ok(job) = client.wait_job(job.id, WAIT).await else {
        let log = client.plugin_logs("hello", None).await;
        panic!(
            "{kind} takes too long: {:?}\n{log:?}",
            client.job(job.id).await
        );
    };
    job
}

async fn finished(client: &Client, job: Job) {
    let job = ended(client, job).await;
    assert_eq!(
        job.state,
        JobState::Succeeded,
        "{}: {:?}",
        job.kind,
        job.error
    );
}

/// The job fails with this reason.
async fn refused(client: &Client, job: Job, reason: &str) {
    let job = ended(client, job).await;
    assert_eq!(job.state, JobState::Failed, "{}", job.kind);
    assert_eq!(job.error.unwrap().reason.as_deref(), Some(reason));
}

async fn running(client: &Client) -> ferrosky_proto::PluginDto {
    let up = async {
        loop {
            let plugin = client.plugin("hello").await.unwrap();
            if plugin.state.state == PluginRunState::Running {
                return plugin;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(WAIT, up)
        .await
        .expect("the plugin runs")
}

/// A daemon with simulated devices; `config` is added to its configuration.
async fn start(dir: &Path, instance: &str, config: &str) -> (daemon::Daemon, Client) {
    start_with(dir, instance, config, SpawnOptions::default()).await
}

async fn start_with(
    dir: &Path,
    instance: &str,
    config: &str,
    options: SpawnOptions,
) -> (daemon::Daemon, Client) {
    let claims = json!(dir.join("claims"));
    // The plugin calls the API at the configured port, so it has to be a real one.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let options = SpawnOptions {
        port: Some(port),
        deployment: Some(format!(
            "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n{config}"
        )),
        ..options
    };
    let daemon = daemon::spawn(daemon::binary().await.unwrap(), dir, instance, options)
        .await
        .unwrap();
    let client = Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap();
    (daemon, client)
}

/// A sequence with one step that waits for so many stars.
fn wait_for_stars(stars: u32) -> SequenceDoc {
    let mut step = Node::new("plugin.hello.wait-for-stars");
    step.params = serde_json::from_value(json!({ "stars": stars, "timeoutMin": 1 })).unwrap();
    let mut root = Node::new("container.sequential");
    root.items.push(step);
    SequenceDoc::new(root)
}

async fn state(client: &Client) -> Value {
    let answer = client.plugin_api(Method::GET, "hello", "state", None).await;
    serde_json::from_slice(&answer.unwrap().body).unwrap()
}

#[tokio::test]
async fn the_example_plugin_works_in_a_real_daemon() {
    let program = program().await;
    let temp = tempfile::tempdir().unwrap();
    let (daemon, client) = start(temp.path(), "p1plugins", "").await;

    // Without a catalogue only the signature tells that a file was changed.
    let good = package(&program, VERSION, &keys());
    let mut changed = good.archive.to_vec();
    *changed.last_mut().unwrap() ^= 1;
    let changed = PluginUpload {
        archive: changed.into(),
        ..good.clone()
    };
    let job = client.upload_plugin(&changed, true).await.unwrap();
    refused(&client, job, "plugin-signature-invalid").await;

    let job = client.upload_plugin(&good, true).await.unwrap();
    finished(&client, job).await;
    running(&client).await;
    // The program runs first and names its panels a moment later.
    let panels = async {
        while client.plugin_ui("hello").await.unwrap().panels.len() != 1 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(WAIT, panels).await.expect("one panel");
    assert_eq!(
        state(&client).await,
        json!({ "stars": 0, "measuring": false })
    );

    let job = client
        .connect(DeviceKindDto::Camera, Some("sim:camera"))
        .await
        .unwrap();
    finished(&client, job).await;

    // The small simulated sensor needs a long exposure to see stars.
    let profile = client.active_profile().await.unwrap().id;
    let patch = json!({ "plugins": { "hello": { "exposureS": 5.0 } } });
    client
        .patch_profile_settings(profile, &patch)
        .await
        .unwrap();

    // The step takes frames through the API until it sees a star.
    client
        .sequencer_load(&wait_for_stars(1), None)
        .await
        .unwrap();
    let run = client.sequencer_start(false, None).await.unwrap();
    finished(&client, run).await;
    let sequencer = client.sequencer_state().await.unwrap();
    assert_eq!(sequencer.status, RunStatus::Finished);
    assert!(state(&client).await["stars"].as_u64().unwrap() > 0);

    // The program dies in the middle of a step: the step fails, everything else goes on.
    client
        .sequencer_load(&wait_for_stars(1000), None)
        .await
        .unwrap();
    let run = client.sequencer_start(false, None).await.unwrap();
    exposing(&client, true).await;
    kill(client.plugin("hello").await.unwrap().state.pid.unwrap()).await;
    let run = ended(&client, run).await;
    let sequencer = client.sequencer_state().await.unwrap();
    assert_eq!(run.state, JobState::Failed);
    assert_eq!(sequencer.status, RunStatus::Failed);
    let error = sequencer.error.unwrap();
    assert!(error.contains("Hello: the plugin stopped"), "{error}");
    let plugin = running(&client).await;
    assert_eq!(plugin.state.crashes, 1, "it starts again");
    // The exposure it had started ends by itself.
    exposing(&client, false).await;

    // The button of the panel streams frames and reports the speed as events.
    let mut events = client.events(&["plugin.hello.speed"], None).await.unwrap();
    let start = || client.plugin_api(Method::POST, "hello", "speed", None);
    assert_eq!(start().await.unwrap().status, 204);
    let speed = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(Ok(StreamItem::Event(event))) = events.next().await {
                return event.data;
            }
        }
    })
    .await
    .expect("the plugin reports its speed");
    println!("frame stream: {speed}");
    assert!(speed["fps"].as_f64().unwrap() > 10.0, "{speed}");

    // The plugin gives the camera back when it stops.
    client.stop_plugin("hello").await.unwrap();
    let job = client
        .capture(
            &serde_json::from_value(json!({ "exposureS": 0.01, "save": false })).unwrap(),
            None,
        )
        .await
        .unwrap();
    finished(&client, job).await;
    daemon.shutdown().await.unwrap();
}

/// How fast frames reach a plugin: the whole way from the simulated camera through the daemon and
/// the shared memory. Run it alone, with a release build, on an idle computer.
#[tokio::test]
#[ignore = "a measurement; needs a release build and an idle computer"]
async fn frame_stream_speed() {
    let program = program().await;
    let temp = tempfile::tempdir().unwrap();
    let options = SpawnOptions {
        sim_sensor: (4096, 2160),
        ..SpawnOptions::default()
    };
    let (daemon, client) = start_with(temp.path(), "p1speed", "", options).await;
    let good = package(&program, VERSION, &keys());
    let job = client.upload_plugin(&good, true).await.unwrap();
    finished(&client, job).await;
    running(&client).await;
    let job = client
        .connect(DeviceKindDto::Camera, Some("sim:camera"))
        .await
        .unwrap();
    finished(&client, job).await;
    let mut events = client.events(&["plugin.hello.speed"], None).await.unwrap();
    for (width, height, exposure_s, target) in [
        (640, 480, 0.004, 200.0),
        (4096, 2160, 0.025, 30.0),
        (4096, 2160, 0.01, 30.0),
    ] {
        while state(&client).await["measuring"] == true {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let wanted = json!({ "exposureS": exposure_s, "region": [0, 0, width, height] });
        let body = serde_json::to_vec(&wanted).unwrap().into();
        let answer = client
            .plugin_api(
                Method::POST,
                "hello",
                "speed",
                Some(("application/json", body)),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, 204);
        // The first seconds include the start of the camera.
        let mut seconds = Vec::new();
        while seconds.len() < 8 {
            let Ok(item) = tokio::time::timeout(Duration::from_secs(15), events.next()).await
            else {
                let state = client.plugin("hello").await.unwrap().health;
                let jobs = client.jobs(&JobListQuery::default()).await.unwrap().items;
                panic!("no speed after {seconds:?}: {state:?}, {jobs:#?}");
            };
            if let Some(Ok(StreamItem::Event(event))) = item {
                seconds.push(event.data);
            }
        }
        let steady = &seconds[3..];
        let fps = steady
            .iter()
            .map(|s| s["fps"].as_f64().unwrap())
            .sum::<f64>()
            / f64::from(u32::try_from(steady.len()).unwrap());
        let dropped = |s: &Value| s["dropped"].as_u64().unwrap();
        println!(
            "{width}x{height}: {fps:.1} fps of {:.0}, {} dropped in {} s",
            1.0 / exposure_s,
            dropped(&seconds[7]) - dropped(&seconds[3]),
            steady.len() - 1,
        );
        assert!(fps >= target, "{width}x{height}: {fps:.1} fps");
    }
    daemon.shutdown().await.unwrap();
}

/// Wait until a frame is taken, or none any more.
async fn exposing(client: &Client, wanted: bool) {
    let query = JobListQuery {
        state: Some(JobState::Running),
        ..JobListQuery::default()
    };
    let change = async {
        loop {
            let jobs = client.jobs(&query).await.unwrap().items;
            if jobs.iter().any(|job| job.kind.contains("capture")) == wanted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(WAIT, change).await.expect("exposures");
}

async fn kill(pid: u32) {
    let pid = pid.to_string();
    let (program, args) = if cfg!(windows) {
        ("taskkill", vec!["/F", "/PID", pid.as_str()])
    } else {
        ("kill", vec!["-9", pid.as_str()])
    };
    let output = tokio::process::Command::new(program).args(args).output();
    assert!(output.await.unwrap().status.success());
}

/// A catalogue in a folder, served like a web page.
struct Catalogue {
    dir: tempfile::TempDir,
    url: String,
    keys: minisign::KeyPair,
}

impl Catalogue {
    async fn serve() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_owned();
        let file = move |axum::extract::Path(name): axum::extract::Path<String>| async move {
            std::fs::read(folder.join(name)).map_err(|_| axum::http::StatusCode::NOT_FOUND)
        };
        let app = axum::Router::new().route("/{name}", axum::routing::get(file));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self {
            dir,
            url,
            keys: keys(),
        }
    }

    /// Put the packages of these versions into the catalogue.
    fn publish(&self, day: u32, author: &minisign::KeyPair, packages: &[(&str, &PluginUpload)]) {
        let releases: Vec<_> = packages
            .iter()
            .map(|(version, package)| {
                let path = self.dir.path().join(format!("hello-{version}.tar.gz"));
                std::fs::write(&path, &package.archive).unwrap();
                let signature = format!("hello-{version}.tar.gz.minisig");
                std::fs::write(self.dir.path().join(signature), &package.signature).unwrap();
                json!({ "version": version, "ferrosky": ">=0.2", "protocol": 1, "assets": [{
                    "target": current_target(), "url": format!("{}/hello-{version}.tar.gz", self.url),
                    "sha256": file_sha256(&path).unwrap(), "size": package.archive.len(),
                }] })
            })
            .collect();
        let index = json!({
            "schema": 1, "generatedAt": format!("2026-12-{day}T12:00:00Z"),
            "entries": [{
                "id": "hello", "repository": "https://github.com/acocalypso/ferrosky",
                "owner": "acocalypso", "description": "The example", "categories": [],
                "license": "MPL-2.0", "publicKey": author.pk.to_base64(), "official": false,
                "releases": releases,
            }],
        })
        .to_string();
        std::fs::write(self.dir.path().join("index.json"), &index).unwrap();
        let signature = sign(&self.keys, index.as_bytes());
        std::fs::write(self.dir.path().join("index.json.minisig"), signature).unwrap();
    }
}

#[tokio::test]
async fn a_plugin_from_a_catalogue_is_installed_updated_and_removed() {
    const OLD: &str = "0.0.9";
    let program = program().await;
    let author = keys();
    let (old, new) = (
        package(&program, OLD, &author),
        package(&program, VERSION, &author),
    );
    let catalogue = Catalogue::serve().await;
    catalogue.publish(20, &author, &[(OLD, &old)]);
    let config = format!(
        "[plugins]\ncatalogUrl=\"{}/index.json\"\ncatalogKey=\"{}\"\n",
        catalogue.url,
        catalogue.keys.pk.to_base64()
    );
    let temp = tempfile::tempdir().unwrap();
    let (daemon, client) = start(temp.path(), "p1catalogue", &config).await;
    assert!(!client.plugin_catalog(false).await.unwrap().cached);
    assert!(client.plugin_catalog(true).await.unwrap().verified);

    // A changed package does not pass, neither from the catalogue nor from a file.
    let served = catalogue.dir.path().join(format!("hello-{OLD}.tar.gz"));
    let mut changed = old.archive.to_vec();
    *changed.last_mut().unwrap() ^= 1;
    std::fs::write(&served, &changed).unwrap();
    let request = PluginInstallRequest {
        id: "hello".into(),
        version: None,
        enable: Some(false),
    };
    let job = client.install_plugin(&request, true).await.unwrap();
    refused(&client, job, "plugin-hash-mismatch").await;
    let upload = PluginUpload {
        archive: changed.into(),
        ..old.clone()
    };
    let job = client.upload_plugin(&upload, true).await;
    refused(&client, job.unwrap(), "plugin-hash-mismatch").await;
    assert_eq!(client.list_plugins().await.unwrap().items.len(), 0);

    // The user answers the question for the permissions.
    std::fs::write(&served, &old.archive).unwrap();
    let job = client.install_plugin(&request, false).await.unwrap();
    let question = async {
        loop {
            if let Some(prompt) = client.prompts().await.unwrap().into_iter().next() {
                return prompt;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let prompt = tokio::time::timeout(WAIT, question).await.unwrap();
    let asked = prompt.plugin.unwrap();
    assert_eq!((asked.id.as_str(), asked.version.as_str()), ("hello", OLD));
    assert_eq!(asked.trust, PluginTrustDto::Catalog);
    assert!(asked.permissions.frame_stream);
    client
        .answer_prompt(prompt.id, &PromptAnswer { option: 0 })
        .await
        .unwrap();
    finished(&client, job).await;

    // Update, back to the version before, update again.
    catalogue.publish(21, &author, &[(OLD, &old), (VERSION, &new)]);
    client.plugin_catalog(true).await.unwrap();
    let newest = PluginUpdateRequest::default();
    let update = || client.update_plugin("hello", &newest, true);
    finished(&client, update().await.unwrap()).await;
    let plugin = client.plugin("hello").await.unwrap();
    assert_eq!(plugin.version, VERSION);
    assert_eq!(plugin.previous_version.as_deref(), Some(OLD));
    finished(&client, client.rollback_plugin("hello").await.unwrap()).await;
    assert_eq!(client.plugin("hello").await.unwrap().version, OLD);
    finished(&client, update().await.unwrap()).await;

    client.enable_plugin("hello").await.unwrap();
    assert_eq!(running(&client).await.version, VERSION);
    assert_eq!(state(&client).await["stars"], 0);
    finished(&client, client.remove_plugin("hello").await.unwrap()).await;
    assert_eq!(client.list_plugins().await.unwrap().items.len(), 0);
    daemon.shutdown().await.unwrap();
}
