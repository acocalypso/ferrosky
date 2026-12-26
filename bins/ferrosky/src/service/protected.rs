// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A machine-wide service runs with service-account rights at every boot. Its executable must
//! sit where only administrators can replace it, or any local user who can write the file or
//! one of its directories could run code as that account.

use std::path::{Component, Path, PathBuf};

use crate::i18n::{Language, say};

/// Owner and permission bits of one path component (file or directory).
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(super) struct Owner {
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) mode: u32,
}

/// Groups that may hold write access to a component: `root`/`wheel` (0) everywhere, plus
/// macOS `admin` (80), whose members can already become root.
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) const TRUSTED_GROUPS: &[u32] = if cfg!(target_os = "macos") {
    &[0, 80]
} else {
    &[0]
};

/// Every component is root-owned, not writable by others, and writable by its group only
/// when the group is trusted.
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn unix_chain_is_protected(chain: &[Owner], trusted_groups: &[u32]) -> bool {
    !chain.is_empty()
        && chain.iter().all(|owner| {
            owner.uid == 0
                && owner.mode & 0o002 == 0
                && (owner.mode & 0o020 == 0 || trusted_groups.contains(&owner.gid))
        })
}

fn normalized(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => {
                let text = prefix.as_os_str().to_string_lossy().to_ascii_lowercase();
                // `\\?\C:` and `C:` name the same volume.
                Some(
                    text.trim_start_matches(r"\\?\")
                        .trim_start_matches(r"unc\")
                        .to_owned(),
                )
            }
            Component::Normal(part) => Some(part.to_string_lossy().to_lowercase()),
            Component::RootDir | Component::CurDir | Component::ParentDir => None,
        })
        .collect()
}

/// Whether a canonical path lies below one of the administrator-only roots, compared
/// case-insensitively as Windows does.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn windows_path_is_protected(path: &Path, roots: &[PathBuf]) -> bool {
    let path = normalized(path);
    roots.iter().any(|root| {
        let root = normalized(root);
        !root.is_empty() && path.len() > root.len() && path.starts_with(&root)
    })
}

fn refusal(daemon: &Path, requirement: &str, remedy: &str) -> anyhow::Error {
    anyhow::anyhow!(say!(
        Language::detect(),
        "cli-service-refused",
        daemon = daemon.display(),
        reason = requirement,
        remedy = remedy
    ))
}

/// Refuse a machine-wide service whose executable non-administrators could replace.
#[cfg(windows)]
pub(super) fn ensure_protected(daemon: &Path) -> anyhow::Result<()> {
    let canonical = std::fs::canonicalize(daemon)?;
    let roots: Vec<PathBuf> = [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "SystemRoot",
    ]
    .into_iter()
    .filter_map(std::env::var_os)
    .filter_map(|root| std::fs::canonicalize(root).ok())
    .collect();
    if windows_path_is_protected(&canonical, &roots) {
        return Ok(());
    }
    Err(refusal(
        daemon,
        &say!(Language::detect(), "cli-service-windows-reason"),
        &say!(Language::detect(), "cli-service-windows-remedy"),
    ))
}

#[cfg(unix)]
fn unix_chain(daemon: &Path) -> anyhow::Result<Vec<Owner>> {
    use std::os::unix::fs::MetadataExt as _;
    let canonical = std::fs::canonicalize(daemon)?;
    canonical
        .ancestors()
        .map(|path| {
            let metadata = std::fs::metadata(path)?;
            Ok(Owner {
                uid: metadata.uid(),
                gid: metadata.gid(),
                mode: metadata.mode(),
            })
        })
        .collect()
}

/// Refuse a machine-wide service whose executable non-administrators could replace.
#[cfg(unix)]
pub(super) fn ensure_protected(daemon: &Path) -> anyhow::Result<()> {
    if unix_chain_is_protected(&unix_chain(daemon)?, TRUSTED_GROUPS) {
        return Ok(());
    }
    let language = Language::detect();
    let remedy = if cfg!(target_os = "macos") {
        say!(language, "cli-service-macos-remedy")
    } else {
        say!(language, "cli-service-linux-remedy")
    };
    Err(refusal(
        daemon,
        &say!(language, "cli-service-unix-reason"),
        &remedy,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verbatim `\\?\` prefixes and drive letters only parse as such on Windows.
    #[cfg(windows)]
    #[test]
    fn windows_service_binaries_must_be_below_administrator_roots() {
        let roots = [
            PathBuf::from(r"\\?\C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
            PathBuf::from(r"C:\Windows"),
        ];
        for allowed in [
            r"\\?\C:\Program Files\Ferrosky\ferroskyd.exe",
            r"C:\PROGRAM FILES\Ferrosky\ferroskyd.exe",
            r"\\?\c:\program files (x86)\Ferrosky\ferroskyd.exe",
        ] {
            assert!(
                windows_path_is_protected(Path::new(allowed), &roots),
                "{allowed}"
            );
        }
        for refused in [
            r"\\?\C:\Users\me\Downloads\ferroskyd.exe",
            r"\\?\C:\Program Files Evil\ferroskyd.exe",
            r"\\?\D:\Program Files\Ferrosky\ferroskyd.exe",
            r"\\?\C:\Program Files",
            r"\\?\C:\Ferrosky\ferroskyd.exe",
        ] {
            assert!(
                !windows_path_is_protected(Path::new(refused), &roots),
                "{refused}"
            );
        }
        assert!(!windows_path_is_protected(
            Path::new(r"C:\Program Files\x.exe"),
            &[]
        ));
    }

    #[test]
    fn unix_service_binaries_need_a_root_owned_unwritable_chain() {
        let root_dir = Owner {
            uid: 0,
            gid: 0,
            mode: 0o40755,
        };
        let binary = Owner {
            uid: 0,
            gid: 0,
            mode: 0o100_755,
        };
        assert!(unix_chain_is_protected(&[binary, root_dir, root_dir], &[0]));
        assert!(!unix_chain_is_protected(&[], &[0]));
        let user_owned = Owner { uid: 501, ..binary };
        assert!(!unix_chain_is_protected(&[user_owned, root_dir], &[0]));
        let world_writable = Owner {
            mode: 0o41777,
            ..root_dir
        };
        assert!(!unix_chain_is_protected(&[binary, world_writable], &[0]));
        // /Applications on macOS: root:admin 0775.
        let applications = Owner {
            uid: 0,
            gid: 80,
            mode: 0o40775,
        };
        assert!(unix_chain_is_protected(&[binary, applications], &[0, 80]));
        assert!(!unix_chain_is_protected(&[binary, applications], &[0]));
        let staff_writable = Owner {
            gid: 20,
            ..applications
        };
        assert!(!unix_chain_is_protected(
            &[binary, staff_writable],
            &[0, 80]
        ));
    }
}
