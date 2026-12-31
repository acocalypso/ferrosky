// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Operating-system claims for physical devices shared by local daemon processes.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Seek as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// Information published for an occupied hardware identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimOwner {
    /// Name of the daemon instance holding the device.
    pub instance: String,
    /// Process ID of the owning daemon.
    pub pid: u32,
}

/// The OS denied an exclusive claim because another connection holds it.
#[derive(Debug, thiserror::Error)]
#[error("hardware device is already claimed")]
pub struct DeviceClaimConflict {
    /// Owner metadata read while the OS lock was held.
    pub owner: ClaimOwner,
}

impl From<DeviceClaimConflict> for DeviceError {
    fn from(conflict: DeviceClaimConflict) -> Self {
        Self::new(ErrorKind::DeviceClaimed, conflict.to_string())
            .with_reason("device-claimed")
            .with_arg("instance", &conflict.owner.instance)
            .with_source(conflict)
    }
}

/// Shared claim directory and identity of the local daemon instance.
#[derive(Clone, Debug)]
pub struct ClaimConfig {
    directory: PathBuf,
    owner: ClaimOwner,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(flatten)]
    owner: ClaimOwner,
    kind: DeviceKind,
    device_id: String,
    since: jiff::Timestamp,
}

impl ClaimConfig {
    /// Configure claims under a single host runtime directory shared by the instances.
    #[must_use]
    pub fn new(directory: PathBuf, instance: impl Into<String>) -> Self {
        Self {
            directory,
            owner: ClaimOwner {
                instance: instance.into(),
                pid: std::process::id(),
            },
        }
    }

    pub(crate) fn acquire(
        &self,
        key: &str,
        kind: DeviceKind,
        device_id: String,
        since: jiff::Timestamp,
        runtime: tokio::runtime::Handle,
    ) -> DeviceResult<DeviceClaim> {
        fs::create_dir_all(&self.directory)?;
        let (lock_path, owner_path) = self.paths(key);
        let mut owner_file = open(&owner_path, true)?;
        lock_sidecar(&owner_file)?;
        let file = open(&lock_path, true)?;
        match file.try_lock() {
            Ok(()) => {
                let record = Record {
                    owner: self.owner.clone(),
                    kind,
                    device_id,
                    since,
                };
                owner_file.set_len(0)?;
                serde_json::to_writer(&mut owner_file, &record).map_err(io::Error::other)?;
                Ok(DeviceClaim(Arc::new(Lease {
                    file: Some(file),
                    released: CancellationToken::new(),
                    runtime,
                })))
            }
            Err(TryLockError::WouldBlock) => Err(DeviceClaimConflict {
                owner: read_owner(&mut owner_file)?,
            }
            .into()),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub(crate) fn owner(&self, key: &str) -> DeviceResult<Option<ClaimOwner>> {
        let (lock_path, owner_path) = self.paths(key);
        let mut owner_file = match open(&owner_path, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        lock_sidecar(&owner_file)?;
        let file = match open(&lock_path, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match file.try_lock() {
            Ok(()) => Ok(None),
            Err(TryLockError::WouldBlock) => Ok(Some(read_owner(&mut owner_file)?)),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn paths(&self, key: &str) -> (PathBuf, PathBuf) {
        let hash = hex::encode(Sha256::digest(key.as_bytes()));
        (
            self.directory.join(format!("{hash}.lock")),
            self.directory.join(format!("{hash}.owner")),
        )
    }
}

fn open(path: &Path, create: bool) -> io::Result<File> {
    // An open handle can always refer to the same inode. Neither stable file is unlinked.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
}

fn lock_sidecar(file: &File) -> io::Result<()> {
    // A suspended process should not pin a synchronous worker indefinitely.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "hardware claim metadata busy",
                ));
            }
        }
    }
}

fn read_owner(file: &mut File) -> io::Result<ClaimOwner> {
    // On Windows a lock on the device file can prevent reading through other handles.
    // The separately locked sidecar serializes probes and acquisition metadata on every OS.
    file.rewind()?;
    serde_json::from_reader::<_, Record>(file)
        .map(|record| record.owner)
        .map_err(io::Error::other)
}

#[derive(Clone)]
pub(crate) struct DeviceClaim(Arc<Lease>);

impl DeviceClaim {
    pub(crate) fn released(&self) -> CancellationToken {
        self.0.released.clone()
    }
}

struct Lease {
    file: Option<File>,
    released: CancellationToken,
    runtime: tokio::runtime::Handle,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let file = self.file.take();
        let released = self.released.clone();
        self.runtime.spawn_blocking(move || {
            if let Some(file) = file {
                if let Err(error) = file.unlock() {
                    tracing::warn!(%error, "could not explicitly release device claim");
                }
                drop(file);
            }
            released.cancel();
        });
    }
}
