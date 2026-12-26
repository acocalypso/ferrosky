// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The signed description of a release, and checked downloads.
//!
//! A release on GitHub carries [`FEED`] beside its packages, and `FEED.minisig` with the
//! signature. Nothing of the feed is read before the signature has been checked, and every
//! package must have the size and SHA-256 that the feed names.

use std::path::Path;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::ErrorKind;
use ferrosky_plugin_meta::verify_signature;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

/// The releases of Ferrosky.
pub const OFFICIAL_RELEASES: &str = "https://github.com/acocalypso/ferrosky/releases";
/// The key that signs them. `None` until the first public release: there is no update without it.
pub const OFFICIAL_KEY: Option<&str> = None;
/// Name of the feed in every release.
pub const FEED: &str = "ferrosky-release.json";
/// The `schemaVersion` this program reads.
pub const SCHEMA: u32 = 1;

const MAX_FEED: u64 = 1024 * 1024;
const MAX_SIGNATURE: u64 = 16 * 1024;
const MAX_PACKAGE: u64 = 1024 * 1024 * 1024;

/// Why an update did not happen.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// This build has no release source.
    #[error("this build of Ferrosky has no release source")]
    NoSource,
    /// The computer that serves the releases did not answer as expected.
    #[error("the releases cannot be read: {0}")]
    Unreachable(String),
    /// The signature or the content of the feed is wrong.
    #[error("the release was refused: {0}")]
    Refused(String),
    /// A package does not match the feed.
    #[error("{0} does not match the release and was deleted")]
    Changed(String),
    /// The version is not offered (any more).
    #[error("version {0} is not offered")]
    NotOffered(String),
    /// The release has no package for this installation.
    #[error("the release has no package for this installation")]
    NoPackage,
    /// Ferrosky cannot update itself in this installation.
    #[error("Ferrosky cannot update itself in this installation")]
    NotSupported,
    /// The equipment is working.
    #[error("Ferrosky is working: {0}")]
    Busy(&'static str),
    /// Installing failed; the previous version runs again.
    #[error("the new version did not start; the previous one runs again: {0}")]
    WentBack(String),
    /// Installing failed.
    #[error("installing failed: {0}")]
    Install(String),
    /// A file could not be written or read.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// Stopped by the user.
    #[error("cancelled")]
    Cancelled,
}

impl UpdateError {
    /// Stable reason id.
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NoSource => "update-no-source",
            Self::Unreachable(_) => "update-unreachable",
            Self::Refused(_) => "update-refused",
            Self::Changed(_) => "update-changed",
            Self::NotOffered(_) => "update-not-offered",
            Self::NoPackage => "update-no-package",
            Self::NotSupported => "update-not-supported",
            Self::Busy(_) => "update-busy",
            Self::WentBack(_) => "update-went-back",
            Self::Install(_) => "update-install-failed",
            Self::Io(_) => "update-io",
            Self::Cancelled => "update-cancelled",
        }
    }

    /// Error category.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Unreachable(_) | Self::Io(_) => ErrorKind::Io,
            Self::Busy(_) | Self::NotOffered(_) => ErrorKind::Conflict,
            Self::NoSource | Self::NoPackage | Self::NotSupported => ErrorKind::NotSupported,
            _ => ErrorKind::Internal,
        }
    }
}

/// Result of this module.
pub type Result<T> = std::result::Result<T, UpdateError>;

/// The changes of one version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// The version.
    pub version: Version,
    /// Text in Markdown.
    pub notes: String,
}

/// One file of a release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Package {
    /// `ferrosky`, or `ferrosky-gui` where the desktop app is a package of its own.
    pub component: String,
    /// `linux`, `windows` or `macos`.
    pub os: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
    /// `deb`, `pacman`, `appimage`, `msi` or `dmg`.
    pub format: String,
    /// File name.
    pub name: String,
    /// Address.
    pub url: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 in lowercase hexadecimal digits.
    pub sha256: String,
}

/// A release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    /// Format of this document.
    pub schema_version: u32,
    /// The version.
    pub version: Version,
    /// When it was made.
    pub published: jiff::Timestamp,
    /// Changes of this and earlier versions, newest first.
    #[serde(default)]
    pub changes: Vec<Changes>,
    /// The files.
    pub packages: Vec<Package>,
}

impl Release {
    fn parse(bytes: &[u8]) -> std::result::Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Schema {
            schema_version: u32,
        }
        let error = |error: serde_json::Error| error.to_string();
        let schema: Schema = serde_json::from_slice(bytes).map_err(error)?;
        if schema.schema_version != SCHEMA {
            return Err(format!("format {} is unknown", schema.schema_version));
        }
        let release: Self = serde_json::from_slice(bytes).map_err(error)?;
        for package in &release.packages {
            let name = package.name.as_bytes();
            let plain = |b: &u8| b.is_ascii_alphanumeric() || b"._+~-".contains(b);
            if name.is_empty() || !name[0].is_ascii_alphanumeric() || !name.iter().all(plain) {
                return Err(format!("the file name {:?} is not allowed", package.name));
            }
            if package.size > MAX_PACKAGE {
                return Err(format!("{} is too large", package.name));
            }
        }
        Ok(release)
    }

    /// True when this release replaces `installed`. A stable version never moves to a preview.
    #[must_use]
    pub fn is_newer_than(&self, installed: &Version) -> bool {
        self.version.cmp_precedence(installed).is_gt()
            && (self.version.pre.is_empty() || !installed.pre.is_empty())
    }

    /// The changes since `installed`, newest first.
    #[must_use]
    pub fn changes_since(&self, installed: &Version) -> Vec<Changes> {
        self.changes
            .iter()
            .filter(|change| change.version.cmp_precedence(installed).is_gt())
            .cloned()
            .collect()
    }

    /// One file per component for this computer.
    ///
    /// # Errors
    /// A component is missing.
    pub fn packages_for(&self, format: &str, components: &[&str]) -> Result<Vec<Package>> {
        components
            .iter()
            .map(|component| {
                self.packages
                    .iter()
                    .find(|package| {
                        package.component == *component
                            && package.format == format
                            && package.os == std::env::consts::OS
                            && package.arch == std::env::consts::ARCH
                    })
                    .cloned()
                    .ok_or(UpdateError::NoPackage)
            })
            .collect()
    }
}

/// Where the releases are and who signs them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseSource {
    releases: String,
    key: String,
}

impl ReleaseSource {
    /// The configured source, else the official one. `None` when there is no key for it: an
    /// unsigned release is never used.
    #[must_use]
    pub fn configured(releases: Option<&str>, key: Option<&str>) -> Option<Self> {
        let (releases, key) = match (releases, key) {
            (None, key) => (OFFICIAL_RELEASES, key.or(OFFICIAL_KEY)?),
            (Some(releases), Some(key)) => (releases, key),
            (Some(releases), None) => {
                tracing::warn!(releases, "[updates] url needs key; updates are off");
                return None;
            }
        };
        Some(Self {
            releases: releases.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
        })
    }

    /// The source for a program without a configuration file. Only whoever controls the
    /// environment of the process can change it.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let read = |name| std::env::var(name).ok().filter(|text| !text.is_empty());
        Self::configured(
            read("FERROSKY_RELEASES").as_deref(),
            read("FERROSKY_RELEASES_KEY").as_deref(),
        )
    }

    /// The page with all releases.
    #[must_use]
    pub fn page(&self) -> &str {
        &self.releases
    }

    /// An HTTP client that follows a redirect only to another https address.
    ///
    /// # Errors
    /// TLS cannot be set up.
    pub fn client(&self) -> Result<reqwest::Client> {
        let local = reqwest::Url::parse(&self.releases).is_ok_and(|url| {
            url.host_str().is_some_and(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            })
        });
        let builder = reqwest::Client::builder()
            .user_agent(concat!("Ferrosky/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60));
        // Tests serve their releases on this computer.
        let builder = if local {
            builder.no_proxy()
        } else {
            builder.https_only(true)
        };
        builder
            .build()
            .map_err(|error| UpdateError::Unreachable(error.to_string()))
    }

    /// The latest release, or the one of a version.
    ///
    /// # Errors
    /// It cannot be read, or its signature or content is wrong.
    pub async fn release(
        &self,
        http: &reqwest::Client,
        version: Option<&Version>,
    ) -> Result<Release> {
        let feed = match version {
            None => format!("{}/latest/download/{FEED}", self.releases),
            Some(version) => format!("{}/download/v{version}/{FEED}", self.releases),
        };
        let bytes = read(http, &feed, MAX_FEED).await?;
        let signature = read(http, &format!("{feed}.minisig"), MAX_SIGNATURE).await?;
        let refused = |error: String| UpdateError::Refused(error);
        let signature = String::from_utf8(signature).map_err(|e| refused(e.to_string()))?;
        verify_signature(&bytes, &signature, &self.key).map_err(|e| refused(e.to_string()))?;
        let release = Release::parse(&bytes).map_err(refused)?;
        // A good signature on another release must not pass for the wanted one.
        if version.is_some_and(|version| *version != release.version) {
            return Err(refused(format!("it describes version {}", release.version)));
        }
        Ok(release)
    }
}

async fn get(http: &reqwest::Client, url: &str) -> Result<reqwest::Response> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|error| UpdateError::Unreachable(error.to_string()))?;
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(UpdateError::Unreachable(format!(
            "{url}: HTTP {}",
            response.status()
        )))
    }
}

async fn read(http: &reqwest::Client, url: &str, max: u64) -> Result<Vec<u8>> {
    let mut response = get(http, url).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| UpdateError::Unreachable(error.to_string()))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > max {
            return Err(UpdateError::Refused(format!("{url} is too large")));
        }
    }
    Ok(bytes)
}

/// Download the packages into `folder` and check them. A file that is there already and matches
/// is kept. `progress` gets the fraction of all bytes.
///
/// # Errors
/// A download failed or a file does not match.
pub async fn download(
    http: &reqwest::Client,
    packages: &[Package],
    folder: &Path,
    cancel: &CancellationToken,
    progress: &(dyn Fn(f64) + Sync),
) -> Result<Vec<std::path::PathBuf>> {
    tokio::fs::create_dir_all(folder).await?;
    let total: u64 = packages.iter().map(|package| package.size).sum();
    let mut before = 0;
    let mut files = Vec::new();
    for package in packages {
        let file = folder.join(&package.name);
        if !matches(&file, package).await {
            let step = |bytes: u64| progress((before + bytes) as f64 / total.max(1) as f64);
            tokio::select! {
                result = fetch(http, package, &file, &step) => result?,
                () = cancel.cancelled() => return Err(UpdateError::Cancelled),
            }
        }
        before += package.size;
        progress(before as f64 / total.max(1) as f64);
        files.push(file);
    }
    Ok(files)
}

async fn matches(file: &Path, package: &Package) -> bool {
    let (file, package) = (file.to_owned(), package.clone());
    tokio::task::spawn_blocking(move || check(&file, &package))
        .await
        .unwrap_or(false)
}

/// The file has the size and the SHA-256 of the package (blocking).
#[must_use]
pub fn check(file: &Path, package: &Package) -> bool {
    let read = || -> std::io::Result<bool> {
        let mut file = std::fs::File::open(file)?;
        if file.metadata()?.len() != package.size {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match std::io::Read::read(&mut file, &mut buffer)? {
                0 => break,
                read => hash.update(&buffer[..read]),
            }
        }
        Ok(hex::encode(hash.finalize()).eq_ignore_ascii_case(&package.sha256))
    };
    read().unwrap_or(false)
}

/// Deletes an unfinished download, also when the task is dropped in the middle.
struct Part(std::path::PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn fetch(
    http: &reqwest::Client,
    package: &Package,
    file: &Path,
    step: &(dyn Fn(u64) + Sync),
) -> Result<()> {
    let mut response = get(http, &package.url).await?;
    let mut name = file.as_os_str().to_owned();
    name.push(".part");
    let part = Part(name.into());
    let mut out = tokio::fs::File::create(&part.0).await?;
    let (mut hash, mut bytes) = (Sha256::new(), 0);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| UpdateError::Unreachable(error.to_string()))?
    {
        bytes += chunk.len() as u64;
        if bytes > package.size {
            return Err(UpdateError::Changed(package.name.clone()));
        }
        hash.update(&chunk);
        out.write_all(&chunk).await?;
        step(bytes);
    }
    out.sync_all().await?;
    drop(out);
    if bytes < package.size {
        return Err(UpdateError::Unreachable(format!(
            "{}: the download ended early",
            package.name
        )));
    }
    if !hex::encode(hash.finalize()).eq_ignore_ascii_case(&package.sha256) {
        return Err(UpdateError::Changed(package.name.clone()));
    }
    tokio::fs::rename(&part.0, file).await?;
    Ok(())
}
