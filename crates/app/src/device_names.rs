// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The names a user gives to devices.
//!
//! They belong to the computer, not to a profile or an instance: `<config root>/device-names.json`
//! maps the id of a device to its name, and every instance below the same root reads it. An
//! instance looks at the file every few seconds, so a name given in one shows up in all of them.
//! Drivers, saved images and file names keep the name the driver reports.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use parking_lot::RwLock;

use crate::paths::atomic_write;

/// Longest name in characters.
pub const MAX_LENGTH: usize = 64;
/// Time between two looks at the file.
const LOOK: Duration = Duration::from_secs(3);

/// Why a name was not stored.
#[derive(Debug, thiserror::Error)]
pub enum NameError {
    /// Empty, too long or with control characters.
    #[error("a name has 1 to {MAX_LENGTH} characters and no line breaks")]
    Invalid,
    /// The device id is empty.
    #[error("the device id is missing")]
    NoDevice,
    /// The file could not be written.
    #[error("could not store the name: {0}")]
    Io(#[from] io::Error),
}

type Names = BTreeMap<String, String>;
type Stamp = Option<(SystemTime, u64)>;

struct Inner {
    file: PathBuf,
    names: RwLock<Arc<Names>>,
    seen: RwLock<Stamp>,
    changed: Emitter<()>,
}

/// The own names of the devices of this computer. Cheap to clone.
#[derive(Clone)]
pub struct DeviceNames(Arc<Inner>);

impl DeviceNames {
    /// Read `file`; `changed` is told about every later change.
    pub(crate) fn open(file: PathBuf, changed: Emitter<()>) -> Self {
        let names = Self(Arc::new(Inner {
            file,
            names: RwLock::default(),
            seen: RwLock::default(),
            changed,
        }));
        names.reload();
        names
    }

    /// Follow changes that other instances make until `stop`.
    pub(crate) fn follow(&self, stop: CancellationToken) {
        let names = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(LOOK) => {}
                }
                let stamp = tokio::fs::metadata(&names.0.file)
                    .await
                    .ok()
                    .and_then(|data| stamp(&data));
                if stamp == *names.0.seen.read() {
                    continue;
                }
                let reader = names.clone();
                if let Ok(true) = tokio::task::spawn_blocking(move || reader.reload()).await {
                    names.0.changed.emit(());
                }
            }
        });
    }

    /// The own name of a device.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<String> {
        self.0.names.read().get(id).cloned()
    }

    /// Every name by the id of its device.
    #[must_use]
    pub fn all(&self) -> Arc<Names> {
        self.0.names.read().clone()
    }

    /// Name a device, or forget its name with `None`. Blocks for the file.
    ///
    /// # Errors
    /// The name is invalid or the file cannot be written.
    pub fn set(&self, id: &str, name: Option<&str>) -> Result<Arc<Names>, NameError> {
        if id.trim().is_empty() {
            return Err(NameError::NoDevice);
        }
        let name = name.map(str::trim);
        if name.is_some_and(|name| {
            name.is_empty()
                || name.chars().count() > MAX_LENGTH
                || name.chars().any(char::is_control)
        }) {
            return Err(NameError::Invalid);
        }
        if let Some(folder) = self.0.file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Two instances may change different names at once.
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.file.with_extension("lock"))?;
        lock.lock()?;
        let mut names = self.read()?;
        match name {
            Some(name) => names.insert(id.to_owned(), name.to_owned()),
            None => names.remove(id),
        };
        let text = serde_json::to_vec_pretty(&names).map_err(io::Error::other)?;
        atomic_write(&self.0.file, &text)?;
        drop(lock);
        if self.reload() {
            self.0.changed.emit(());
        }
        Ok(self.all())
    }

    fn read(&self) -> io::Result<Names> {
        match std::fs::read(&self.0.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Names::new()),
            Err(error) => Err(error),
        }
    }

    /// Take over what the file says; whether anything changed.
    fn reload(&self) -> bool {
        let seen = std::fs::metadata(&self.0.file)
            .ok()
            .and_then(|data| stamp(&data));
        let names = match self.read() {
            Ok(names) => names,
            Err(error) => {
                tracing::warn!(file = %self.0.file.display(), %error, "could not read the names of the devices");
                *self.0.seen.write() = seen;
                return false;
            }
        };
        *self.0.seen.write() = seen;
        let mut current = self.0.names.write();
        let changed = **current != names;
        *current = Arc::new(names);
        changed
    }
}

fn stamp(data: &std::fs::Metadata) -> Stamp {
    Some((data.modified().ok()?, data.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_name_shows_up_in_every_instance_and_can_be_taken_back() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("device-names.json");
        let first = DeviceNames::open(file.clone(), Emitter::noop());
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        let second = DeviceNames::open(
            file.clone(),
            Emitter::from_fn(move |()| {
                let _ = tell.send(());
            }),
        );
        let stop = CancellationToken::new();
        second.follow(stop.clone());
        first.set("zwo:sn:1", Some("  Main camera ")).unwrap();
        assert_eq!(first.get("zwo:sn:1").as_deref(), Some("Main camera"));
        told.recv().await.unwrap();
        assert_eq!(second.get("zwo:sn:1").as_deref(), Some("Main camera"));
        // The second one keeps what the first one wrote.
        second.set("zwo:sn:2", Some("Guide camera")).unwrap();
        assert_eq!(second.all().len(), 2);
        first.set("zwo:sn:1", None).unwrap();
        assert_eq!(first.get("zwo:sn:1"), None);
        assert_eq!(first.get("zwo:sn:2").as_deref(), Some("Guide camera"));
        stop.cancel();
    }

    #[test]
    fn useless_names_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let names = DeviceNames::open(root.path().join("device-names.json"), Emitter::noop());
        for name in ["", "  ", "a\nb", &"x".repeat(MAX_LENGTH + 1)] {
            assert!(matches!(
                names.set("a", Some(name)),
                Err(NameError::Invalid)
            ));
        }
        assert!(matches!(
            names.set(" ", Some("a")),
            Err(NameError::NoDevice)
        ));
        assert!(names.set("a", Some(&"ü".repeat(MAX_LENGTH))).is_ok());
    }

    #[test]
    fn a_damaged_file_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("device-names.json");
        std::fs::write(&file, "{ broken").unwrap();
        let names = DeviceNames::open(file.clone(), Emitter::noop());
        assert!(matches!(names.set("a", Some("b")), Err(NameError::Io(_))));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
    }
}
