// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The local desktop launcher rendezvous. GUI processes hold shared file locks, which the
//! operating system releases on exit. Only a desktop daemon watches these leases.

use crate::{CoreHandle, paths};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// Name reserved for the desktop daemon's per-run API credential.
pub const TOKEN_NAME: &str = "ferrosky-desktop-session";

/// Per-user files shared by the GUI and its own daemon.
#[derive(Clone)]
pub struct DesktopFiles {
    dir: PathBuf,
}

/// The loopback listener and credential published once the desktop daemon has bound.
#[derive(Serialize, Deserialize)]
pub struct DesktopEndpoint {
    /// Persistent identity of the daemon instance.
    pub instance_id: Uuid,
    /// PID of this daemon run.
    pub pid: u32,
    /// Bound IPv4 loopback endpoint.
    pub address: SocketAddrV4,
    /// Bearer token for the current desktop daemon run.
    pub token: String,
}

impl DesktopFiles {
    /// Desktop state belongs in the user config directory even if the data directory moves.
    pub fn from_config(config_file: &Path) -> io::Result<Self> {
        let parent = config_file
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| io::Error::other("desktop configuration has no parent directory"))?;
        Ok(Self {
            dir: parent.join(".desktop"),
        })
    }

    fn lease_file(&self) -> io::Result<File> {
        std::fs::create_dir_all(&self.dir)?;
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join("desktop.lock"))
    }

    /// Hold a shared lease until the GUI disconnects. A finishing daemon can briefly hold
    /// the exclusive lock, in which case return `None` and let the caller retry.
    pub fn try_lease(&self) -> io::Result<Option<File>> {
        let file = self.lease_file()?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    fn try_exclusive(&self) -> io::Result<Option<File>> {
        let file = self.lease_file()?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    /// Path to the private endpoint record, which is deleted when the desktop daemon exits.
    #[must_use]
    pub fn endpoint_path(&self) -> PathBuf {
        self.dir.join("desktop-endpoint.json")
    }

    /// Save a per-run credential in the user config directory with owner-only Unix mode.
    pub fn publish(&self, endpoint: &DesktopEndpoint) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        protect_directory(&self.dir)?;
        let bytes = serde_json::to_vec(endpoint).map_err(io::Error::other)?;
        paths::atomic_write(&self.endpoint_path(), &bytes)
    }

    /// Read the current listener. The caller verifies the daemon PID under the instance lock.
    pub fn endpoint(&self) -> io::Result<Option<DesktopEndpoint>> {
        match std::fs::read(self.endpoint_path()) {
            Ok(data) => {
                let info: DesktopEndpoint =
                    serde_json::from_slice(&data).map_err(io::Error::other)?;
                if *info.address.ip() != Ipv4Addr::LOCALHOST || info.address.port() == 0 {
                    return Err(io::Error::other("invalid desktop daemon address"));
                }
                Ok(Some(info))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Clear the endpoint while this daemon holds the instance lock.
    pub fn clear_endpoint(&self) -> io::Result<()> {
        match std::fs::remove_file(self.endpoint_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Restrict a dedicated per-user credential directory. Call before writing secrets because
/// Windows first resets any existing access entries on the directory.
pub fn protect_directory(dir: &Path) -> io::Result<()> {
    protect_directory_impl(dir)
}

#[cfg(unix)]
fn protect_directory_impl(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::other(
            "desktop credential directory is not a real directory",
        ));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(windows)]
fn protect_directory_impl(dir: &Path) -> io::Result<()> {
    use std::os::windows::{fs::MetadataExt, process::CommandExt};
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const REPARSE_POINT: u32 = 0x400;
    if std::fs::symlink_metadata(dir)?.file_attributes() & REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "desktop credential directory is a reparse point",
        ));
    }
    let system = PathBuf::from(
        std::env::var_os("SystemRoot")
            .ok_or_else(|| io::Error::other("Windows system directory unavailable"))?,
    )
    .join("System32");
    let identity = Command::new(system.join("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let output = String::from_utf8_lossy(&identity.stdout);
    let sid = output.split('"').find(|field| {
        field.starts_with("S-1-")
            && field[4..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-')
    });
    let Some(sid) = sid.filter(|_| identity.status.success()) else {
        return Err(io::Error::other("current Windows account SID unavailable"));
    };
    let command = |arguments: &[&str]| {
        Command::new(system.join("icacls.exe"))
            .arg(dir)
            .args(arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .and_then(|output| {
                if output.status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        "could not secure the desktop credential directory",
                    ))
                }
            })
    };
    // Reset any obsolete explicit ACEs before disabling inheritance. The instance lock is
    // held and there is no endpoint secret in the directory yet.
    command(&["/reset"])?;
    command(&["/inheritance:r", "/grant:r", &format!("*{sid}:(OI)(CI)F")])
}

#[cfg(not(any(unix, windows)))]
fn protect_directory_impl(_dir: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "desktop credentials are unavailable",
    ))
}

/// Loopback API addresses where the named instance can listen: the user's own instance
/// first, then an installed system service. Each candidate uses the configured explicit port
/// or the instance's registered port, and `https` when that configuration enables TLS.
///
/// # Errors
/// The instance name is invalid, or the user's configuration file cannot be read.
pub fn local_addresses(instance: &str, data_dir: Option<&Path>) -> Result<Vec<String>, String> {
    use crate::config::{self, PathsConfig};
    use crate::instance;
    use crate::paths::Roots;
    instance::validate_name(instance)?;
    let user = Roots::resolve(data_dir, &PathsConfig::default(), false);
    let config =
        config::load(Some(&user.paths(instance).config_file)).map_err(|error| error.to_string())?;
    let system = Roots::resolve(None, &PathsConfig::default(), true);
    let installed = config::load(Some(&system.paths(instance).config_file)).ok();
    let mut candidates = Vec::new();
    for (roots, tls, port) in [
        (&user, config.api.tls.is_some(), config.api.explicit_port()),
        (
            &system,
            installed.as_ref().is_some_and(|cfg| cfg.api.tls.is_some()),
            installed.as_ref().and_then(|cfg| cfg.api.explicit_port()),
        ),
    ] {
        if let Some(port) = port.or_else(|| instance::port_for(instance, roots))
            && port != 0
        {
            let scheme = if tls { "https" } else { "http" };
            let address = format!("{scheme}://127.0.0.1:{port}");
            if !candidates.contains(&address) {
                candidates.push(address);
            }
        }
    }
    Ok(candidates)
}

/// Stop a desktop daemon after the last GUI disconnects and active work has drained.
/// A reopened GUI can acquire a lease at any point before idle shutdown starts.
///
/// Active work includes every running or queued job. A sequence run is one `sequence.run`
/// job for its whole duration, including waits between instructions, so the daemon stays up
/// until the run ends. If the lease file cannot be checked, the daemon keeps running and
/// retries with a growing interval.
pub async fn monitor(
    core: CoreHandle,
    files: DesktopFiles,
    background: impl FnOnce() + Send + 'static,
) {
    use ferrosky_guiding::GuiderState;
    const POLL: Duration = Duration::from_millis(500);
    const MAX_BACKOFF: Duration = Duration::from_secs(30);
    let stop = core.shutdown_token();
    let mut background = Some(background);
    let mut delay = POLL;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
        let fs = files.clone();
        let exclusive = match tokio::task::spawn_blocking(move || fs.try_exclusive()).await {
            Ok(Ok(file)) => {
                delay = POLL;
                file
            }
            error => {
                delay = (delay * 2).min(MAX_BACKOFF);
                tracing::warn!(
                    ?error,
                    retry_s = delay.as_secs_f32(),
                    "desktop lease unavailable, keeping the daemon running"
                );
                continue;
            }
        };
        let Some(exclusive) = exclusive else { continue };
        let guider = core.guider();
        let guide_state = guider.status().state;
        let guide_busy = guide_state.is_capturing()
            || guide_state == GuiderState::Connecting
            || guider
                .coach_status()
                .is_ok_and(|coach| coach.phase == "Running");
        let imaging = core.imaging().state();
        let imaging_busy = {
            let state = imaging.borrow();
            state.busy || state.save_queue_len != 0
        };
        if guide_busy
            || imaging_busy
            || core.instances().others_busy()
            || !core.jobs().close_if_idle()
        {
            drop(exclusive);
            if let Some(background) = background.take() {
                drop(tokio::task::spawn_blocking(background));
            }
            continue;
        }
        core.request_shutdown();
        // Keep the exclusive lease until the runtime drops this task. Otherwise a GUI could
        // attach just after shutdown was requested and before the process releases its listener.
        std::future::pending::<()>().await;
        drop(exclusive);
    }
}
