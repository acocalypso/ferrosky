// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The answers given while Ferrosky was installed.
//!
//! An installer writes them once for the whole computer:
//!
//! ```toml
//! [setup]
//! web = true
//! mcp = false
//! ```
//!
//! They are only the first values. As soon as someone switches the web interface or the MCP
//! server in the desktop app, in the browser or with `ferrosky setup`, the choice stored in the
//! data directory counts.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Name of the file the installers write.
pub const FILE: &str = "setup.toml";

/// What the installer asked. `None` means it did not ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct InstallerChoice {
    /// Operate Ferrosky from a browser on this computer and in the network.
    pub web: Option<bool>,
    /// Let AI programs connect.
    pub mcp: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Document {
    setup: InstallerChoice,
}

impl InstallerChoice {
    /// Read the answers for the running program. Without them nothing changes.
    #[must_use]
    pub fn load() -> Self {
        let Ok(exe) = std::env::current_exe() else {
            return Self::default();
        };
        exe.parent()
            .into_iter()
            .flat_map(candidates)
            .find_map(|file| Self::read(&file))
            .unwrap_or_default()
    }

    fn read(file: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(file).ok()?;
        match toml::from_str::<Document>(&text) {
            Ok(document) => Some(document.setup),
            Err(error) => {
                tracing::warn!(file = %file.display(), %error, "ignoring the installer choices");
                // Access must never open by a damaged file.
                Some(Self {
                    web: Some(false),
                    mcp: Some(false),
                })
            }
        }
    }
}

/// Only places that need administrator rights to change count: `/etc` for a program from a
/// Linux package, and the installation directory on Windows (the service runs a copy of the
/// daemon one directory below).
fn candidates(dir: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        let mut files = vec![dir.join(FILE)];
        if dir.file_name().is_some_and(|name| name == "service") {
            files.extend(dir.parent().map(|up| up.join(FILE)));
        }
        files
    } else if dir == Path::new("/usr/bin") {
        vec![Path::new("/etc/ferrosky").join(FILE)]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_an_installer_writes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        assert_eq!(InstallerChoice::read(&file), None);
        // As the Windows Installer writes it.
        std::fs::write(&file, "[setup]\r\nweb=true\r\nmcp=false\r\n").unwrap();
        let both = InstallerChoice {
            web: Some(true),
            mcp: Some(false),
        };
        assert_eq!(InstallerChoice::read(&file), Some(both));
        std::fs::write(&file, "[setup]\nmcp = true\n").unwrap();
        assert_eq!(InstallerChoice::read(&file).unwrap().web, None);
        std::fs::write(&file, "[setup").unwrap();
        assert_eq!(InstallerChoice::read(&file).unwrap().mcp, Some(false));
    }

    #[test]
    fn only_protected_places_count() {
        assert!(
            candidates(Path::new("/home/me/bin"))
                .iter()
                .all(|f| cfg!(windows) || f.exists())
        );
        if cfg!(windows) {
            let service = candidates(Path::new(r"C:\Program Files\Ferrosky\service"));
            assert_eq!(
                service[1],
                Path::new(r"C:\Program Files\Ferrosky\setup.toml")
            );
        } else {
            assert_eq!(
                candidates(Path::new("/usr/bin")),
                [Path::new("/etc/ferrosky/setup.toml")]
            );
        }
    }
}
