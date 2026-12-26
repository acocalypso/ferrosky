// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in private connection profiles for the remote daemon picker.

use std::collections::BTreeMap;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use ferrosky_app::config::PathsConfig;
use ferrosky_app::desktop::protect_directory;
use ferrosky_app::paths::{Roots, atomic_write};

use super::RemoteConnection;

const FILE: &str = "profiles.json";
const READY: &str = ".private";

pub(super) struct Profiles {
    dir: PathBuf,
}

impl Profiles {
    pub(super) fn user() -> Self {
        let config = Roots::resolve(None, &PathsConfig::default(), false).config;
        Self {
            dir: config.join(".pairing"),
        }
    }

    fn ready(&self) -> io::Result<bool> {
        check_tree(&self.dir)?;
        let ready = regular_file(&self.dir.join(READY))?.is_some();
        if ready {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if std::fs::metadata(&self.dir)?.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::other(
                        "connection profiles directory is not private",
                    ));
                }
            }
        } else if regular_file(&self.dir.join(FILE))?.is_some() {
            return Err(io::Error::other(
                "connection profiles directory is not initialized",
            ));
        }
        Ok(ready)
    }

    fn read(&self) -> io::Result<BTreeMap<String, String>> {
        let file = self.dir.join(FILE);
        if self.ready()? && regular_file(&file)?.is_some() {
            serde_json::from_slice(&std::fs::read(file)?)
                .map_err(|_| io::Error::other("invalid saved connection profiles"))
        } else {
            Ok(BTreeMap::new())
        }
    }

    fn lock(&self) -> io::Result<File> {
        check_tree(&self.dir)?;
        std::fs::create_dir_all(&self.dir)?;
        check_tree(&self.dir)?;
        let path = self.dir.join("profiles.lock");
        regular_file(&path)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        lock.lock()?;
        if !self.ready()? {
            // This branch is only reached before the first credential is stored.
            protect_directory(&self.dir)?;
            atomic_write(&self.dir.join(READY), b"1")?;
        }
        Ok(lock)
    }

    fn write(&self, modify: impl FnOnce(&mut BTreeMap<String, String>)) -> io::Result<Vec<String>> {
        let _lock = self.lock()?;
        let mut profiles = self.read()?;
        modify(&mut profiles);
        let bytes = serde_json::to_vec(&profiles).map_err(io::Error::other)?;
        atomic_write(&self.dir.join(FILE), &bytes)?;
        Ok(profiles.into_keys().collect())
    }

    pub(super) fn addresses(&self) -> io::Result<Vec<String>> {
        Ok(self.read()?.into_keys().collect())
    }

    pub(super) fn select(&self, address: String) -> io::Result<RemoteConnection> {
        let token = self
            .read()?
            .remove(&address)
            .ok_or_else(|| io::Error::other("the connection is no longer saved"))?;
        Ok(RemoteConnection { address, token })
    }

    pub(super) fn remember(&self, connection: RemoteConnection) -> io::Result<Vec<String>> {
        self.write(|profiles| {
            profiles.insert(connection.address, connection.token);
        })
    }

    pub(super) fn forget(&self, address: &str) -> io::Result<Vec<String>> {
        if !self.ready()? {
            return Ok(Vec::new());
        }
        self.write(|profiles| {
            profiles.remove(address);
        })
    }
}

fn plain_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other(
                "connection profile path is a reparse point",
            ));
        }
    }
    if metadata.is_symlink() {
        return Err(io::Error::other(
            "connection profile path is a symbolic link",
        ));
    }
    Ok(Some(metadata))
}

fn check_tree(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors() {
        if plain_metadata(ancestor)?.is_some_and(|metadata| !metadata.is_dir()) {
            return Err(io::Error::other(
                "connection profile path is not a directory",
            ));
        }
    }
    Ok(())
}

fn regular_file(path: &Path) -> io::Result<Option<Metadata>> {
    let metadata = plain_metadata(path)?;
    if metadata
        .as_ref()
        .is_some_and(|metadata| !metadata.is_file())
    {
        return Err(io::Error::other("connection profile path is not a file"));
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_on_request_and_forgets_locally() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join(".pairing");
        let profiles = Profiles { dir: dir.clone() };
        assert_eq!(profiles.addresses().unwrap(), Vec::<String>::new());
        assert!(!dir.exists());
        let address = "https://rig.example:7420/".to_owned();
        let save = |token: &str| RemoteConnection {
            address: address.clone(),
            token: token.to_owned(),
        };
        assert_eq!(
            profiles.remember(save("first-token")).unwrap(),
            [address.as_str()]
        );
        profiles.remember(save("replacement-token")).unwrap();
        assert_eq!(
            profiles.select(address.clone()).unwrap().token,
            "replacement-token"
        );
        assert_eq!(profiles.forget(&address).unwrap(), Vec::<String>::new());
        assert!(profiles.select(address).is_err());
    }
}
