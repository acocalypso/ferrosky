// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Installer tests against a local HTTP server and a tiny fake archive. Never contacts
//! skyshot.app.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::Compression;
use flate2::write::GzEncoder;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;

use super::*;

const BUNDLE: &str = "skyshot-wide-lgq-2026.10.17.2";

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        builder.append_data(&mut header, path, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn index_archive() -> Vec<u8> {
    let filler = vec![7u8; 300_000];
    let names: Vec<String> = REQUIRED_FILES
        .iter()
        .chain(&["LICENSE-DATA.txt"])
        .map(|name| format!("{BUNDLE}/{name}"))
        .collect();
    let entries: Vec<(&str, &[u8])> = names
        .iter()
        .map(|name| (name.as_str(), filler.as_slice()))
        .collect();
    archive(&entries)
}

fn spec_for(bytes: &[u8]) -> PackageSpec {
    PackageSpec {
        package: SkyshotPackage::Wide,
        bundle_id: BUNDLE.into(),
        archive: format!("{BUNDLE}.tar.gz"),
        archive_bytes: bytes.len() as u64,
        sha256: hex::encode(Sha256::digest(bytes)),
        unpacked_bytes: 6 * 300_000,
        fov_deg: [5.3, 12.5],
    }
}

fn release_record(spec: &PackageSpec) -> String {
    serde_json::json!({
        "schema_version": 1,
        "artifacts": [{
            "bundle_id": spec.bundle_id,
            "kind": "index",
            "archive": spec.archive,
            "bytes": spec.archive_bytes,
            "sha256": spec.sha256,
        }],
    })
    .to_string()
}

/// How the archive request behaves.
#[derive(Clone, Copy)]
enum Mode {
    Normal,
    /// The first archive response closes after this many bytes.
    CutFirst(usize),
    /// Every archive response stalls after this many bytes.
    Stall(usize),
}

struct Server {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

async fn serve(release: String, archive: Vec<u8>, mode: Mode) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/r/", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let archive = Arc::new(archive);
    let release = Arc::new(release);
    let archive_requests = Arc::new(AtomicUsize::new(0));
    let log = Arc::clone(&requests);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let (archive, release, log, count) = (
                Arc::clone(&archive),
                Arc::clone(&release),
                Arc::clone(&log),
                Arc::clone(&archive_requests),
            );
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if socket.read(&mut byte).await.unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let range = head.lines().find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                        .and_then(|rest| rest.trim().trim_end_matches('-').parse::<usize>().ok())
                });
                log.lock().unwrap().push(format!(
                    "{path} {}",
                    range.map_or(String::new(), |r| r.to_string())
                ));
                if path.ends_with("release.json") {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{release}",
                        release.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    return;
                }
                if !path.ends_with(".tar.gz") {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }
                let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                let start = range.unwrap_or(0);
                let body = &archive[start..];
                let status = if range.is_some() {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\n",
                        archive.len() - 1,
                        archive.len()
                    )
                } else {
                    "HTTP/1.1 200 OK\r\n".to_owned()
                };
                let head = format!(
                    "{status}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                match mode {
                    Mode::CutFirst(cut) if first => {
                        let _ = socket.write_all(&body[..cut.min(body.len())]).await;
                    }
                    Mode::Stall(after) => {
                        let _ = socket.write_all(&body[..after.min(body.len())]).await;
                        let _ = socket.flush().await;
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                    _ => {
                        let _ = socket.write_all(body).await;
                    }
                }
            });
        }
    });
    Server { url, requests }
}

fn quiet() -> ProgressFn {
    Arc::new(|_| {})
}

fn installer(solvers: &Path, server: &Server, spec: PackageSpec) -> Installer {
    Installer::new(solvers.to_owned(), spec.package)
        .unwrap()
        .with_source(&server.url, spec)
}

#[tokio::test]
async fn installs_verified_archive_with_marker_and_progress() {
    let root = tempfile::tempdir().unwrap();
    let solvers = root.path().join("solvers");
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let server = serve(release_record(&spec), bytes, Mode::Normal).await;
    let phases = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&phases);
    let progress: ProgressFn = Arc::new(move |step: InstallProgress| {
        let mut seen = seen.lock().unwrap();
        if seen.last() != Some(&step.phase) {
            seen.push(step.phase);
        }
    });
    assert!(detect(&solvers, SkyshotPackage::Wide).is_none());
    let installed = installer(&solvers, &server, spec)
        .with_available_space(u64::MAX)
        .run(&CancellationToken::new(), progress)
        .await
        .unwrap();
    assert_eq!(installed.bundle_id.as_deref(), Some(BUNDLE));
    assert_eq!(installed.path, solvers.join("skyshot-wide"));
    assert!(installed.path.join("LICENSE-DATA.txt").is_file());
    assert_eq!(detect(&solvers, SkyshotPackage::Wide), Some(installed));
    assert_eq!(
        *phases.lock().unwrap(),
        [
            InstallPhase::Download,
            InstallPhase::Verify,
            InstallPhase::Extract,
            InstallPhase::Finalize
        ]
    );
    let leftovers: Vec<_> = fs::read_dir(&solvers)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(leftovers, ["skyshot-wide"]);
    assert_eq!(server.requests.lock().unwrap().len(), 2);
    assert!(remove(&solvers, SkyshotPackage::Wide).unwrap());
    assert!(detect(&solvers, SkyshotPackage::Wide).is_none());
    assert!(!remove(&solvers, SkyshotPackage::Wide).unwrap());
}

#[tokio::test]
async fn checksum_mismatch_deletes_the_download_and_installs_nothing() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let mut spec = spec_for(&bytes);
    spec.sha256 = "0".repeat(64);
    let server = serve(release_record(&spec), bytes, Mode::Normal).await;
    let error = installer(root.path(), &server, spec.clone())
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
    assert!(!archive_part(root.path(), &spec).exists());
    assert!(!root.path().join("skyshot-wide").exists());
    assert!(!root.path().join("skyshot-wide.part").exists());
}

#[tokio::test]
async fn altered_release_record_is_rejected_before_downloading() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let mut altered = spec.clone();
    altered.sha256 = "1".repeat(64);
    let server = serve(release_record(&altered), bytes, Mode::Normal).await;
    let error = installer(root.path(), &server, spec)
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Release(_)), "{error}");
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn interrupted_download_resumes_with_a_range_request() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let cut = bytes.len() / 2;
    let server = serve(release_record(&spec), bytes, Mode::CutFirst(cut)).await;
    let first = installer(root.path(), &server, spec.clone())
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(matches!(first, InstallError::Http(_)), "{first}");
    assert_eq!(
        partial_download(root.path(), SkyshotPackage::Wide),
        cut as u64
    );
    installer(root.path(), &server, spec)
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.ends_with(&format!(".tar.gz {cut}"))),
        "{requests:?}"
    );
    assert!(detect(root.path(), SkyshotPackage::Wide).is_some());
}

#[tokio::test]
async fn cancel_stops_the_download_and_keeps_the_partial_file() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let server = serve(release_record(&spec), bytes, Mode::Stall(1000)).await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let progress: ProgressFn = Arc::new(move |step: InstallProgress| {
        if step.bytes >= 1000 {
            trigger.cancel();
        }
    });
    let error = tokio::time::timeout(
        Duration::from_secs(20),
        installer(root.path(), &server, spec).run(&cancel, progress),
    )
    .await
    .expect("cancellation ends the download")
    .unwrap_err();
    assert!(matches!(error, InstallError::Cancelled), "{error}");
    assert_eq!(partial_download(root.path(), SkyshotPackage::Wide), 1000);
    assert!(!root.path().join("skyshot-wide").exists());
}

#[tokio::test]
async fn refuses_without_space_or_prerequisite() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let server = serve(release_record(&spec), bytes, Mode::Normal).await;
    let error = installer(root.path(), &server, spec)
        .with_available_space(1000)
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::NoSpace { .. }), "{error}");
    let deep = Installer::new(root.path().to_owned(), SkyshotPackage::Deep)
        .unwrap()
        .with_source(&server.url, SkyshotPackage::Deep.spec())
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(
        matches!(
            deep,
            InstallError::Requires {
                requires: SkyshotPackage::Full,
                ..
            }
        ),
        "{deep}"
    );
    assert!(server.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_nested_or_foreign_archive_entries() {
    for entries in [
        vec![(format!("{BUNDLE}/sub/manifest.json"), b"x".as_slice())],
        vec![("other/manifest.json".to_owned(), b"x".as_slice())],
    ] {
        let root = tempfile::tempdir().unwrap();
        let entries: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, data)| (name.as_str(), *data))
            .collect();
        let bytes = archive(&entries);
        let spec = spec_for(&bytes);
        let server = serve(release_record(&spec), bytes, Mode::Normal).await;
        let error = installer(root.path(), &server, spec)
            .run(&CancellationToken::new(), quiet())
            .await
            .unwrap_err();
        assert!(matches!(error, InstallError::Archive(_)), "{error}");
        assert!(!root.path().join("skyshot-wide").exists());
        assert!(!root.path().join("skyshot-wide.part").exists());
    }
}

#[tokio::test]
async fn failed_index_check_leaves_no_installation() {
    let root = tempfile::tempdir().unwrap();
    let bytes = index_archive();
    let spec = spec_for(&bytes);
    let server = serve(release_record(&spec), bytes, Mode::Normal).await;
    let error = installer(root.path(), &server, spec)
        .with_index_check(|_| Err("bad index".into()))
        .run(&CancellationToken::new(), quiet())
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Index(_)), "{error}");
    assert!(detect(root.path(), SkyshotPackage::Wide).is_none());
    assert!(!root.path().join("skyshot-wide.part").exists());
}

#[test]
fn detection_accepts_manual_indexes_and_rejects_foreign_markers() {
    let root = tempfile::tempdir().unwrap();
    let dir = SkyshotPackage::Full.directory(root.path());
    fs::create_dir_all(&dir).unwrap();
    for name in &REQUIRED_FILES[..4] {
        fs::write(dir.join(name), b"x").unwrap();
    }
    assert!(detect(root.path(), SkyshotPackage::Full).is_none());
    fs::write(dir.join("codes.bin"), b"x").unwrap();
    let manual = detect(root.path(), SkyshotPackage::Full).unwrap();
    assert_eq!(manual.bundle_id, None);
    let marker = InstallMarker {
        package: "deep".into(),
        bundle_id: "x".into(),
        sha256: String::new(),
        installed_at: 0,
    };
    fs::write(dir.join(MARKER), serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(detect(root.path(), SkyshotPackage::Full).is_none());
}

#[test]
fn pinned_release_matches_the_published_checksums() {
    let full = SkyshotPackage::Full.spec();
    assert_eq!(full.archive, "skyshot-full-lgq-2026.10.17.2.tar.gz");
    assert_eq!(full.archive_bytes, 838_495_827);
    assert_eq!(
        SkyshotPackage::Deep.spec().sha256,
        "d02baa20825305453937b14cb6d352e53a2b9d9c5bc475c4d003e30d62cf2dfe"
    );
    assert_eq!(
        SkyshotPackage::Wide.spec().sha256,
        "ef9b7a7ae9f24597558303b81ae977715852499403141bbbb93ee0f5eb2dad23"
    );
    assert_eq!(SkyshotPackage::parse("deep"), Some(SkyshotPackage::Deep));
    assert_eq!(SkyshotPackage::parse("lite"), None);
    let progress = InstallProgress {
        phase: InstallPhase::Verify,
        bytes: 5,
        total: 10,
    };
    assert!((progress.fraction() - 0.75).abs() < 1e-9);
}
