// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin host tests (P1 T164, T165, T167) with the fake plugin from
//! `examples/fake_plugin.rs`, packed into signed archives in each test.
//!
//! The fake plugin binary comes from `FERROSKY_FAKE_PLUGIN_BIN`, or is built once per test run
//! with `cargo build --example fake_plugin` (the target directory follows `CARGO_TARGET_DIR`).

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ferrosky_app::jobs::{JobManager, JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::plugins::{
    Approval, CatalogSource, InstallRequest, InstallSource, PluginError, PluginEvent, PluginHost,
    PluginHostDeps, PluginHostOptions, ProxyCall, TrustLevel,
};
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::SystemClock;
use ferrosky_plugin_meta::current_target;
use ferrosky_proto::plugin::{PluginRunState, PluginStateEvent};
use parking_lot::Mutex;

const ID: &str = "fake-plugin";
/// Upper bound for any wait; generous for slow hosts, never reached when things work.
const WAIT: Duration = Duration::from_secs(30);

fn fake_plugin_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Some(p) = std::env::var_os("FERROSKY_FAKE_PLUGIN_BIN") {
            return PathBuf::from(p);
        }
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = std::process::Command::new(cargo)
            // The workspace root: a relative CARGO_TARGET_DIR would otherwise create a second
            // build directory under `crates/app`.
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args([
                "build",
                "-p",
                "ferrosky-app",
                "--example",
                "fake_plugin",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(std::process::Stdio::inherit())
            .output()
            .expect("cargo build --example fake_plugin");
        assert!(out.status.success(), "building the fake plugin failed");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["reason"] == "compiler-artifact" && v["target"]["name"] == "fake_plugin")
            .find_map(|v| v["executable"].as_str().map(PathBuf::from))
            .expect("fake plugin executable in cargo output")
    })
}

fn fake_plugin_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| std::fs::read(fake_plugin_bin()).expect("read fake plugin"))
}

fn entry_name() -> &'static str {
    if cfg!(windows) {
        "bin/fake-plugin.exe"
    } else {
        "bin/fake-plugin"
    }
}

fn manifest(version: &str, protocol: u32) -> String {
    format!(
        r#"id = "{ID}"
name = "Fake Plugin"
version = "{version}"
license = "MPL-2.0"
authors = ["Ferrosky tests"]
repository = "https://example.org/fake-plugin"
ferrosky = ">=0.1"
protocol = {protocol}
scope = "control"

[entry]
{target} = "{entry}"

[permissions]
devices = ["camera"]
frameStream = true
"#,
        target = current_target(),
        entry = entry_name(),
    )
}

struct Keys {
    pair: minisign::KeyPair,
    public: String,
}

fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .expect("keys");
        Keys {
            public: pair.pk.to_base64(),
            pair,
        }
    })
}

/// Build and sign `<dir>/<name>` holding the fake plugin with the given mode file.
fn build_archive(dir: &Path, name: &str, version: &str, mode: &str) -> PathBuf {
    signed_archive(dir, name, version, mode, &keys().pair)
}

fn signed_archive(
    dir: &Path,
    name: &str,
    version: &str,
    mode: &str,
    pair: &minisign::KeyPair,
) -> PathBuf {
    let mut b = tar::Builder::new(Vec::new());
    let mut add = |path: &str, data: &[u8], mode: u32| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_entry_type(tar::EntryType::Regular);
        b.append_data(&mut h, path, data).expect("append");
    };
    add("plugin.toml", manifest(version, 1).as_bytes(), 0o644);
    add("LICENSE", b"MPL-2.0", 0o644);
    add(
        "mode",
        format!("version={version}\n{mode}\n").as_bytes(),
        0o644,
    );
    add(entry_name(), fake_plugin_bytes(), 0o755);
    let tar_bytes = b.into_inner().expect("tar");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&tar_bytes).expect("gz");
    let bytes = gz.finish().expect("gz");
    let path = dir.join(name);
    std::fs::write(&path, &bytes).expect("archive");
    let sig = minisign::sign(Some(&pair.pk), &pair.sk, Cursor::new(&bytes), None, None)
        .expect("sign")
        .into_string();
    std::fs::write(dir.join(format!("{name}.minisig")), sig).expect("sig");
    path
}

struct Fixture {
    dir: tempfile::TempDir,
    host: PluginHost,
    jobs: JobManager,
    events: Arc<Mutex<Vec<PluginEvent>>>,
}

fn options() -> PluginHostOptions {
    PluginHostOptions {
        restart_delays: [
            Duration::from_millis(50),
            Duration::from_millis(100),
            Duration::from_millis(150),
        ],
        stop_grace: Duration::from_millis(1500),
        heartbeat: Duration::from_secs(2),
        hello_timeout: Duration::from_secs(20),
        request_timeout: Duration::from_secs(10),
        log_max_bytes: 64 * 1024,
        ..PluginHostOptions::default()
    }
}

fn fixture(options: PluginHostOptions) -> Fixture {
    fixture_with(options, None)
}

fn fixture_with(options: PluginHostOptions, catalog: Option<CatalogSource>) -> Fixture {
    // Make sure the binary exists before the clock starts.
    let _ = fake_plugin_bytes();
    let dir = tempfile::tempdir().expect("tmp");
    let jobs = JobManager::new(
        Emitter::noop(),
        Arc::new(SystemClock),
        Duration::from_secs(3600),
        100,
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let host = PluginHost::new(PluginHostDeps {
        data_dir: dir.path().join("data"),
        logs_dir: dir.path().join("logs"),
        runtime_dir: dir.path().join("run"),
        instance: format!("t{}", uuid::Uuid::new_v4().simple()),
        api_url: "http://127.0.0.1:1".into(),
        certificate: None,
        events: Emitter::from_fn(move |e| sink.lock().push(e)),
        jobs: jobs.clone(),
        http: reqwest::Client::new(),
        catalog,
        options,
    });
    Fixture {
        dir,
        host,
        jobs,
        events,
    }
}

impl Fixture {
    /// Another daemon over the same data.
    fn second_host(&self, catalog: Option<CatalogSource>) -> PluginHost {
        PluginHost::new(PluginHostDeps {
            data_dir: self.dir.path().join("data"),
            logs_dir: self.dir.path().join("logs"),
            runtime_dir: self.dir.path().join("run2"),
            instance: format!("t{}", uuid::Uuid::new_v4().simple()),
            api_url: "http://127.0.0.1:1".into(),
            certificate: None,
            events: Emitter::noop(),
            jobs: self.jobs.clone(),
            http: reqwest::Client::new(),
            catalog,
            options: options(),
        })
    }

    fn archive(&self, name: &str, version: &str, mode: &str) -> PathBuf {
        build_archive(self.dir.path(), name, version, mode)
    }

    async fn finish(&self, snap: JobSnapshot) -> JobSnapshot {
        self.jobs.wait(snap.id, WAIT).await.expect("job exists")
    }

    async fn install(&self, version: &str, mode: &str, enable: bool) -> JobSnapshot {
        let path = self.archive(&format!("p-{version}.tar.gz"), version, mode);
        let snap = self
            .host
            .install(InstallRequest {
                source: InstallSource::Archive {
                    path,
                    public_key: Some(keys().public.clone()),
                },
                approval: Approval::AcceptAll,
                enable,
            })
            .await
            .expect("install job");
        self.finish(snap).await
    }

    async fn wait_state(&self, f: impl Fn(&PluginStateEvent) -> bool) -> PluginStateEvent {
        let mut rx = self.host.subscribe(ID).expect("installed");
        let r = tokio::time::timeout(WAIT, rx.wait_for(|s| f(s)))
            .await
            .expect("state reached in time")
            .expect("supervisor alive");
        r.clone()
    }

    async fn wait_running(&self, version: &str) {
        self.wait_state(|s| {
            s.state == PluginRunState::Running && s.version.as_deref() == Some(version)
        })
        .await;
    }
}

fn succeeded(s: &JobSnapshot) {
    assert_eq!(s.state, JobStateKind::Succeeded, "{:?}", s.outcome);
}

fn reason(s: &JobSnapshot) -> Option<String> {
    match &s.outcome {
        Some(JobOutcome::Failed { extra, .. }) => extra
            .get("reason")
            .and_then(|r| r.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_start_proxy_logs_and_stop() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal", true).await);
    f.wait_running("1.0.0").await;
    let info = f.host.get(ID).expect("info");
    assert!(info.enabled);
    assert_eq!(info.trust, TrustLevel::Unlisted);
    assert_eq!(info.granted.devices, vec!["camera".to_owned()]);
    assert!(f.dir.path().join("data/plugin-data").join(ID).is_dir());

    let reply = f
        .host
        .proxy_request(
            ID,
            ProxyCall {
                method: "POST".into(),
                path: "/echo".into(),
                query: Some("a=1".into()),
                body: b"hello".to_vec(),
                ..ProxyCall::default()
            },
        )
        .await
        .expect("proxied");
    assert_eq!(reply.status, 200);
    let v: serde_json::Value = serde_json::from_slice(&reply.body).expect("json");
    assert_eq!(v["path"], "/echo");
    assert_eq!(v["query"], "a=1");
    assert_eq!(v["body"], "aGVsbG8=");
    assert_eq!(v["version"], "1.0.0");
    // The plugin registered and sent a heartbeat by now (it answers in order).
    let info = f.host.get(ID).expect("info");
    assert_eq!(
        info.registered.expect("registered").routes,
        vec!["/echo".to_owned()]
    );

    // A plugin event goes onto the bus as `plugin.<id>.<name>`.
    f.host
        .proxy_request(
            ID,
            ProxyCall {
                method: "GET".into(),
                path: "/event".into(),
                ..ProxyCall::default()
            },
        )
        .await
        .expect("event route");

    f.host.stop(ID).await.expect("stop");
    assert_eq!(
        f.host.get(ID).expect("info").state.state,
        PluginRunState::Stopped
    );
    // The log is written beside the plugin, so its last line can be a moment late.
    let lines = tokio::time::timeout(WAIT, async {
        loop {
            let lines = f.host.logs(ID, 100).await.expect("logs");
            if lines.iter().any(|l| l.contains("shutting down")) {
                break lines;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the whole log");
    assert!(
        lines.iter().any(|l| l.contains("fake plugin started")),
        "{lines:?}"
    );
    {
        let events = f.events.lock();
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::State(s) if s.state == PluginRunState::Running
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            PluginEvent::Custom { plugin, name, .. } if plugin == ID && name == "ping"
        )));
        assert!(events.iter().any(|e| matches!(e, PluginEvent::Log(_))));
    }
    let state =
        std::fs::read_to_string(f.dir.path().join("data/plugins/state.toml")).expect("state.toml");
    assert!(state.contains("enabled = true"), "{state}");
    assert_eq!(
        std::fs::read_to_string(f.dir.path().join("data/plugins").join(ID).join("current"))
            .expect("current")
            .trim(),
        "1.0.0"
    );

    // A second host over the same data starts the enabled plugin by itself.
    let g = f.second_host(None);
    g.start_enabled().await.expect("start enabled");
    let mut rx = g.subscribe(ID).expect("installed");
    tokio::time::timeout(WAIT, rx.wait_for(|s| s.state == PluginRunState::Running))
        .await
        .expect("restarted with the daemon")
        .expect("alive");
    g.stop_all(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crash_restart_budget_ends_failed() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=crash", true).await);
    let s = f.wait_state(|s| s.state == PluginRunState::Failed).await;
    assert_eq!(s.crashes, 3);
    assert!(
        s.error.as_deref().is_some_and(|e| e.contains("exited")),
        "{s:?}"
    );
    let restarts: Vec<u64> = f
        .events
        .lock()
        .iter()
        .filter_map(|e| match e {
            PluginEvent::State(s) => s.restart_in_ms,
            _ => None,
        })
        .collect();
    assert_eq!(restarts, vec![50, 100], "restart delays");
    // A manual start resets the budget.
    f.host.start(ID).await.expect("start");
    f.wait_state(|s| s.state == PluginRunState::Failed && s.crashes == 3)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_kills_a_plugin_that_ignores_shutdown() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=ignore-shutdown", true).await);
    f.wait_running("1.0.0").await;
    let t = Instant::now();
    f.host.stop(ID).await.expect("stop");
    let took = t.elapsed();
    assert!(
        took >= Duration::from_millis(1400),
        "waited the grace: {took:?}"
    );
    assert!(took < Duration::from_secs(5), "killed in time: {took:?}");
    let s = f.host.get(ID).expect("info").state;
    assert_eq!(s.state, PluginRunState::Stopped);
    assert_eq!(s.pid, None);
    let lines = f.host.logs(ID, 50).await.expect("logs");
    assert!(
        lines.iter().any(|l| l.contains("ignoring shutdown")),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missed_heartbeats_restart_the_plugin() {
    let f = fixture(PluginHostOptions {
        heartbeat: Duration::from_millis(300),
        ..options()
    });
    succeeded(&f.install("1.0.0", "mode=silent", true).await);
    let s = f
        .wait_state(|s| s.error.as_deref().is_some_and(|e| e.contains("heartbeats")))
        .await;
    assert!(s.crashes >= 1);
    f.host.stop(ID).await.expect("stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protocol_mismatch_is_refused() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=bad-protocol", true).await);
    let s = f.wait_state(|s| s.state == PluginRunState::Failed).await;
    assert_eq!(s.crashes, 0, "a refusal is not retried");
    assert!(
        s.error.as_deref().is_some_and(|e| e.contains("protocol")),
        "{s:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_rollback_and_remove() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal", true).await);
    f.wait_running("1.0.0").await;

    let path = f.archive("p-1.1.0.tar.gz", "1.1.0", "mode=normal");
    let snap = f
        .host
        .update(
            ID,
            InstallSource::Archive {
                path,
                public_key: Some(keys().public.clone()),
            },
            Approval::AcceptAll,
        )
        .await
        .expect("update job");
    succeeded(&f.finish(snap).await);
    f.wait_running("1.1.0").await;
    let info = f.host.get(ID).expect("info");
    assert_eq!(info.version, "1.1.0");
    assert_eq!(info.previous_version.as_deref(), Some("1.0.0"));
    let echo = |host: PluginHost| async move {
        let r = host
            .proxy_request(
                ID,
                ProxyCall {
                    method: "GET".into(),
                    path: "/echo".into(),
                    ..ProxyCall::default()
                },
            )
            .await
            .expect("proxied");
        serde_json::from_slice::<serde_json::Value>(&r.body).expect("json")["version"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(echo(f.host.clone()).await, "1.1.0");

    succeeded(&f.finish(f.host.rollback(ID).expect("rollback")).await);
    f.wait_running("1.0.0").await;
    let info = f.host.get(ID).expect("info");
    assert_eq!(info.version, "1.0.0");
    assert_eq!(info.previous_version.as_deref(), Some("1.1.0"));
    assert_eq!(echo(f.host.clone()).await, "1.0.0");

    succeeded(&f.finish(f.host.remove(ID).expect("remove")).await);
    assert!(f.host.list().is_empty());
    assert!(!f.dir.path().join("data/plugins").join(ID).exists());
    assert!(matches!(
        f.host.start(ID).await,
        Err(PluginError::Unknown(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_needs_the_key_of_the_installed_plugin() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal", false).await);
    let update = async |path: PathBuf, public_key: Option<String>| {
        let source = InstallSource::Archive { path, public_key };
        let snap = f.host.update(ID, source, Approval::AcceptAll).await;
        f.finish(snap.expect("job")).await
    };
    let version = || f.host.get(ID).expect("info").version;

    // Somebody else signs a package with the same id and offers their own key.
    let other = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .expect("keys");
    let foreign = signed_archive(f.dir.path(), "f.tar.gz", "1.1.0", "mode=normal", &other);
    for key in [
        Some(other.pk.to_base64()),
        None,
        Some(keys().public.clone()),
    ] {
        let snap = update(foreign.clone(), key).await;
        assert_eq!(snap.state, JobStateKind::Failed);
        assert_eq!(reason(&snap).as_deref(), Some("plugin-signature-invalid"));
        assert_eq!(version(), "1.0.0");
    }

    // The author's next package needs no key: the daemon remembers it. A key file works too.
    let own = |version: &str| f.archive(&format!("{version}.tar.gz"), version, "mode=normal");
    succeeded(&update(own("1.1.0"), None).await);
    let file = format!("untrusted comment: the author\n{}\n", keys().public);
    succeeded(&update(own("1.2.0"), Some(file)).await);
    assert_eq!(version(), "1.2.0");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_use_and_busy_are_refused() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal", false).await);
    let guard = f.host.mark_in_use(ID);
    assert!(f.host.get(ID).expect("info").in_use);
    let path = f.archive("p-1.1.0.tar.gz", "1.1.0", "mode=normal");
    let source = InstallSource::Archive {
        path,
        public_key: Some(keys().public.clone()),
    };
    let e = f
        .host
        .update(ID, source.clone(), Approval::AcceptAll)
        .await
        .expect_err("in use");
    assert!(matches!(e, PluginError::InUse(_)));
    assert_eq!(e.reason(), Some("plugin-in-use"));
    assert!(matches!(f.host.remove(ID), Err(PluginError::InUse(_))));
    assert!(matches!(f.host.stop(ID).await, Err(PluginError::InUse(_))));
    assert!(matches!(
        f.host.disable(ID).await,
        Err(PluginError::InUse(_))
    ));
    drop(guard);

    // An update waiting for approval keeps the plugin busy.
    let snap = f
        .host
        .update(
            ID,
            source,
            Approval::Ask(Arc::new(|_| Box::pin(futures::future::pending()))),
        )
        .await
        .expect("update job");
    let e = f.host.remove(ID).expect_err("busy");
    assert_eq!(e.reason(), Some("plugin-busy"));
    let _ = f.jobs.cancel(snap.id);
    assert_eq!(f.finish(snap).await.state, JobStateKind::Cancelled);
    succeeded(&f.finish(f.host.remove(ID).expect("remove")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_rotation_keeps_two_files() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal\nspam=300000", true).await);
    f.wait_running("1.0.0").await;
    let log = f.dir.path().join("logs/plugins").join(format!("{ID}.log"));
    let rotated = |n: u32| PathBuf::from(format!("{}.{n}", log.display()));
    // The writer thread lags behind the process; wait for the second rotation.
    let deadline = Instant::now() + WAIT;
    while !rotated(2).exists() {
        assert!(Instant::now() < deadline, "log never rotated twice");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.host.stop(ID).await.expect("stop");
    assert!(!rotated(3).exists());
    for p in [log.clone(), rotated(1), rotated(2)] {
        let len = std::fs::metadata(&p).map_or(0, |m| m.len());
        assert!(len <= 64 * 1024, "{} is {len} bytes", p.display());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_signature_and_missing_key_are_refused() {
    let f = fixture(options());
    let path = f.archive("p.tar.gz", "1.0.0", "mode=normal");
    let other = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .expect("keys");
    let snap = f
        .host
        .install(InstallRequest {
            source: InstallSource::Archive {
                path: path.clone(),
                public_key: Some(other.pk.to_base64()),
            },
            approval: Approval::AcceptAll,
            enable: true,
        })
        .await
        .expect("job");
    let snap = f.finish(snap).await;
    assert_eq!(snap.state, JobStateKind::Failed);
    assert_eq!(reason(&snap).as_deref(), Some("plugin-signature-invalid"));
    let snap = f
        .host
        .install(InstallRequest {
            source: InstallSource::Archive {
                path,
                public_key: None,
            },
            approval: Approval::AcceptAll,
            enable: true,
        })
        .await
        .expect("job");
    assert_eq!(
        reason(&f.finish(snap).await).as_deref(),
        Some("plugin-signature-invalid")
    );
    assert!(f.host.list().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dying_plugin_fails_its_open_request() {
    let f = fixture(options());
    succeeded(&f.install("1.0.0", "mode=normal", true).await);
    f.wait_running("1.0.0").await;
    let e = f
        .host
        .proxy_request(
            ID,
            ProxyCall {
                method: "GET".into(),
                path: "/crash".into(),
                ..ProxyCall::default()
            },
        )
        .await
        .expect_err("plugin died");
    assert_eq!(e.reason(), Some("plugin-unavailable"));
    // The supervisor restarts it.
    f.wait_state(|s| s.state == PluginRunState::Running && s.crashes == 1)
        .await;
    f.host.stop(ID).await.expect("stop");
}

impl Fixture {
    async fn call(&self, path: &str, body: &serde_json::Value) -> serde_json::Value {
        let call = ProxyCall {
            method: "POST".into(),
            path: path.into(),
            body: body.to_string().into_bytes(),
            ..ProxyCall::default()
        };
        let reply = self.host.proxy_request(ID, call).await.expect("answer");
        serde_json::from_slice(&reply.body).expect("json")
    }

    /// Ask the plugin about its stream until `done`.
    async fn stream_state(&self, done: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        let start = Instant::now();
        loop {
            let state = self.call("/stream-state", &serde_json::json!({})).await;
            if done(&state["stream"]) {
                return state["stream"].clone();
            }
            assert!(start.elapsed() < WAIT, "{state}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn stream_job(&self) -> JobSnapshot {
        self.jobs
            .list(None, Some(ferrosky_app::plugins::STREAM_JOB_KIND))
            .pop()
            .expect("a stream job")
    }

    /// Run the plugin with the simulator as the imaging camera.
    async fn with_camera(&self) -> ferrosky_equipment::CameraHandle {
        use ferrosky_core::kind::DeviceKind;
        use ferrosky_dev_sim::{SimConfig, camera::SimCamera, world::SimWorld};
        use ferrosky_equipment::{ActorCtx, DeviceDescriptor, spawn_camera};
        let world = Arc::new(SimWorld::new(SimConfig::default()));
        let descriptor =
            DeviceDescriptor::new("sim:camera", "Simulator", "sim", DeviceKind::Camera);
        let ctx = ActorCtx::new(DeviceKind::Camera, descriptor);
        let camera = spawn_camera(SimCamera::new(world, false), ctx);
        camera
            .connect(&CancellationToken::new())
            .await
            .expect("connect");
        let handle = camera.clone();
        self.host.set_cameras(Arc::new(move |kind| {
            (kind == DeviceKind::Camera).then(|| handle.clone())
        }));
        succeeded(&self.install("1.0.0", "mode=normal", true).await);
        self.wait_running("1.0.0").await;
        camera
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plugin_reads_a_frame_stream() {
    let f = fixture(options());
    let camera = f.with_camera().await;
    let wish = serde_json::json!({
        "id": 7, "exposureS": 0.005, "roi": {"x": 64, "y": 32, "width": 320, "height": 240}
    });
    f.call("/stream", &wish).await;
    let state = f.stream_state(|s| s["frames"].as_u64() >= Some(100)).await;
    assert_eq!(state["log"], serde_json::json!(["offer 7"]));
    assert_eq!(state["size"], serde_json::json!([320, 240]));
    assert_eq!(state["roi"], serde_json::json!([64, 32]));
    assert_eq!(state["pixels"], 320 * 240);
    assert_eq!(state["bright"], true);
    assert_eq!(state["disorder"], false);

    // The camera belongs to the stream.
    f.call("/stream", &wish).await;
    let state = f
        .stream_state(|s| s["log"].as_array().unwrap().len() == 2)
        .await;
    assert_eq!(state["log"][1], "refused resource-busy");

    f.call("/stream-close", &serde_json::json!({})).await;
    let state = f
        .stream_state(|s| s["log"].as_array().unwrap().len() == 3)
        .await;
    assert_eq!(state["log"][2], "ended ");
    // The plugin hears about the end only after the camera is free.
    let job = f.stream_job();
    assert_eq!(job.state, JobStateKind::Cancelled);
    let request = ferrosky_equipment::ExposureRequest::light(Duration::from_millis(1));
    camera
        .expose(request, &CancellationToken::new())
        .await
        .expect("the camera is free again");
    f.host.stop(ID).await.expect("stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frame_stream_ends_with_its_plugin_and_needs_a_granted_camera() {
    let f = fixture(options());
    let _camera = f.with_camera().await;
    for (wish, reason) in [
        (
            serde_json::json!({"id": 1, "exposureS": 0.005, "camera": "guideCamera"}),
            "refused plugin-permission-denied",
        ),
        (
            serde_json::json!({"id": 2, "exposureS": -1}),
            "refused invalid-request",
        ),
    ] {
        f.call("/stream", &wish).await;
        f.stream_state(|s| {
            s["log"]
                .as_array()
                .unwrap()
                .last()
                .is_some_and(|l| l == reason)
        })
        .await;
    }
    let wish = serde_json::json!({
        "id": 3, "exposureS": 0.005, "roi": {"x": 0, "y": 0, "width": 64, "height": 64}
    });
    f.call("/stream", &wish).await;
    f.stream_state(|s| s["frames"].as_u64() >= Some(5)).await;
    let job = f.stream_job();
    let crash = ProxyCall {
        method: "GET".into(),
        path: "/crash".into(),
        ..ProxyCall::default()
    };
    f.host.proxy_request(ID, crash).await.expect_err("died");
    assert_eq!(f.finish(job).await.state, JobStateKind::Cancelled);

    // The next process can stream again.
    f.wait_state(|s| s.state == PluginRunState::Running && s.crashes == 1)
        .await;
    f.call("/stream", &wish).await;
    f.stream_state(|s| s["frames"].as_u64() >= Some(5)).await;
    f.host.stop(ID).await.expect("stop");
}

fn sign_text(text: &str) -> String {
    let k = keys();
    minisign::sign(Some(&k.pair.pk), &k.pair.sk, Cursor::new(text), None, None)
        .expect("sign")
        .into_string()
}

/// The catalogue comes over the network, is trusted only with the right signature, survives a
/// restart without the network and installs a plugin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_catalogue_is_downloaded_kept_and_used() {
    let served = tempfile::tempdir().expect("tmp");
    let folder = served.path().to_owned();
    let app = axum::Router::new().route(
        "/{name}",
        axum::routing::get(
            move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                std::fs::read(folder.join(name)).map_err(|_| axum::http::StatusCode::NOT_FOUND)
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("port");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let archive = build_archive(served.path(), "p.tar.gz", "1.0.0", "mode=normal");
    let publish = |time: &str, description: &str| {
        let index = serde_json::json!({
            "schema": 1, "generatedAt": time,
            "entries": [{
                "id": ID, "repository": "https://example.org/fake", "owner": "ferrosky",
                "description": description, "categories": [], "license": "MPL-2.0",
                "publicKey": keys().public, "official": false,
                "releases": [{ "version": "1.0.0", "ferrosky": ">=0.1", "protocol": 1, "assets": [{
                    "target": current_target(), "url": format!("{url}/p.tar.gz"),
                    "sha256": ferrosky_plugin_meta::file_sha256(&archive).expect("sha"),
                    "size": std::fs::metadata(&archive).expect("size").len(),
                }] }],
            }],
        })
        .to_string();
        std::fs::write(served.path().join("index.json"), &index).expect("index");
        std::fs::write(served.path().join("index.json.minisig"), sign_text(&index))
            .expect("signature");
        index
    };
    let source = CatalogSource {
        url: format!("{url}/index.json"),
        key: keys().public.clone(),
    };
    let f = fixture_with(options(), Some(source.clone()));
    let refused = |result: Result<_, PluginError>| match result {
        Err(PluginError::CatalogInvalid(_)) => {}
        Err(error) => panic!("{error}"),
        Ok(ferrosky_app::plugins::CachedCatalog { .. }) => panic!("accepted"),
    };
    // Nothing there yet.
    assert!(matches!(
        f.host.refresh_catalog().await,
        Err(PluginError::Download(_))
    ));
    let index = publish("2026-12-22T12:00:00Z", "first");
    let changed = index.replace("first", "worst");
    std::fs::write(served.path().join("index.json"), changed).expect("index");
    refused(f.host.refresh_catalog().await);
    assert!(f.host.catalog().is_none());

    publish("2026-12-22T12:00:00Z", "first");
    let catalog = f.host.refresh_catalog().await.expect("catalogue");
    assert!(catalog.verified);
    publish("2026-12-23T12:00:00Z", "second");
    f.host.refresh_catalog().await.expect("newer catalogue");
    // An old index with a good signature is not accepted any more.
    publish("2026-12-22T12:00:00Z", "first");
    refused(f.host.refresh_catalog().await);

    let job = f
        .host
        .install(InstallRequest {
            source: InstallSource::Catalog {
                id: ID.into(),
                version: None,
            },
            approval: Approval::AcceptAll,
            enable: false,
        })
        .await
        .expect("install job");
    succeeded(&f.finish(job).await);
    let installed = f.host.get(ID).expect("installed");
    assert_eq!(installed.trust, TrustLevel::Catalog);

    // Without the network the saved catalogue is used, but only with the same key.
    server.abort();
    let again = |source| async {
        let host = f.second_host(source);
        host.start_enabled().await.expect("start");
        host.catalog()
            .map(|catalog| catalog.index.entries[0].description.clone())
    };
    assert_eq!(again(Some(source.clone())).await.as_deref(), Some("second"));
    let other = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
        .expect("keys");
    let other = CatalogSource {
        key: other.pk.to_base64(),
        ..source
    };
    assert_eq!(again(Some(other)).await, None);
    assert_eq!(again(None).await, None);
}
