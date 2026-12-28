// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Updates against a release server on this computer, signed with a key of the test.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::feed::{Channel, FEED, ReleaseSource, UpdateError};
use super::helper::{Helper, Host, Phase, Places, Request, State, Step};

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Answers GET requests from a map; everything else is not there. An entry `cut <path>` breaks the
/// connection once in the middle of that file.
async fn serve(files: Files) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let files = files.clone();
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let count = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..count]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("/").to_owned();
                let (body, cut) = {
                    let mut files = files.lock();
                    let cut = files.remove(&format!("cut {path}")).is_some();
                    (files.get(&path).cloned(), cut)
                };
                let status = if body.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = body.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let end = if cut { body.len() / 2 } else { body.len() };
                let _ = socket.write_all(&body[..end]).await;
            });
        }
    });
    format!("http://{address}")
}

struct Server {
    files: Files,
    url: String,
    keys: minisign::KeyPair,
}

impl Server {
    async fn new() -> Self {
        let files = Files::default();
        let algorithm = minisign::KeyAlgorithm::Ed25519;
        Self {
            url: serve(files.clone()).await,
            files,
            keys: minisign::KeyPair::generate_unencrypted_keypair(algorithm).unwrap(),
        }
    }

    fn source(&self) -> ReleaseSource {
        ReleaseSource::configured(Some(&self.url), Some(&self.keys.pk.to_base64())).unwrap()
    }

    fn sign(&self, path: &str, text: Vec<u8>) {
        let mut data = std::io::Cursor::new(&text);
        let signature = minisign::sign(None, &self.keys.sk, &mut data, None, None).unwrap();
        let mut files = self.files.lock();
        files.insert(format!("{path}.minisig"), signature.into_string().into());
        files.insert(path.to_owned(), text);
    }

    /// Publish a release with one package per component.
    fn publish(&self, version: &str, latest: bool) -> Value {
        let mut packages = Vec::new();
        for component in ["ferrosky", "ferrosky-gui"] {
            let name = format!("{component}_{version}_test.deb");
            let bytes = format!("{component} {version}").into_bytes();
            let hash = hex::encode(Sha256::digest(&bytes));
            packages.push(json!({
                "component": component, "format": "deb", "name": name,
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
                "url": format!("{}/files/{name}", self.url),
                "size": bytes.len(), "sha256": hash,
            }));
            self.files.lock().insert(format!("/files/{name}"), bytes);
        }
        let release = json!({
            "schemaVersion": 1, "version": version, "published": "2027-01-02T03:04:05Z",
            "changes": [
                {"version": version, "notes": "- new"},
                {"version": "0.1.0", "notes": "- old"},
            ],
            "packages": packages,
        });
        let text = serde_json::to_vec(&release).unwrap();
        self.sign(&format!("/download/v{version}/{FEED}"), text.clone());
        if latest {
            self.sign(&format!("/latest/download/{FEED}"), text);
        }
        release
    }
}

/// Remembers the calls. `broken` is a version that does not start, `fails` a call that fails.
#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    broken: Option<&'static str>,
    fails: Option<&'static str>,
}

impl Fake {
    fn note(&mut self, call: impl Into<String>) -> Result<(), String> {
        let call = call.into();
        let failed = self.fails == Some(call.as_str());
        self.calls.push(call);
        if failed {
            return Err("disk full".to_owned());
        }
        Ok(())
    }
}

impl Host for Fake {
    fn running(&mut self) -> Result<Vec<String>, String> {
        Ok(vec!["ferroskyd@default.service".to_owned()])
    }
    fn stop(&mut self, _: &[String]) -> Result<(), String> {
        self.note("stop")
    }
    fn start(&mut self, _: &[String]) -> Result<(), String> {
        self.note("start")
    }
    fn save(&mut self) -> Result<(), String> {
        self.note("save")
    }
    fn restore(&mut self) -> Result<(), String> {
        self.note("restore")
    }
    fn install(&mut self, files: &[PathBuf]) -> Result<(), String> {
        let content: Vec<String> = files
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap())
            .collect();
        self.note(content.join(" + "))
    }
    fn verify(&mut self, _: &[String], version: &Version) -> Result<(), String> {
        if self
            .broken
            .map(Version::parse)
            .transpose()
            .unwrap()
            .as_ref()
            == Some(version)
        {
            Err("it does not keep running".to_owned())
        } else {
            self.note(format!("verified {version}"))
        }
    }
}

fn helper(server: &Server, dir: &tempfile::TempDir) -> Helper<Fake> {
    let dir = dir.path();
    Helper {
        places: Places {
            request: dir.join("request"),
            cancel: dir.join("cancel"),
            state: dir.join("state.json"),
            cache: dir.join("cache"),
        },
        source: server.source(),
        format: "deb",
        components: vec!["ferrosky", "ferrosky-gui"],
        installed: Version::new(0, 2, 0),
        host: Fake::default(),
    }
}

fn state(helper: &Helper<Fake>) -> State {
    State::read(&helper.places.state).unwrap()
}

const NEW: Version = Version::new(0, 3, 0);

#[tokio::test]
async fn installs_the_confirmed_version_and_keeps_its_packages() {
    let (server, dir) = (Server::new().await, tempfile::tempdir().unwrap());
    server.publish("0.2.0", false);
    server.publish("0.3.0", true);
    let mut helper = helper(&server, &dir);
    for step in [Step::Download, Step::Install] {
        let request = Request { step, version: NEW };
        std::fs::write(
            &helper.places.request,
            serde_json::to_vec(&request).unwrap(),
        )
        .unwrap();
        helper.serve().await.unwrap();
        assert!(!helper.places.request.exists());
        let phase = match step {
            Step::Download => Phase::Downloaded,
            Step::Install => Phase::Installed,
        };
        assert_eq!(state(&helper).phase, phase);
    }
    assert_eq!(
        helper.host.calls,
        [
            "stop",
            "save",
            "ferrosky 0.3.0 + ferrosky-gui 0.3.0",
            "start",
            "verified 0.3.0"
        ]
    );
    let kept: Vec<_> = std::fs::read_dir(&helper.places.cache)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept, ["0.3.0"]);
}

#[tokio::test]
async fn goes_back_when_the_new_version_does_not_start() {
    let (server, dir) = (Server::new().await, tempfile::tempdir().unwrap());
    server.publish("0.2.0", false);
    server.publish("0.3.0", true);
    let mut helper = helper(&server, &dir);
    helper.host.broken = Some("0.3.0");
    helper.download(&NEW).await.unwrap();
    assert!(matches!(
        helper.install(&NEW),
        Err(UpdateError::WentBack(_))
    ));
    assert_eq!(
        helper.host.calls[3..],
        [
            "start",
            "stop",
            "ferrosky 0.2.0 + ferrosky-gui 0.2.0",
            "restore",
            "start",
            "verified 0.2.0"
        ]
    );
    let state = state(&helper);
    assert_eq!(state.phase, Phase::WentBack);
    assert_eq!(state.reason.as_deref(), Some("update-went-back"));
}

#[tokio::test]
async fn changes_nothing_without_saved_settings() {
    let (server, dir) = (Server::new().await, tempfile::tempdir().unwrap());
    server.publish("0.3.0", true);
    let mut helper = helper(&server, &dir);
    helper.host.fails = Some("save");
    helper.download(&NEW).await.unwrap();
    assert!(helper.install(&NEW).is_err());
    assert_eq!(helper.host.calls, ["stop", "save", "start"]);
}

#[tokio::test]
async fn refuses_everything_that_was_not_signed_or_confirmed() {
    let (server, dir) = (Server::new().await, tempfile::tempdir().unwrap());
    let mut release = server.publish("0.3.0", true);
    let mut helper = helper(&server, &dir);
    let reason = |helper: &Helper<Fake>| state(helper).reason.unwrap();

    // Another version than the one the user saw, and an older one.
    helper.download(&Version::new(0, 4, 0)).await.unwrap_err();
    assert_eq!(reason(&helper), "update-not-offered");
    helper.installed = Version::new(0, 3, 0);
    helper.download(&NEW).await.unwrap_err();
    assert_eq!(reason(&helper), "update-not-offered");
    helper.installed = Version::new(0, 2, 0);

    // Not downloaded, or changed after the download.
    assert!(helper.install(&NEW).is_err());
    helper.download(&NEW).await.unwrap();
    let file = helper.places.cache.join("0.3.0/ferrosky_0.3.0_test.deb");
    std::fs::write(&file, "ferrosky 0.3.1").unwrap();
    helper.install(&NEW).unwrap_err();
    assert_eq!(reason(&helper), "update-changed");
    assert_eq!(helper.host.calls, [""; 0]);

    // A changed package on the server, and an unfinished one.
    let path = "/files/ferrosky_0.3.0_test.deb".to_owned();
    for (content, expected) in [
        ("ferrosky 0.3.1", "update-changed"),
        ("ferro", "update-unreachable"),
    ] {
        server.files.lock().insert(path.clone(), content.into());
        helper.download(&NEW).await.unwrap_err();
        assert_eq!(reason(&helper), expected);
    }
    // Changed again after the signature.
    release["packages"][0]["sha256"] = json!("00");
    let feed = format!("/download/v0.3.0/{FEED}");
    let text = serde_json::to_vec(&release).unwrap();
    server.files.lock().insert(feed.clone(), text.clone());
    helper.download(&NEW).await.unwrap_err();
    assert_eq!(reason(&helper), "update-refused");

    // A name that leaves the directory, with a good signature.
    release["packages"][0]["name"] = json!("../../etc/cron.d/x");
    server.sign(&feed, serde_json::to_vec(&release).unwrap());
    helper.download(&NEW).await.unwrap_err();
    assert_eq!(reason(&helper), "update-refused");
}

#[tokio::test]
async fn a_damaged_request_is_deleted_and_changes_nothing() {
    let (server, dir) = (Server::new().await, tempfile::tempdir().unwrap());
    let mut helper = helper(&server, &dir);
    helper.serve().await.unwrap();
    std::fs::write(&helper.places.request, "{\"step\":\"format\"}").unwrap();
    assert!(helper.serve().await.is_err());
    assert!(!helper.places.request.exists());
    assert_eq!(helper.host.calls, [""; 0]);
}

#[tokio::test]
async fn a_stable_version_never_moves_to_a_preview() {
    let server = Server::new().await;
    server.publish("0.3.0-beta.1", true);
    let source = server.source();
    let release = source
        .release(&source.client().unwrap(), None)
        .await
        .unwrap();
    assert!(!release.is_newer_than(&Version::new(0, 2, 0)));
    assert!(release.is_newer_than(&Version::parse("0.3.0-alpha.1").unwrap()));
    assert_eq!(release.changes_since(&Version::new(0, 2, 0)).len(), 1);
}

#[tokio::test]
async fn beta_finds_the_newest_pre_release_and_stable_does_not() {
    let mut server = Server::new().await;
    server.publish("0.9.0", false);
    // Like on GitHub: the list names every release, the newest without a feed yet.
    let atom = "<id>tag:github.com,2008:Repository/1/v0.8.0</id>\
        <id>tag:github.com,2008:Repository/1/v0.9.0</id>\
        <id>tag:github.com,2008:Repository/1/v0.10.0</id>";
    let files: Vec<_> = server.files.lock().drain().collect();
    let page = |(path, bytes)| (format!("/releases{path}"), bytes);
    server.files.lock().extend(files.into_iter().map(page));
    server
        .files
        .lock()
        .insert("/releases.atom".to_owned(), atom.into());
    server.url.push_str("/releases");
    let source = server.source();
    let http = source.client().unwrap();
    let beta = source.latest(&http, Channel::Beta).await.unwrap();
    assert_eq!(beta.unwrap().version, Version::new(0, 9, 0));
    assert_eq!(source.latest(&http, Channel::Stable).await.unwrap(), None);
}

#[test]
fn there_is_no_source_without_a_key() {
    assert_eq!(
        ReleaseSource::configured(Some("https://x.test"), None),
        None
    );
    assert!(ReleaseSource::configured(None, Some("key")).is_some());
}

#[tokio::test]
async fn a_broken_connection_is_tried_again() {
    let server = Server::new().await;
    server.publish("0.3.0", true);
    let source = server.source();
    let http = source.client().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cut = |path: String| {
        server
            .files
            .lock()
            .insert(format!("cut {path}"), Vec::new())
    };

    cut(format!("/latest/download/{FEED}"));
    let release = source.latest(&http, Channel::Stable).await.unwrap();
    let release = release.expect("the second try reads the feed");
    assert_eq!(release.version, NEW);

    cut("/files/ferrosky_0.3.0_test.deb".to_owned());
    let cancel = tokio_util::sync::CancellationToken::new();
    let files = super::feed::download(
        &http,
        &release.packages,
        folder.path(),
        &cancel,
        &|_: f64| {},
    )
    .await
    .unwrap();
    assert_eq!(files.len(), 2);
    assert!(
        server
            .files
            .lock()
            .keys()
            .all(|key| !key.starts_with("cut "))
    );
}
