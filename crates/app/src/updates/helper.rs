// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Replaces the packages of a Linux installation. Runs as root, apart from the daemon.
//!
//! The daemon has no rights to install anything. It writes a request, a systemd path unit starts
//! `ferrosky update service`, and that program does the rest without trusting the request: it
//! downloads the release itself, checks the signature with its own key, takes only a version that
//! is newer than the installed one, and only the version that the request names. The daemon reads
//! the progress from [`Places::state`].
//!
//! If the new version does not start, the packages of the old version and the settings saved
//! before the update come back.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use jiff::Timestamp;
use parking_lot::Mutex;
use semver::Version;
use serde::{Deserialize, Serialize};

use super::feed::{Package, Release, ReleaseSource, Result, UpdateError, check, download};

/// The path unit that listens for a request.
pub const LISTENER: &str = "ferrosky-update.path";
/// The unit that works on it.
pub const WORKER: &str = "ferrosky-update.service";
/// Time between two progress reports.
const REPORT: Duration = Duration::from_millis(500);

/// The files of the two sides.
#[derive(Clone, Debug)]
pub struct Places {
    /// Written by the daemon.
    pub request: PathBuf,
    /// Its existence stops a download. Written by the daemon.
    pub cancel: PathBuf,
    /// Written by the helper, readable for everyone.
    pub state: PathBuf,
    /// Packages, writable for root only.
    pub cache: PathBuf,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            request: "/run/ferrosky/update-request".into(),
            cancel: "/run/ferrosky/update-cancel".into(),
            state: "/var/lib/ferrosky-update/state.json".into(),
            cache: "/var/cache/ferrosky-update".into(),
        }
    }
}

/// What the daemon asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// Fetch and check the packages, install nothing.
    Download,
    /// Install the packages that were fetched.
    Install,
}

/// A request of the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    /// What to do.
    pub step: Step,
    /// The version that the user confirmed.
    pub version: Version,
}

/// Where an update is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Fetching the packages.
    Downloading,
    /// Ready to install.
    Downloaded,
    /// Replacing the packages.
    Installing,
    /// The new version runs.
    Installed,
    /// The new version did not start; the old one runs again.
    WentBack,
    /// Nothing was changed, or going back failed too.
    Failed,
    /// Stopped by the user during the download.
    Cancelled,
}

impl Phase {
    /// The helper is at work.
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(self, Self::Downloading | Self::Installing)
    }
}

/// Report of the helper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// The version to install.
    pub version: Version,
    /// The version it replaces.
    pub from: Version,
    /// Where the update is.
    pub phase: Phase,
    /// Part of the download that is done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    /// Reason id of a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What went wrong, in English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Time of this report.
    pub at: Timestamp,
}

impl State {
    /// The last report.
    #[must_use]
    pub fn read(file: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(file).ok()?).ok()
    }
}

/// The computer, as far as an update touches it. All calls block.
pub trait Host: Send + Sync {
    /// Units of the daemon that run now.
    fn running(&mut self) -> std::result::Result<Vec<String>, String>;
    /// Stop units.
    fn stop(&mut self, units: &[String]) -> std::result::Result<(), String>;
    /// Start units and wait until they say that they are ready.
    fn start(&mut self, units: &[String]) -> std::result::Result<(), String>;
    /// Save the settings.
    fn save(&mut self) -> std::result::Result<(), String>;
    /// Bring the saved settings back.
    fn restore(&mut self) -> std::result::Result<(), String>;
    /// Install packages in one go.
    fn install(&mut self, files: &[PathBuf]) -> std::result::Result<(), String>;
    /// The version is installed and the units keep running.
    fn verify(&mut self, units: &[String], version: &Version) -> std::result::Result<(), String>;
}

/// The helper.
pub struct Helper<H> {
    /// Its files.
    pub places: Places,
    /// Where releases come from.
    pub source: ReleaseSource,
    /// Format of the packages of this computer.
    pub format: &'static str,
    /// The installed packages.
    pub components: Vec<&'static str>,
    /// The installed version.
    pub installed: Version,
    /// The computer.
    pub host: H,
}

impl<H: Host> Helper<H> {
    /// Work on the request of the daemon.
    ///
    /// # Errors
    /// The request is unreadable, or the update failed; the state file says the same.
    pub async fn serve(&mut self) -> Result<()> {
        let Some(request) = self.take_request()? else {
            return Ok(());
        };
        match request.step {
            Step::Download => self.download(&request.version).await,
            Step::Install => self.install(&request.version),
        }
    }

    /// Read and delete the request. Deleted first, so that a damaged one cannot come back.
    fn take_request(&self) -> Result<Option<Request>> {
        use std::io::Read as _;
        let file = &self.places.request;
        // The directory belongs to the daemon: open nothing but an ordinary file.
        let plain = fs::symlink_metadata(file).is_ok_and(|data| data.is_file());
        let mut text = String::new();
        if plain {
            fs::File::open(file)?.take(4096).read_to_string(&mut text)?;
        }
        match fs::remove_file(file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        }
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| UpdateError::Refused("the request is not readable".to_owned()))
    }

    /// Fetch the packages of a version, and those of the installed version for the way back.
    ///
    /// # Errors
    /// The version is not offered, or a download failed. Nothing was changed.
    pub async fn download(&self, version: &Version) -> Result<()> {
        self.report(version, Phase::Downloading, Some(0.0), None);
        let cancel = CancellationToken::new();
        let work = self.fetch(version, &cancel);
        let watch = async {
            // An old wish to stop does not count.
            let _ = fs::remove_file(&self.places.cancel);
            loop {
                tokio::time::sleep(REPORT).await;
                if fs::remove_file(&self.places.cancel).is_ok() {
                    cancel.cancel();
                }
            }
        };
        let result = tokio::select! {
            result = work => result,
            () = watch => Err(UpdateError::Cancelled),
        };
        self.finish(version, Phase::Downloaded, result)
    }

    async fn fetch(&self, version: &Version, cancel: &CancellationToken) -> Result<()> {
        let http = self.source.client()?;
        let release = tokio::select! {
            release = self.source.release(&http, Some(version)) => match release {
                Err(UpdateError::Missing(_)) => {
                    return Err(UpdateError::NotOffered(version.to_string()));
                }
                release => release?,
            },
            () = cancel.cancelled() => return Err(UpdateError::Cancelled),
        };
        if !release.is_newer_than(&self.installed) {
            return Err(UpdateError::NotOffered(version.to_string()));
        }
        let packages = release.packages_for(self.format, &self.components)?;
        let last = Mutex::new(Instant::now());
        let progress = |fraction: f64| {
            let mut last = last.lock();
            if last.elapsed() >= REPORT {
                *last = Instant::now();
                self.report(version, Phase::Downloading, Some(fraction), None);
            }
        };
        self.keep(&release)?;
        let folder = self.places.cache.join(version.to_string());
        download(&http, &packages, &folder, cancel, &progress).await?;

        // The way back. A version that was never published has none.
        if self.kept(&self.installed).is_err() {
            match self.source.release(&http, Some(&self.installed)).await {
                Ok(old) => {
                    let packages = old.packages_for(self.format, &self.components)?;
                    let folder = self.places.cache.join(self.installed.to_string());
                    download(&http, &packages, &folder, cancel, &|_| {}).await?;
                    self.keep(&old)?;
                }
                Err(error) => {
                    tracing::warn!(%error, "no packages of the installed version to go back to");
                }
            }
        }
        Ok(())
    }

    fn keep(&self, release: &Release) -> Result<()> {
        let folder = self.places.cache.join(release.version.to_string());
        let text = serde_json::to_vec(release).map_err(std::io::Error::other)?;
        write(&folder.join(super::feed::FEED), &text)?;
        Ok(())
    }

    /// The checked packages of a version in the cache.
    fn kept(&self, version: &Version) -> Result<Vec<PathBuf>> {
        let folder = self.places.cache.join(version.to_string());
        let text = fs::read(folder.join(super::feed::FEED))?;
        let release: Release = serde_json::from_slice(&text).map_err(std::io::Error::other)?;
        let packages = release.packages_for(self.format, &self.components)?;
        let file = |package: &Package| {
            let file = folder.join(&package.name);
            if check(&file, package) {
                Ok(file)
            } else {
                Err(UpdateError::Changed(package.name.clone()))
            }
        };
        packages.iter().map(file).collect()
    }

    /// Install the fetched packages of a version.
    ///
    /// # Errors
    /// It failed. The state says whether the old version runs again.
    pub fn install(&mut self, version: &Version) -> Result<()> {
        self.report(version, Phase::Installing, None, None);
        let result = self.replace(version);
        if result.is_ok() {
            self.tidy(version);
        }
        self.finish(version, Phase::Installed, result)
    }

    fn replace(&mut self, version: &Version) -> Result<()> {
        if !version.cmp_precedence(&self.installed).is_gt() {
            return Err(UpdateError::NotOffered(version.to_string()));
        }
        let new = self.kept(version)?;
        let old = self.kept(&self.installed).ok();
        let failed = UpdateError::Install;
        let units = self.host.running().map_err(failed)?;
        let ready = self.host.stop(&units).and_then(|()| self.host.save());
        if let Err(error) = ready {
            // Nothing is installed yet.
            let _ = self.host.start(&units);
            return Err(failed(error));
        }
        let new = self
            .host
            .install(&new)
            .and_then(|()| self.host.start(&units))
            .and_then(|()| self.host.verify(&units, version));
        let Err(error) = new else {
            return Ok(());
        };
        tracing::error!(%version, %error, "the new version does not work");
        let Some(old) = old else {
            let _ = self.host.start(&units);
            return Err(failed(error));
        };
        let _ = self.host.stop(&units);
        let installed = self.installed.clone();
        let back = self
            .host
            .install(&old)
            .and_then(|()| self.host.restore())
            .and_then(|()| self.host.start(&units))
            .and_then(|()| self.host.verify(&units, &installed));
        match back {
            Ok(()) => Err(UpdateError::WentBack(error)),
            Err(back) => Err(failed(format!("{error}; going back failed too: {back}"))),
        }
    }

    /// Keep only the packages of the version that runs now: the way back from the next one.
    fn tidy(&self, version: &Version) {
        let keep = version.to_string();
        for entry in fs::read_dir(&self.places.cache)
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.file_name().to_str() != Some(&keep) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn finish(&self, version: &Version, done: Phase, result: Result<()>) -> Result<()> {
        let phase = match &result {
            Ok(()) => done,
            Err(UpdateError::WentBack(_)) => Phase::WentBack,
            Err(UpdateError::Cancelled) => Phase::Cancelled,
            Err(_) => Phase::Failed,
        };
        self.report(version, phase, None, result.as_ref().err());
        result
    }

    fn report(
        &self,
        version: &Version,
        phase: Phase,
        fraction: Option<f64>,
        error: Option<&UpdateError>,
    ) {
        let state = State {
            version: version.clone(),
            from: self.installed.clone(),
            phase,
            fraction,
            reason: error.map(|error| error.reason().to_owned()),
            message: error.map(ToString::to_string),
            at: Timestamp::now(),
        };
        let written = serde_json::to_vec(&state)
            .map_err(std::io::Error::other)
            .and_then(|text| write(&self.places.state, &text));
        if let Err(error) = written {
            tracing::warn!(%error, "the state of the update is not written");
        }
    }
}

/// Replace a file that everyone may read.
fn write(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::paths::atomic_write(file, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(file, fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}
