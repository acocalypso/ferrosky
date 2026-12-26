// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Skyshot index packages: the pinned data release, installed-index detection and an explicit,
//! resumable and cancellable installer.
//!
//! The index data is not open data (intended use: non-commercial, no redistribution). Ferrosky
//! never bundles it and never downloads it on its own: a client starts [`Installer::run`]
//! through the API. Every archive is checked against the SHA-256 pinned in this file, and a
//! release record that disagrees with the pinned values is rejected.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use flate2::read::GzDecoder;
use futures::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt as _;
use tokio_util::sync::CancellationToken;

/// Data release this build installs.
pub const RELEASE: &str = "2026.10.17.2";
/// Download folder of [`RELEASE`].
pub const RELEASE_URL: &str = "https://skyshot.app/downloads/releases/2026.10.17.2/";
/// Page with the data terms of the index packages.
pub const LICENCE_URL: &str = "https://skyshot.app/downloads/";
/// File Ferrosky writes into a package directory once the package is complete.
pub const MARKER: &str = "ferrosky-install.json";

const RELEASE_RECORD: &str = "release.json";
const MAX_RELEASE_RECORD: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const EXTRACT_SLACK: u64 = 64 * 1024 * 1024;
const SPACE_MARGIN: u64 = 64 * 1024 * 1024;
const COPY_BUFFER: usize = 1024 * 1024;
/// Files every Skyshot index directory contains.
const REQUIRED_FILES: [&str; 5] = [
    "manifest.json",
    "stars.bin",
    "cells.bin",
    "keys.bin",
    "codes.bin",
];

/// An installable Skyshot index package of the pinned release.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SkyshotPackage {
    /// Learned full-sky index, the default (fields of about 0.24 to 12.5 degrees).
    Full,
    /// Small wide-field index (about 5.3 to 12.5 degrees). Standalone, or a companion of Full.
    Wide,
    /// Narrow-field companion of Full (about 0.17 to 0.5 degrees).
    Deep,
}

impl SkyshotPackage {
    /// Every package, the default first.
    pub const ALL: [Self; 3] = [Self::Full, Self::Wide, Self::Deep];

    /// Wire and directory name: `full`, `wide` or `deep`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Wide => "wide",
            Self::Deep => "deep",
        }
    }

    /// Parses [`SkyshotPackage::name`].
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|package| package.name() == name)
    }

    /// Package that must be installed first, if any.
    #[must_use]
    pub const fn requires(self) -> Option<Self> {
        match self {
            Self::Deep => Some(Self::Full),
            Self::Full | Self::Wide => None,
        }
    }

    /// Installation directory below the daemon's `solvers` directory.
    #[must_use]
    pub fn directory(self, solvers: &Path) -> PathBuf {
        solvers.join(format!("skyshot-{}", self.name()))
    }

    /// The pinned archive of this package.
    #[must_use]
    pub fn spec(self) -> PackageSpec {
        let (bundle, bytes, sha256, unpacked, fov) = match self {
            Self::Full => (
                "skyshot-full-lgq-2026.10.17.2",
                838_495_827,
                "72aae33b63c4642727e45aa97d076dbdc508cde28ddcc14acc6919f68929f0f1",
                882_960_662,
                [0.24, 12.5],
            ),
            Self::Wide => (
                "skyshot-wide-lgq-2026.10.17.2",
                16_574_921,
                "ef9b7a7ae9f24597558303b81ae977715852499403141bbbb93ee0f5eb2dad23",
                21_992_359,
                [5.3, 12.5],
            ),
            Self::Deep => (
                "skyshot-deep-lgq-2026.10.17.2",
                4_087_236_192,
                "d02baa20825305453937b14cb6d352e53a2b9d9c5bc475c4d003e30d62cf2dfe",
                4_334_224_300,
                [0.17, 0.5],
            ),
        };
        PackageSpec {
            package: self,
            bundle_id: bundle.to_owned(),
            archive: format!("{bundle}.tar.gz"),
            archive_bytes: bytes,
            sha256: sha256.to_owned(),
            unpacked_bytes: unpacked,
            fov_deg: fov,
        }
    }
}

impl std::fmt::Display for SkyshotPackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The expected archive of one package.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageSpec {
    /// Package.
    pub package: SkyshotPackage,
    /// Release bundle id; the archive's single top-level directory.
    pub bundle_id: String,
    /// Archive file name relative to the release URL.
    pub archive: String,
    /// Exact archive size in bytes.
    pub archive_bytes: u64,
    /// Lower-case hexadecimal SHA-256 of the archive.
    pub sha256: String,
    /// Size of the extracted runtime files in bytes.
    pub unpacked_bytes: u64,
    /// Field-of-view range the package covers, in degrees (longer image side).
    pub fov_deg: [f64; 2],
}

/// Contents of [`MARKER`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallMarker {
    /// Package name.
    pub package: String,
    /// Release bundle id.
    pub bundle_id: String,
    /// SHA-256 of the verified archive.
    pub sha256: String,
    /// Installation time, seconds since the Unix epoch.
    pub installed_at: u64,
}

/// A package directory that holds a usable index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    /// Package.
    pub package: SkyshotPackage,
    /// Index directory.
    pub path: PathBuf,
    /// Bundle id from the Ferrosky marker, or `None` for an index copied in by hand.
    pub bundle_id: Option<String>,
}

/// Looks for an installed package below `solvers`. Blocking; call from a blocking context.
///
/// A directory counts as installed when it holds the index files and either Ferrosky's
/// [`MARKER`] or no marker at all (an index placed there by hand, as earlier versions of the
/// desktop app did). An unreadable or foreign marker makes it not installed.
#[must_use]
pub fn detect(solvers: &Path, package: SkyshotPackage) -> Option<InstalledPackage> {
    let path = package.directory(solvers);
    if !index_files_present(&path) {
        return None;
    }
    let bundle_id = match fs::read(path.join(MARKER)) {
        Ok(bytes) => {
            let marker: InstallMarker = serde_json::from_slice(&bytes).ok()?;
            (marker.package == package.name()).then_some(Some(marker.bundle_id))?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    Some(InstalledPackage {
        package,
        path,
        bundle_id,
    })
}

/// Whether `dir` contains the files of a Skyshot index.
#[must_use]
pub fn index_files_present(dir: &Path) -> bool {
    REQUIRED_FILES.iter().all(|file| dir.join(file).is_file())
}

/// Removes an installed package and any interrupted download or staging data of it. Blocking.
///
/// Returns whether anything was removed. Close every engine that maps the index first.
pub fn remove(solvers: &Path, package: SkyshotPackage) -> io::Result<bool> {
    let spec = package.spec();
    let mut removed = false;
    let directory = package.directory(solvers);
    for dir in [staging_dir(&directory), directory] {
        match fs::remove_dir_all(&dir) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    match fs::remove_file(archive_part(solvers, &spec)) {
        Ok(()) => removed = true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(removed)
}

/// Size of a partly downloaded archive, for status reports. Blocking.
#[must_use]
pub fn partial_download(solvers: &Path, package: SkyshotPackage) -> u64 {
    fs::metadata(archive_part(solvers, &package.spec())).map_or(0, |meta| meta.len())
}

fn staging_dir(directory: &Path) -> PathBuf {
    directory.with_added_extension("part")
}

fn archive_part(solvers: &Path, spec: &PackageSpec) -> PathBuf {
    solvers.join(format!("{}.part", spec.archive))
}

/// Step of an installation.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallPhase {
    /// Fetching the release record and the archive.
    Download,
    /// Checking the archive's SHA-256.
    Verify,
    /// Unpacking the archive.
    Extract,
    /// Checking the index and moving it into place.
    Finalize,
}

impl InstallPhase {
    /// Wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Download => "download",
            Self::Verify => "verify",
            Self::Extract => "extract",
            Self::Finalize => "finalize",
        }
    }
}

/// Progress of an installation.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    /// Current step.
    pub phase: InstallPhase,
    /// Bytes done in this step.
    pub bytes: u64,
    /// Bytes of this step.
    pub total: u64,
}

impl InstallProgress {
    /// Overall completion from 0 to 1, weighting download 70 %, checksum 10 % and unpacking 20 %.
    #[must_use]
    pub fn fraction(&self) -> f64 {
        let step = if self.total == 0 {
            0.0
        } else {
            (self.bytes as f64 / self.total as f64).clamp(0.0, 1.0)
        };
        match self.phase {
            InstallPhase::Download => 0.7 * step,
            InstallPhase::Verify => 0.1f64.mul_add(step, 0.7),
            InstallPhase::Extract => 0.2f64.mul_add(step, 0.8),
            InstallPhase::Finalize => 1.0,
        }
    }
}

/// Failure to install a package.
#[derive(Debug, Error)]
pub enum InstallError {
    /// The installation was cancelled. A partial download stays for a later resume.
    #[error("installation cancelled")]
    Cancelled,
    /// The volume lacks room for the archive and the extracted files.
    #[error(
        "not enough free disk space: {needed} bytes needed for the archive and the extracted index, {available} available"
    )]
    NoSpace {
        /// Bytes still required.
        needed: u64,
        /// Bytes available.
        available: u64,
    },
    /// Another package must be installed first.
    #[error("the {package} package requires the {requires} package")]
    Requires {
        /// Requested package.
        package: SkyshotPackage,
        /// Missing prerequisite.
        requires: SkyshotPackage,
    },
    /// The server's release record disagrees with the release pinned in Ferrosky.
    #[error("the release record does not match the pinned Skyshot release: {0}")]
    Release(String),
    /// A download failed.
    #[error("download failed: {0}")]
    Http(String),
    /// The downloaded archive has the wrong checksum. It was deleted.
    #[error("archive checksum mismatch: expected {expected}, got {actual}")]
    Checksum {
        /// Pinned SHA-256.
        expected: String,
        /// SHA-256 of the downloaded file.
        actual: String,
    },
    /// The archive contains unexpected entries.
    #[error("invalid archive: {0}")]
    Archive(String),
    /// The extracted index cannot be opened.
    #[error("the extracted index is unusable: {0}")]
    Index(String),
    /// The target directory exists without a usable index.
    #[error("{} exists but holds no complete index; remove the package first", .0.display())]
    Occupied(PathBuf),
    /// A file operation failed.
    #[error("{stage}: {source}")]
    Io {
        /// Operation.
        stage: &'static str,
        /// Cause.
        source: io::Error,
    },
}

fn io_err(stage: &'static str) -> impl FnOnce(io::Error) -> InstallError {
    move |source| InstallError::Io { stage, source }
}

/// Progress callback of [`Installer::run`].
pub type ProgressFn = Arc<dyn Fn(InstallProgress) + Send + Sync>;

/// Checks that an extracted directory is a loadable index. Blocking.
pub type IndexCheck = fn(&Path) -> Result<(), String>;

/// Downloads, verifies and unpacks one package into the `solvers` directory.
pub struct Installer {
    client: reqwest::Client,
    base_url: String,
    spec: PackageSpec,
    solvers: PathBuf,
    available_bytes: Option<u64>,
    check: Option<IndexCheck>,
}

#[derive(Deserialize)]
struct ReleaseRecord {
    artifacts: Vec<ReleaseArtifact>,
}

#[derive(Deserialize)]
struct ReleaseArtifact {
    bundle_id: String,
    archive: String,
    bytes: u64,
    sha256: String,
}

impl Installer {
    /// Installs `package` of the pinned release from [`RELEASE_URL`] into `solvers`.
    pub fn new(solvers: PathBuf, package: SkyshotPackage) -> Result<Self, InstallError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .user_agent(concat!("ferrosky/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| InstallError::Http(error.to_string()))?;
        Ok(Self {
            client,
            base_url: RELEASE_URL.to_owned(),
            spec: package.spec(),
            solvers,
            available_bytes: None,
            check: None,
        })
    }

    /// Replaces the download location and the expected archive (tests and mirrors).
    #[must_use]
    pub fn with_source(mut self, base_url: impl Into<String>, spec: PackageSpec) -> Self {
        let mut base_url = base_url.into();
        if !base_url.ends_with('/') {
            base_url.push('/');
        }
        self.base_url = base_url;
        self.spec = spec;
        self
    }

    /// Refuses to start when the volume has less free space than the installation needs.
    #[must_use]
    pub fn with_available_space(mut self, bytes: u64) -> Self {
        self.available_bytes = Some(bytes);
        self
    }

    /// Opens the extracted index before it is moved into place.
    #[must_use]
    pub fn with_index_check(mut self, check: IndexCheck) -> Self {
        self.check = Some(check);
        self
    }

    /// The archive this installer expects.
    #[must_use]
    pub fn spec(&self) -> &PackageSpec {
        &self.spec
    }

    /// Runs the installation. Never blocks the calling runtime thread: file work runs on the
    /// blocking pool. Cancelling keeps the partial download, which the next run resumes.
    pub async fn run(
        &self,
        cancel: &CancellationToken,
        progress: ProgressFn,
    ) -> Result<InstalledPackage, InstallError> {
        let spec = self.spec.clone();
        let package = spec.package;
        let solvers = self.solvers.clone();
        let (installed, prerequisite, partial) = blocking(cancel, {
            let solvers = solvers.clone();
            move || {
                fs::create_dir_all(&solvers).map_err(io_err("create solver directory"))?;
                let partial =
                    fs::metadata(archive_part(&solvers, &spec)).map_or(0, |meta| meta.len());
                Ok((
                    detect(&solvers, package),
                    package.requires().map(|needed| detect(&solvers, needed)),
                    partial,
                ))
            }
        })
        .await?;
        if let Some(installed) = installed {
            return Ok(installed);
        }
        if let Some(None) = prerequisite {
            return Err(InstallError::Requires {
                package,
                requires: package.requires().unwrap_or(package),
            });
        }
        let spec = &self.spec;
        let needed = spec
            .archive_bytes
            .saturating_sub(partial.min(spec.archive_bytes))
            .saturating_add(spec.unpacked_bytes)
            .saturating_add(SPACE_MARGIN);
        if let Some(available) = self.available_bytes
            && available < needed
        {
            return Err(InstallError::NoSpace { needed, available });
        }
        progress(InstallProgress {
            phase: InstallPhase::Download,
            bytes: partial.min(spec.archive_bytes),
            total: spec.archive_bytes,
        });
        self.check_release(cancel).await?;
        let part = archive_part(&solvers, spec);
        self.download(&part, cancel, &progress).await?;
        let verify = {
            let part = part.clone();
            let spec = spec.clone();
            let cancel = cancel.clone();
            let progress = Arc::clone(&progress);
            move || verify(&part, &spec, &cancel, &progress)
        };
        blocking(cancel, verify).await?;
        let check = self.check;
        let finish = {
            let spec = spec.clone();
            let cancel = cancel.clone();
            let progress = Arc::clone(&progress);
            move || unpack(&solvers, &part, &spec, check, &cancel, &progress)
        };
        blocking(cancel, finish).await
    }

    async fn check_release(&self, cancel: &CancellationToken) -> Result<(), InstallError> {
        let url = format!("{}{RELEASE_RECORD}", self.base_url);
        let request = self.client.get(&url).send();
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(InstallError::Cancelled),
            response = request => response.map_err(|error| InstallError::Http(error.to_string()))?,
        };
        if !response.status().is_success() {
            return Err(InstallError::Http(format!(
                "{RELEASE_RECORD}: HTTP {}",
                response.status()
            )));
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(InstallError::Cancelled),
            chunk = stream.next() => chunk,
        } {
            let chunk = chunk.map_err(|error| InstallError::Http(error.to_string()))?;
            if body.len() + chunk.len() > MAX_RELEASE_RECORD {
                return Err(InstallError::Release("record too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        let record: ReleaseRecord = serde_json::from_slice(&body)
            .map_err(|error| InstallError::Release(error.to_string()))?;
        let spec = &self.spec;
        let artifact = record
            .artifacts
            .iter()
            .find(|artifact| artifact.bundle_id == spec.bundle_id)
            .ok_or_else(|| InstallError::Release(format!("{} is not listed", spec.bundle_id)))?;
        if artifact.archive != spec.archive
            || artifact.bytes != spec.archive_bytes
            || !artifact.sha256.eq_ignore_ascii_case(&spec.sha256)
        {
            return Err(InstallError::Release(format!(
                "{} lists a different archive, size or checksum",
                spec.bundle_id
            )));
        }
        Ok(())
    }

    async fn download(
        &self,
        part: &Path,
        cancel: &CancellationToken,
        progress: &ProgressFn,
    ) -> Result<(), InstallError> {
        let total = self.spec.archive_bytes;
        let mut have = match tokio::fs::metadata(part).await {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(io_err("inspect partial download")(error)),
        };
        if have > total {
            have = 0;
        }
        if have == total {
            return Ok(());
        }
        let url = format!("{}{}", self.base_url, self.spec.archive);
        let mut request = self.client.get(&url);
        if have > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(InstallError::Cancelled),
            response = request.send() => response.map_err(|error| InstallError::Http(error.to_string()))?,
        };
        let append = match response.status() {
            reqwest::StatusCode::PARTIAL_CONTENT if have > 0 => {
                let range = response
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                if !range.starts_with(&format!("bytes {have}-")) {
                    return Err(InstallError::Http(format!(
                        "unexpected Content-Range {range:?}"
                    )));
                }
                true
            }
            reqwest::StatusCode::OK => {
                have = 0;
                false
            }
            status => {
                return Err(InstallError::Http(format!(
                    "{}: HTTP {status}",
                    self.spec.archive
                )));
            }
        };
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(part)
            .await
            .map_err(io_err("open partial download"))?;
        let mut file = tokio::io::BufWriter::with_capacity(COPY_BUFFER, file);
        let mut stream = response.bytes_stream();
        let result = loop {
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => break Err(InstallError::Cancelled),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else {
                break Ok(());
            };
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => break Err(InstallError::Http(error.to_string())),
            };
            if have + chunk.len() as u64 > total {
                break Err(InstallError::Archive(
                    "the download is larger than the pinned archive".into(),
                ));
            }
            if let Err(error) = file.write_all(&chunk).await {
                break Err(io_err("write download")(error));
            }
            have += chunk.len() as u64;
            progress(InstallProgress {
                phase: InstallPhase::Download,
                bytes: have,
                total,
            });
        };
        // Keep what arrived for a resume, also after a cancellation or a dropped connection.
        file.flush().await.map_err(io_err("write download"))?;
        file.into_inner()
            .sync_all()
            .await
            .map_err(io_err("write download"))?;
        result?;
        if have == total {
            Ok(())
        } else {
            Err(InstallError::Http(format!(
                "the connection closed after {have} of {total} bytes; install again to resume"
            )))
        }
    }
}

async fn blocking<T: Send + 'static>(
    cancel: &CancellationToken,
    work: impl FnOnce() -> Result<T, InstallError> + Send + 'static,
) -> Result<T, InstallError> {
    let result = tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| InstallError::Io {
            stage: "background task",
            source: io::Error::other(error.to_string()),
        })?;
    if matches!(result, Err(InstallError::Cancelled)) || cancel.is_cancelled() && result.is_err() {
        return Err(InstallError::Cancelled);
    }
    result
}

fn verify(
    part: &Path,
    spec: &PackageSpec,
    cancel: &CancellationToken,
    progress: &ProgressFn,
) -> Result<(), InstallError> {
    let mut file = File::open(part).map_err(io_err("open download"))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; COPY_BUFFER];
    let mut done = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(InstallError::Cancelled);
        }
        let read = file.read(&mut buffer).map_err(io_err("read download"))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        done += read as u64;
        progress(InstallProgress {
            phase: InstallPhase::Verify,
            bytes: done,
            total: spec.archive_bytes,
        });
    }
    let actual = hex::encode(hash.finalize());
    if done != spec.archive_bytes || !actual.eq_ignore_ascii_case(&spec.sha256) {
        drop(file);
        fs::remove_file(part).map_err(io_err("delete corrupt download"))?;
        return Err(InstallError::Checksum {
            expected: spec.sha256.clone(),
            actual,
        });
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn unpack(
    solvers: &Path,
    part: &Path,
    spec: &PackageSpec,
    check: Option<IndexCheck>,
    cancel: &CancellationToken,
    progress: &ProgressFn,
) -> Result<InstalledPackage, InstallError> {
    let target = spec.package.directory(solvers);
    if target.exists() {
        return match detect(solvers, spec.package) {
            Some(installed) => Ok(installed),
            None => Err(InstallError::Occupied(target)),
        };
    }
    let stage = staging_dir(&target);
    match fs::remove_dir_all(&stage) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_err("remove stale staging directory")(error)),
    }
    fs::create_dir(&stage).map_err(io_err("create staging directory"))?;
    let result = extract(part, &stage, spec, cancel, progress).and_then(|()| {
        progress(InstallProgress {
            phase: InstallPhase::Finalize,
            bytes: 0,
            total: 1,
        });
        if !index_files_present(&stage) {
            return Err(InstallError::Archive("index files are missing".into()));
        }
        if let Some(check) = check {
            check(&stage).map_err(InstallError::Index)?;
        }
        let marker = InstallMarker {
            package: spec.package.name().to_owned(),
            bundle_id: spec.bundle_id.clone(),
            sha256: spec.sha256.to_ascii_lowercase(),
            installed_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        };
        let bytes = serde_json::to_vec_pretty(&marker)
            .map_err(|error| io_err("encode marker")(io::Error::other(error)))?;
        let mut file = File::create_new(stage.join(MARKER)).map_err(io_err("write marker"))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(io_err("write marker"))?;
        // Windows refuses to rename a directory with an open file inside.
        drop(file);
        fs::rename(&stage, &target).map_err(io_err("move index into place"))
    });
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }
    // The archive is no longer needed once the index is in place.
    let _ = fs::remove_file(part);
    detect(solvers, spec.package)
        .ok_or_else(|| InstallError::Index("the installed index is incomplete".into()))
}

fn extract(
    part: &Path,
    stage: &Path,
    spec: &PackageSpec,
    cancel: &CancellationToken,
    progress: &ProgressFn,
) -> Result<(), InstallError> {
    let file = File::open(part).map_err(io_err("open archive"))?;
    let limit = spec.unpacked_bytes.saturating_add(EXTRACT_SLACK);
    let mut archive =
        tar::Archive::new(GzDecoder::new(BufReader::with_capacity(COPY_BUFFER, file)));
    let invalid = |error: io::Error| InstallError::Archive(error.to_string());
    let mut written = 0u64;
    let mut buffer = vec![0; COPY_BUFFER];
    for (count, entry) in archive.entries().map_err(invalid)?.enumerate() {
        if count >= MAX_ENTRIES {
            return Err(InstallError::Archive("too many entries".into()));
        }
        let mut entry = entry.map_err(invalid)?;
        let path = entry.path().map_err(invalid)?.into_owned();
        let mut parts = path.components();
        let root = match parts.next() {
            Some(Component::Normal(root)) if root.to_str() == Some(spec.bundle_id.as_str()) => root,
            _ => {
                return Err(InstallError::Archive(format!(
                    "unexpected entry {}",
                    path.display()
                )));
            }
        };
        let kind = entry.header().entry_type();
        let name = match (parts.next(), parts.next()) {
            (None, None) if kind.is_dir() => continue,
            (Some(Component::Normal(name)), None) if kind.is_file() => name,
            _ => {
                return Err(InstallError::Archive(format!(
                    "unexpected entry {}",
                    path.display()
                )));
            }
        };
        let _ = root;
        let name = name
            .to_str()
            .filter(|name| valid_name(name))
            .ok_or_else(|| InstallError::Archive(format!("invalid file name {}", path.display())))?
            .to_owned();
        let out = File::create_new(stage.join(&name)).map_err(io_err("create index file"))?;
        let mut out = BufWriter::with_capacity(COPY_BUFFER, out);
        loop {
            if cancel.is_cancelled() {
                return Err(InstallError::Cancelled);
            }
            let read = entry.read(&mut buffer).map_err(invalid)?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > limit {
                return Err(InstallError::Archive(
                    "the archive unpacks to more data than expected".into(),
                ));
            }
            out.write_all(&buffer[..read])
                .map_err(io_err("write index file"))?;
            progress(InstallProgress {
                phase: InstallPhase::Extract,
                bytes: written.min(spec.unpacked_bytes),
                total: spec.unpacked_bytes,
            });
        }
        out.into_inner()
            .map_err(|error| io_err("write index file")(error.into_error()))?
            .sync_all()
            .map_err(io_err("write index file"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
