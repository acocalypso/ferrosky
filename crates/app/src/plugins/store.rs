// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plugin store on disk (T164). All functions block; call them from `spawn_blocking`.
//!
//! ```text
//! <data>/plugins/
//!   state.toml                 enabled flag, trust, granted permissions, previous version
//!   <id>/current               text file with the active version, written atomically
//!   <id>/<version>/            unpacked package (plugin.toml, entry executable, LICENSE)
//!   .downloads/                archives being downloaded from the catalogue
//!   .uploads/<uuid>/           an uploaded archive and its signature while its job runs
//! ```
//!
//! At most two versions are kept per plugin: the active one and the previous one (for rollback).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ferrosky_plugin_meta::PluginManifest;
use serde::{Deserialize, Serialize};

use crate::paths::atomic_write;

/// Name of the state file.
pub const STATE_FILE: &str = "state.toml";
/// Name of the per-plugin file holding the active version.
pub const CURRENT_FILE: &str = "current";

/// How far the catalogue vouches for a plugin.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrustLevel {
    /// Listed in the catalogue as official and signed with the listed key.
    Official,
    /// Listed in the catalogue and signed with the listed author key.
    Catalog,
    /// Not listed (or this version is not listed): installed from an uploaded archive.
    #[default]
    Unlisted,
}

/// Permissions the user granted (a subset of the manifest's request).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct GrantedPermissions {
    /// Network access beyond the daemon.
    pub network: bool,
    /// Camera frame streams.
    pub frame_stream: bool,
    /// Device kinds the plugin may use.
    pub devices: Vec<String>,
}

impl GrantedPermissions {
    /// Everything the manifest requests.
    #[must_use]
    pub fn all_of(manifest: &PluginManifest) -> Self {
        Self {
            network: manifest.permissions.network,
            frame_stream: manifest.permissions.frame_stream,
            devices: manifest.permissions.devices.clone(),
        }
    }

    /// Cut down to what the manifest requests.
    #[must_use]
    pub fn limited_to(mut self, manifest: &PluginManifest) -> Self {
        self.network &= manifest.permissions.network;
        self.frame_stream &= manifest.permissions.frame_stream;
        self.devices
            .retain(|d| manifest.permissions.devices.contains(d));
        self.devices.sort();
        self.devices.dedup();
        self
    }
}

/// Persistent record of one installed plugin.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginRecord {
    /// Start the plugin with the daemon.
    pub enabled: bool,
    /// Trust level of the active version.
    pub trust: TrustLevel,
    /// Granted permissions.
    pub granted: GrantedPermissions,
    /// The kept previous version (rollback target).
    pub previous: Option<String>,
    /// Trust level of the previous version.
    pub previous_trust: Option<TrustLevel>,
    /// Public key that signed the installed package. An uploaded update of a plugin that is not
    /// in the catalogue must be signed with the same key.
    pub key: Option<String>,
}

/// Contents of `state.toml`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct StateFile {
    /// Records by plugin id.
    pub plugins: BTreeMap<String, PluginRecord>,
}

/// True for a syntactically valid plugin id (`[a-z0-9-]{3,40}`); guards path construction.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    (3..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// True for a valid semver version string; guards path construction.
#[must_use]
pub fn valid_version(v: &str) -> bool {
    v.len() <= 64 && semver::Version::parse(v).is_ok() && !v.contains(['/', '\\'])
}

/// The plugin store rooted at `<data>/plugins`.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Store at `root` (normally `<data>/plugins`).
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/<id>`.
    #[must_use]
    pub fn plugin_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    /// `<root>/<id>/<version>`.
    #[must_use]
    pub fn version_dir(&self, id: &str, version: &str) -> PathBuf {
        self.plugin_dir(id).join(version)
    }

    /// Directory for archives being downloaded.
    #[must_use]
    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join(".downloads")
    }

    /// Uploaded archives, one directory per upload; emptied at daemon start.
    #[must_use]
    pub fn uploads_dir(&self) -> PathBuf {
        self.root.join(".uploads")
    }

    /// Read `state.toml` (empty when missing).
    pub fn load_state(&self) -> io::Result<StateFile> {
        match fs::read_to_string(self.root.join(STATE_FILE)) {
            Ok(text) => {
                toml::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(StateFile::default()),
            Err(e) => Err(e),
        }
    }

    /// Write `state.toml` atomically.
    pub fn save_state(&self, state: &StateFile) -> io::Result<()> {
        let text = toml::to_string(state).map_err(io::Error::other)?;
        atomic_write(&self.root.join(STATE_FILE), text.as_bytes())
    }

    /// The active version of `id`, if installed.
    pub fn current(&self, id: &str) -> io::Result<Option<String>> {
        if !valid_id(id) {
            return Ok(None);
        }
        match fs::read_to_string(self.plugin_dir(id).join(CURRENT_FILE)) {
            Ok(text) => {
                let v = text.trim();
                if valid_version(v) && self.version_dir(id, v).is_dir() {
                    Ok(Some(v.to_owned()))
                } else {
                    Ok(None)
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Make `version` the active version (atomic write of the `current` file).
    pub fn set_current(&self, id: &str, version: &str) -> io::Result<()> {
        if !valid_id(id) || !valid_version(version) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid plugin id or version",
            ));
        }
        atomic_write(
            &self.plugin_dir(id).join(CURRENT_FILE),
            format!("{version}\n").as_bytes(),
        )
    }

    /// Ids of installed plugins (with a valid `current` file), sorted.
    pub fn installed(&self) -> io::Result<Vec<String>> {
        let rd = match fs::read_dir(&self.root) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut ids = Vec::new();
        for entry in rd {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if valid_id(&id) && self.current(&id)?.is_some() {
                ids.push(id);
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Read and parse `plugin.toml` of an installed version.
    pub fn manifest(&self, id: &str, version: &str) -> io::Result<PluginManifest> {
        let text = fs::read_to_string(self.version_dir(id, version).join("plugin.toml"))?;
        PluginManifest::parse(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Remove every version directory of `id` except `keep` (and stale `.part` directories).
    pub fn prune(&self, id: &str, keep: &[&str]) -> io::Result<()> {
        let rd = match fs::read_dir(self.plugin_dir(id)) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in rd {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !keep.contains(&name.as_ref()) {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// Remove a plugin completely.
    pub fn remove(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid plugin id",
            ));
        }
        match fs::remove_dir_all(self.plugin_dir(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_versions_guard_paths() {
        assert!(valid_id("demo-plugin"));
        assert!(!valid_id("ab"));
        assert!(!valid_id("../evil"));
        assert!(!valid_id("Demo"));
        assert!(valid_version("1.2.3-rc.1"));
        assert!(!valid_version("../1"));
        assert!(!valid_version("1.2"));
    }

    #[test]
    fn current_state_and_prune() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(dir.path().join("plugins"));
        assert_eq!(s.installed().unwrap(), Vec::<String>::new());
        assert_eq!(s.load_state().unwrap(), StateFile::default());
        for v in ["1.0.0", "1.1.0", "1.2.0"] {
            fs::create_dir_all(s.version_dir("demo-plugin", v)).unwrap();
        }
        assert_eq!(s.current("demo-plugin").unwrap(), None);
        s.set_current("demo-plugin", "1.1.0").unwrap();
        assert_eq!(s.current("demo-plugin").unwrap().as_deref(), Some("1.1.0"));
        assert_eq!(s.installed().unwrap(), vec!["demo-plugin".to_owned()]);
        s.prune("demo-plugin", &["1.1.0", "1.0.0"]).unwrap();
        assert!(!s.version_dir("demo-plugin", "1.2.0").exists());
        assert!(s.version_dir("demo-plugin", "1.0.0").exists());
        let mut st = StateFile::default();
        st.plugins.insert(
            "demo-plugin".into(),
            PluginRecord {
                enabled: true,
                trust: TrustLevel::Catalog,
                granted: GrantedPermissions {
                    network: false,
                    frame_stream: true,
                    devices: vec!["camera".into()],
                },
                previous: Some("1.0.0".into()),
                previous_trust: Some(TrustLevel::Unlisted),
                key: Some("RWkey".into()),
            },
        );
        s.save_state(&st).unwrap();
        let text = fs::read_to_string(s.root().join(STATE_FILE)).unwrap();
        assert!(text.contains("frameStream = true"), "{text}");
        assert_eq!(s.load_state().unwrap(), st);
        s.remove("demo-plugin").unwrap();
        assert_eq!(s.installed().unwrap(), Vec::<String>::new());
    }
}
