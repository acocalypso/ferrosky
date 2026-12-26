// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/StoreFile.cs

//! Atomic JSON store under `<data>/guider/`. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/StoreFile.cs`.
//!
//! The guider's JSON stores (calibrations, periodic error, pulse model, backlash, play model)
//! each hold the entries of every profile and mount. A save goes to a `.part` file that is
//! flushed to the disk before it replaces the store, keeping the previous file as `.bkp`. A
//! store that cannot be read is renamed aside rather than overwritten by the next save, and the
//! backup is read instead. Read-modify-write steps on one file run one at a time through
//! [`locked`]: the guide loop's events and the API's clear and forget calls come from different
//! threads.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_for(path: &Path) -> Arc<Mutex<()>> {
    let key = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut map = LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.entry(key).or_default().clone()
}

/// Runs `action` while holding the lock of the store at `path`.
pub fn locked<R>(path: &Path, action: impl FnOnce() -> R) -> R {
    let lock = lock_for(path);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    action()
}

/// The backup written by the save before the last one: `<path>.bkp`.
#[must_use]
pub fn backup_path(path: &Path) -> PathBuf {
    with_suffix(path, ".bkp")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The store at `path`, else the backup of its last save, else `empty()`. `what` names the store
/// in log messages.
pub fn read<T, E: std::fmt::Display>(
    path: &Path,
    parse: impl Fn(&str) -> Result<T, E>,
    empty: impl FnOnce() -> T,
    what: &str,
) -> T {
    let mut result = None;
    locked(path, || {
        if path.exists() {
            match fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|text| parse(&text).map_err(|e| e.to_string()))
            {
                Ok(value) => {
                    result = Some(value);
                    return;
                }
                Err(e) => {
                    let stamp = jiff::ZonedDateTime::now()
                        .strftime("%Y%m%d-%H%M%S")
                        .to_string();
                    let aside = with_suffix(path, &format!(".unreadable-{stamp}"));
                    tracing::warn!(
                        "InternalGuider: could not read the {what} ({e}); kept as {}",
                        aside
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                    );
                    if let Err(me) = fs::rename(path, &aside) {
                        tracing::warn!(
                            "InternalGuider: could not move the unreadable {what} aside: {me}"
                        );
                    }
                }
            }
        }
        let backup = backup_path(path);
        if !backup.exists() {
            return;
        }
        match fs::read_to_string(&backup)
            .map_err(|e| e.to_string())
            .and_then(|text| parse(&text).map_err(|e| e.to_string()))
        {
            Ok(value) => {
                tracing::warn!("InternalGuider: using the {what} of the save before");
                result = Some(value);
            }
            Err(e) => {
                tracing::warn!(
                    "InternalGuider: could not read the backup of the {what} either: {e}"
                );
            }
        }
    });
    result.unwrap_or_else(empty)
}

/// Writes `content` to `path` atomically: `.part` file, flushed to disk, then renamed over the
/// store; the previous store is kept as `.bkp`.
///
/// # Errors
/// The directory or file cannot be written.
pub fn write(path: &Path, content: &str) -> std::io::Result<()> {
    locked(path, || {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let part = with_suffix(path, ".part");
        let result = (|| {
            let mut f = fs::File::create(&part)?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
            drop(f);
            if path.exists() {
                fs::copy(path, backup_path(path))?;
            }
            fs::rename(&part, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Vec<i32>, serde_json::Error> {
        serde_json::from_str(s)
    }

    #[test]
    fn round_trip_keeps_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guider").join("store.json");
        assert_eq!(read(&path, parse, Vec::new, "store"), Vec::<i32>::new());
        write(&path, "[1]").unwrap();
        write(&path, "[1,2]").unwrap();
        assert_eq!(read(&path, parse, Vec::new, "store"), [1, 2]);
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), "[1]");
        assert!(!with_suffix(&path, ".part").exists());
    }

    #[test]
    fn unreadable_store_is_moved_aside_and_backup_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        write(&path, "[7]").unwrap();
        write(&path, "[8]").unwrap();
        fs::write(&path, "not json").unwrap();
        assert_eq!(read(&path, parse, Vec::new, "store"), [7]);
        assert!(!path.exists());
        let aside = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".unreadable-"));
        assert!(aside);
    }
}
