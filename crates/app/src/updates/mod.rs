// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! New versions of Ferrosky: looking for them, and installing one after a confirmation.
//!
//! [`feed`] reads the signed release, [`installation`] knows how Ferrosky came onto this
//! computer. Where the daemon runs as a service from a Linux package, [`helper`] installs the
//! update for it, because the daemon itself has no rights to do so. In every other installation
//! the desktop app or `ferrosky update` does it with the rights of the person in front of it.

pub mod feed;
pub mod helper;
pub mod installation;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_proto::update::{
    UpdateChangesDto, UpdateChannel, UpdateMethod, UpdateOutcome, UpdateReleaseDto,
    UpdateResultDto, UpdateStateDto,
};
use jiff::Timestamp;
use parking_lot::Mutex;
use semver::Version;
use serde::{Deserialize, Serialize};

pub use feed::{Channel, Release, ReleaseSource, UpdateError};
use helper::{Phase, Places, Request, State, Step};
use installation::Installation;

use crate::core::CoreHandle;
use crate::jobs::{JobError, JobOutcome, JobSnapshot, JobSpec};

/// Job kind of an update.
pub const JOB: &str = "update.install";
/// How often the daily check looks whether a day has passed.
const TICK: Duration = Duration::from_mins(30);
/// The first look after a start.
const FIRST: Duration = Duration::from_secs(90);
const DAY: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);
/// How long the helper may take to start working on a request.
const ANSWER: Duration = Duration::from_secs(30);

/// The version of this program.
///
/// # Panics
/// Never: Cargo only accepts valid versions.
#[must_use]
pub fn installed_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version::new(0, 0, 0))
}

/// What is kept in `<data>/updates.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Kept {
    /// Look once a day.
    daily: bool,
    /// Which releases are offered. Absent until somebody chooses: it then follows the version.
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<Channel>,
    /// The last look that worked.
    checked_at: Option<Timestamp>,
    /// What it found.
    latest: Option<Release>,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            daily: true,
            channel: None,
            checked_at: None,
            latest: None,
        }
    }
}

struct Inner {
    kept: Kept,
    /// Reason id of the last look, when it failed.
    error: Option<&'static str>,
}

/// The update service of the daemon.
pub struct Updates {
    source: Option<ReleaseSource>,
    file: PathBuf,
    places: Places,
    /// The daemon was started by the service manager of the computer.
    service: bool,
    installation: Installation,
    inner: Mutex<Inner>,
    one: tokio::sync::Mutex<()>,
    changed: Emitter<()>,
}

impl Updates {
    /// Read what is kept.
    #[must_use]
    pub fn open(
        source: Option<ReleaseSource>,
        data: &Path,
        service: bool,
        changed: Emitter<()>,
    ) -> Self {
        let file = data.join("updates.json");
        let kept = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            source,
            file,
            places: Places::default(),
            service,
            installation: Installation::detect(),
            inner: Mutex::new(Inner { kept, error: None }),
            one: tokio::sync::Mutex::new(()),
            changed,
        }
    }

    /// Who can install an update here. Asks systemd, so it blocks.
    fn method(&self) -> UpdateMethod {
        match self.installation {
            Installation::Deb | Installation::Pacman
                if self.service && active(helper::LISTENER) =>
            {
                UpdateMethod::Daemon
            }
            Installation::Deb | Installation::Pacman => UpdateMethod::Command,
            Installation::Msi if self.service => UpdateMethod::Command,
            Installation::Msi | Installation::AppImage(_) | Installation::Dmg => {
                UpdateMethod::DesktopApp
            }
            Installation::Other => UpdateMethod::Manual,
        }
    }

    /// The state for clients (blocking).
    #[must_use]
    pub fn describe(&self) -> UpdateStateDto {
        let method = self.method();
        let last = State::read(&self.places.state).filter(|_| method == UpdateMethod::Daemon);
        let installed = installed_version();
        let inner = self.inner.lock();
        UpdateStateDto {
            installed_version: installed.to_string(),
            configured: self.source.is_some(),
            daily: inner.kept.daily,
            channel: Some(match inner.kept.channel.unwrap_or_default() {
                Channel::Stable => UpdateChannel::Stable,
                Channel::Beta => UpdateChannel::Beta,
            }),
            checked_at: inner.kept.checked_at.map(ferrosky_proto::Timestamp),
            check_error: inner.error.map(str::to_owned),
            method,
            available: inner
                .kept
                .latest
                .as_ref()
                .filter(|_| self.source.is_some())
                .filter(|release| release.is_newer_than(&installed))
                .map(|release| self.release_dto(release, &installed)),
            last: last.and_then(|state| result_dto(&state)),
        }
    }

    fn release_dto(&self, release: &Release, installed: &Version) -> UpdateReleaseDto {
        let size = self
            .installation
            .format()
            .and_then(|format| {
                release
                    .packages_for(format, &self.installation.components())
                    .ok()
            })
            .map(|packages| packages.iter().map(|package| package.size).sum());
        UpdateReleaseDto {
            version: release.version.to_string(),
            published: ferrosky_proto::Timestamp(release.published),
            size_bytes: size,
            page: self
                .source
                .as_ref()
                .map(|source| format!("{}/tag/v{}", source.page(), release.version)),
            changes: release
                .changes_since(installed)
                .into_iter()
                .map(|change| UpdateChangesDto {
                    version: change.version.to_string(),
                    notes: change.notes,
                })
                .collect(),
        }
    }

    /// Look for a new version now.
    ///
    /// # Errors
    /// The release cannot be read. What was known before stays.
    pub async fn check(&self) -> Result<(), UpdateError> {
        let source = self.source.as_ref().ok_or(UpdateError::NoSource)?;
        let _one = self.one.lock().await;
        let channel = self.inner.lock().kept.channel.unwrap_or_default();
        let found = match source.client() {
            Ok(http) => source.latest(&http, channel).await,
            Err(error) => Err(error),
        };
        let result = match found {
            Ok(release) => {
                let mut inner = self.inner.lock();
                inner.error = None;
                inner.kept.checked_at = Some(Timestamp::now());
                inner.kept.latest = release;
                Ok(())
            }
            Err(error) => {
                self.inner.lock().error = Some(error.reason());
                Err(error)
            }
        };
        if result.is_ok() {
            self.keep().await?;
        }
        self.changed.emit(());
        result
    }

    /// Switch the daily look on or off.
    ///
    /// # Errors
    /// The choice could not be stored; it counts until the next start.
    pub async fn set_daily(&self, daily: bool) -> std::io::Result<()> {
        let _one = self.one.lock().await;
        self.inner.lock().kept.daily = daily;
        self.keep().await?;
        self.changed.emit(());
        Ok(())
    }

    /// Choose which releases are offered. `true` when that is another choice than before; what was
    /// found before is then forgotten.
    ///
    /// # Errors
    /// The choice could not be stored; it counts until the next start.
    pub async fn set_channel(&self, channel: Channel) -> std::io::Result<bool> {
        let _one = self.one.lock().await;
        {
            let kept = &mut self.inner.lock().kept;
            let before = kept.channel.replace(channel).unwrap_or_default();
            if before == channel {
                return Ok(false);
            }
            kept.latest = None;
            kept.checked_at = None;
        }
        self.keep().await?;
        self.changed.emit(());
        Ok(true)
    }

    async fn keep(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.inner.lock().kept)?;
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || crate::paths::atomic_write(&file, &bytes))
            .await
            .map_err(std::io::Error::other)?
    }

    fn due(&self) -> bool {
        let kept = &self.inner.lock().kept;
        kept.daily
            && kept
                .checked_at
                .is_none_or(|at| Timestamp::now().duration_since(at).abs() >= DAY)
    }

    /// Look once a day while the daemon runs.
    pub(crate) fn spawn_daily(self: &Arc<Self>, stop: CancellationToken) {
        // A build for development or tests asks only when somebody presses the button.
        if self.source.is_none() || cfg!(debug_assertions) {
            return;
        }
        let updates = self.clone();
        tokio::spawn(async move {
            let mut wait = FIRST;
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(wait) => wait = TICK,
                }
                if updates.due()
                    && let Err(error) = updates.check().await
                {
                    // An observatory without internet is nothing special.
                    tracing::debug!(%error, "no look at the releases today");
                }
            }
        });
    }
}

/// Hand a checked file to the installer of the system, which asks for the rights it needs.
/// `relaunch` brings the desktop app back afterwards (Windows).
///
/// # Errors
/// The installer cannot be started.
pub fn open_installer(file: &Path, relaunch: bool) -> std::io::Result<()> {
    use std::process::Command;
    if cfg!(windows) {
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .ok_or_else(|| std::io::Error::other("SystemRoot is not set"))?;
        let mut command = Command::new(system.join("System32").join("msiexec.exe"));
        command.arg("/i").arg(file).args(["/passive", "/norestart"]);
        if relaunch {
            command.arg("RELAUNCH=1");
        }
        command.spawn().map(drop)
    } else if cfg!(target_os = "macos") {
        Command::new("/usr/bin/open").arg(file).spawn().map(drop)
    } else {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// A systemd unit is active, or starting: a unit that works through a task is "activating".
fn active(unit: &str) -> bool {
    cfg!(target_os = "linux")
        && std::process::Command::new("systemctl")
            .args(["show", "--property=ActiveState", "--value", unit])
            .output()
            .is_ok_and(|output| {
                matches!(
                    String::from_utf8_lossy(&output.stdout).trim(),
                    "active" | "activating"
                )
            })
}

/// The end of the last update. One that stopped in the middle, for example by a power failure,
/// has failed.
fn result_dto(state: &State) -> Option<UpdateResultDto> {
    let outcome = match state.phase {
        Phase::Installed => UpdateOutcome::Installed,
        Phase::WentBack => UpdateOutcome::WentBack,
        Phase::Failed => UpdateOutcome::Failed,
        Phase::Installing if !active(helper::WORKER) => UpdateOutcome::Failed,
        Phase::Downloading | Phase::Downloaded | Phase::Installing | Phase::Cancelled => {
            return None;
        }
    };
    Some(UpdateResultDto {
        outcome,
        version: state.version.to_string(),
        from: state.from.to_string(),
        reason: state.reason.clone(),
        message: state.message.clone(),
        at: ferrosky_proto::Timestamp(state.at),
    })
}

impl CoreHandle {
    /// What the equipment is doing that an update or a restart would interrupt, also that of the
    /// instances this one has started.
    #[must_use]
    pub fn busy_with(&self) -> Option<&'static str> {
        self.own_work().or_else(|| {
            self.instances()
                .others_busy()
                .then_some("another instance on this computer is working")
        })
    }

    /// What the equipment of this instance is doing.
    #[must_use]
    pub fn own_work(&self) -> Option<&'static str> {
        let imaging = self.imaging().state().borrow().clone();
        let guiding = self.guider().status().state;
        if imaging.busy || imaging.save_queue_len > 0 {
            Some("an exposure is running or being saved")
        } else if guiding.is_guiding() || guiding == ferrosky_guiding::GuiderState::Calibrating {
            Some("guiding is running")
        } else if self
            .jobs()
            .list(None, None)
            .iter()
            // A connection being made is lost without harm.
            .any(|job| !job.state.is_finished() && job.kind != JOB && job.kind != "device.connect")
        {
            Some("a task is running")
        } else {
            None
        }
    }

    /// Install the offered version after the user has confirmed it. The daemon stops and starts
    /// again on the way; the job of the caller ends with it.
    ///
    /// # Errors
    /// The version is not offered, the equipment is working, or this installation is updated in
    /// another way.
    pub async fn install_update(&self, version: &str) -> Result<JobSnapshot, UpdateError> {
        if self.instances().is_child() {
            return Err(UpdateError::NotSupported);
        }
        let updates = self.updates().clone();
        let looked = updates.clone();
        let method = tokio::task::spawn_blocking(move || looked.method())
            .await
            .map_err(std::io::Error::other)?;
        if method != UpdateMethod::Daemon {
            return Err(UpdateError::NotSupported);
        }
        let offered = updates
            .inner
            .lock()
            .kept
            .latest
            .as_ref()
            .filter(|release| release.is_newer_than(&installed_version()))
            .map(|release| release.version.clone())
            .filter(|offered| offered.to_string() == version)
            .ok_or_else(|| UpdateError::NotOffered(version.to_owned()))?;
        if let Some(work) = self.busy_with() {
            return Err(UpdateError::Busy(work));
        }
        if let Some(job) = self
            .jobs()
            .list(None, Some(JOB))
            .into_iter()
            .find(|job| !job.state.is_finished())
        {
            return Ok(job);
        }
        let core = self.clone();
        let spec = JobSpec {
            kind: JOB,
            resources: Vec::new(),
            preempt: false,
        };
        self.jobs()
            .spawn(spec, move |ctx| async move {
                let progress = |fraction, message: &str| ctx.progress(fraction, Some(message));
                match core.run_update(&offered, &ctx.token, &progress).await {
                    Ok(()) => JobOutcome::Succeeded(serde_json::json!({
                        "version": offered.to_string(),
                    })),
                    Err(UpdateError::Cancelled) => JobOutcome::Cancelled,
                    Err(error) => JobOutcome::Failed {
                        kind: error.kind(),
                        message: error.to_string(),
                        extra: serde_json::Map::new(),
                    }
                    .with_reason(error.reason(), []),
                }
            })
            .map_err(|error| match error {
                JobError::ShuttingDown => UpdateError::Busy("Ferrosky is stopping"),
                other => UpdateError::Install(other.to_string()),
            })
    }

    async fn run_update(
        &self,
        version: &Version,
        cancel: &CancellationToken,
        progress: &(dyn Fn(Option<f64>, &str) + Sync),
    ) -> Result<(), UpdateError> {
        let updates = self.updates();
        updates
            .ask(Step::Download, version, cancel, progress)
            .await?;
        // The download takes minutes; someone may have started to work in between. The packages
        // stay, so the next try is quick.
        if let Some(work) = self.busy_with() {
            return Err(UpdateError::Busy(work));
        }
        if let Err(error) = self.profiles().flush().await {
            tracing::warn!(%error, "profiles not flushed before the update");
        }
        updates
            .ask(Step::Install, version, &CancellationToken::new(), progress)
            .await
    }
}

impl Updates {
    /// Send a request to the helper and follow it to its end.
    async fn ask(
        &self,
        step: Step,
        version: &Version,
        cancel: &CancellationToken,
        progress: &(dyn Fn(Option<f64>, &str) + Sync),
    ) -> Result<(), UpdateError> {
        let asked = Timestamp::now();
        let request = Request {
            step,
            version: version.clone(),
        };
        let bytes = serde_json::to_vec(&request).map_err(std::io::Error::other)?;
        crate::paths::atomic_write(&self.places.request, &bytes)?;
        let (mut answered, started) = (false, tokio::time::Instant::now());
        let mut stopping = false;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if cancel.is_cancelled() && !stopping {
                stopping = true;
                crate::paths::atomic_write(&self.places.cancel, b"")?;
            }
            // Reports from before the request belong to an earlier update.
            let state = State::read(&self.places.state)
                .filter(|state| state.at >= asked && state.version == *version);
            let Some(state) = state else {
                if !answered && started.elapsed() > ANSWER {
                    let _ = std::fs::remove_file(&self.places.request);
                    return Err(UpdateError::Install(
                        "the update service of this computer did not answer".to_owned(),
                    ));
                }
                continue;
            };
            answered = true;
            let message = state.message.clone().unwrap_or_default();
            match state.phase {
                Phase::Downloading => progress(state.fraction.map(|f| f * 0.9), "downloading"),
                Phase::Installing => progress(Some(0.95), "installing"),
                Phase::Downloaded if step == Step::Install => {}
                Phase::Downloaded | Phase::Installed => return Ok(()),
                Phase::Cancelled => return Err(UpdateError::Cancelled),
                Phase::WentBack => return Err(UpdateError::WentBack(message)),
                Phase::Failed => return Err(failure(state.reason.as_deref(), message, version)),
            }
        }
    }
}

/// The error behind a report of the helper, with the same reason id.
fn failure(reason: Option<&str>, message: String, version: &Version) -> UpdateError {
    match reason {
        Some("update-unreachable") => UpdateError::Unreachable(message),
        Some("update-refused") => UpdateError::Refused(message),
        Some("update-changed") => UpdateError::Changed(message),
        Some("update-not-offered") => UpdateError::NotOffered(version.to_string()),
        Some("update-no-package") => UpdateError::NoPackage,
        _ => UpdateError::Install(message),
    }
}
