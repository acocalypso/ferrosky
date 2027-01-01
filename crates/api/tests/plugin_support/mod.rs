// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A daemon on a loopback port and signed packages of the fake plugin
//! (`crates/app/examples/fake_plugin.rs`) for the plugin tests.

#![allow(dead_code, reason = "each test binary uses its own part")]

use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ferrosky_app::config::DaemonConfig;
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, logging, paths::Roots, shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_client::{Client, ClientConfig, ClientError, PluginUpload};
use ferrosky_plugin_meta::current_target;
use ferrosky_proto::{Job, JobState, PluginRunState, Problem, Scope};
use reqwest::Method;
use serde_json::Value;
use uuid::Uuid;

pub const ID: &str = "fake-plugin";
pub const WAIT: Duration = Duration::from_secs(30);

pub fn fake_plugin() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        if let Some(p) = std::env::var_os("FERROSKY_FAKE_PLUGIN_BIN") {
            return std::fs::read(PathBuf::from(p)).unwrap();
        }
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        // The workspace root, so a relative CARGO_TARGET_DIR means the same directory as for the
        // test run itself.
        let out = std::process::Command::new(cargo)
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
            .unwrap();
        assert!(out.status.success(), "building the fake plugin failed");
        let exe = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["reason"] == "compiler-artifact" && v["target"]["name"] == "fake_plugin")
            .find_map(|v| v["executable"].as_str().map(PathBuf::from))
            .expect("fake plugin executable in the cargo output");
        std::fs::read(exe).unwrap()
    })
}

pub fn keys() -> &'static minisign::KeyPair {
    static KEYS: OnceLock<minisign::KeyPair> = OnceLock::new();
    KEYS.get_or_init(|| {
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
    })
}

/// A signed package of the fake plugin.
pub fn package(id: &str, version: &str, ferrosky: &str) -> PluginUpload {
    package_with(id, version, ferrosky, "", "")
}

/// [`package`] with more manifest tables and lines of the behaviour file.
pub fn package_with(
    id: &str,
    version: &str,
    ferrosky: &str,
    tables: &str,
    mode: &str,
) -> PluginUpload {
    let entry = if cfg!(windows) { "fake.exe" } else { "fake" };
    let manifest = format!(
        r#"id = "{id}"
name = "Fake Plugin"
version = "{version}"
license = "MPL-2.0"
authors = ["Ferrosky tests"]
repository = "https://example.org/fake-plugin"
ferrosky = "{ferrosky}"
protocol = 1
scope = "control"

[entry]
{target} = "{entry}"

[permissions]
devices = ["camera"]
routes = [
  {{ path = "/open", scope = "read" }},
  {{ path = "/open/locked", scope = "control" }},
]

[[extensions.panels]]
id = "main"
title = "Main"
placement = "toolsPage"
items = [
  {{ type = "value", label = "Answer", source = {{ route = "/open", pointer = "/path" }} }},
  {{ type = "hologram", depth = 3 }},
]

[[extensions.panels]]
id = "unregistered"
title = "Not registered"
placement = "rigTab"
items = [{{ type = "text", text = "x" }}]
{tables}"#,
        target = current_target(),
    );
    let mut b = tar::Builder::new(Vec::new());
    for (path, data, mode) in [
        ("plugin.toml", manifest.as_bytes(), 0o644),
        ("LICENSE", b"MPL-2.0".as_slice(), 0o644),
        (
            "mode",
            format!("version={version}\nmode=normal\n{mode}\n").as_bytes(),
            0o644,
        ),
        (entry, fake_plugin(), 0o755),
    ] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_entry_type(tar::EntryType::Regular);
        b.append_data(&mut h, path, data).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&b.into_inner().unwrap()).unwrap();
    let archive = gz.finish().unwrap();
    let signature = minisign::sign(
        Some(&keys().pk),
        &keys().sk,
        Cursor::new(&archive),
        None,
        None,
    )
    .unwrap()
    .into_string();
    PluginUpload {
        file_name: "fake.tar.gz".into(),
        archive: archive.into(),
        signature,
        public_key: Some(keys().pk.to_base64()),
        enable: true,
    }
}

pub struct Rig {
    pub root: tempfile::TempDir,
    pub core: CoreHandle,
    pub url: String,
    pub admin: Client,
}

impl Rig {
    pub async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("plugins-test");
        paths.ensure_dirs().unwrap();
        let mut config = DaemonConfig::default();
        config.security.trust_loopback = false;
        // No catalogue: a test never asks the network. Without its key this address counts as none.
        config.plugins.catalog_url = Some("https://catalog.invalid/index.json".into());
        let log = logging::init(&paths, &config.log, false);
        let (tokens, admin) = TokenStore::open(&paths.tokens_file).unwrap();
        let core = Core::start(CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                // Part of the Windows pipe name, so it is unique per rig.
                name: format!("t{}", &Uuid::new_v4().simple().to_string()[..12]),
                id: Uuid::now_v7(),
                port: 0,
            },
        ))
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app =
            ferrosky_api::router(core.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let admin = client(&url, &admin.unwrap());
        Self {
            root,
            core,
            url,
            admin,
        }
    }

    pub fn scoped(&self, name: &str, scope: Scope) -> Client {
        let token = self.core.tokens().create(name, scope, None).unwrap();
        client(&self.url, &token)
    }

    pub async fn finish(&self, job: Job) -> Job {
        self.core.jobs().wait(job.id, WAIT).await.unwrap();
        self.admin.job(job.id).await.unwrap()
    }

    pub async fn install(&self, version: &str) {
        self.install_package(&package(ID, version, ">=0.1")).await;
    }

    pub async fn install_package(&self, package: &PluginUpload) {
        let job = self.admin.upload_plugin(package, true).await.unwrap();
        assert_eq!(job.kind, "plugin.install");
        let job = self.finish(job).await;
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
        self.running().await;
    }

    pub async fn running(&self) {
        let mut rx = self.core.plugins().subscribe(ID).unwrap();
        tokio::time::timeout(WAIT, rx.wait_for(|s| s.state == PluginRunState::Running))
            .await
            .expect("running in time")
            .unwrap();
    }

    /// The token the daemon really gave to the running plugin.
    pub async fn plugin_token(&self) -> String {
        let r = self
            .admin
            .plugin_api(Method::GET, ID, "token", None)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        v["token"].as_str().unwrap().to_owned()
    }

    pub async fn done(self) {
        self.core.plugins().stop_all(Duration::from_secs(5)).await;
        shutdown(&self.core, Duration::from_secs(10)).await;
    }
}

pub fn client(url: &str, token: &str) -> Client {
    Client::new(ClientConfig::new(url.parse().unwrap()).with_token(token)).unwrap()
}

pub fn problem<T: std::fmt::Debug>(r: Result<T, ClientError>) -> Problem {
    match r {
        Err(ClientError::Problem(p)) => p,
        other => panic!("expected a problem, got {other:?}"),
    }
}
