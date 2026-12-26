// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask clean [--all]`: keep the build output of this workspace within a disk budget.
//!
//! Builds of a workspace this size take tens of gigabytes per target directory, and parallel
//! agents with their own `CARGO_TARGET_DIR` multiply that. The policy is:
//!
//! - Only the directories in [`KEEP`] may live under `target/`. Everything else (ad-hoc
//!   `CARGO_TARGET_DIR`s, scratch binaries) is removed.
//! - Incremental caches are removed from the kept directories; they are the largest part and
//!   are rebuilt on demand.
//! - Every commit raises the workspace version, and Cargo then builds all workspace crates into new
//!   directories without removing the old ones. Those older than the root `Cargo.toml` are removed.
//! - `--all` also removes the kept build directories, leaving only test assets.
//!
//! `cargo xtask ci` runs the default clean automatically when the disk holding `target/` has
//! less than [`LOW_SPACE_GIB`] free.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Build directories that may exist under `target/` and are kept by the default clean.
/// `debug` is the IDE/rust-analyzer directory, `ci` the one used by `cargo xtask ci`,
/// `agents` the single shared directory for parallel coding agents.
const KEEP_BUILD: &[&str] = &["debug", "release", "ci", "agents"];

/// Non-build entries that must survive every clean (downloaded test assets, the hardware
/// session scratch `pi` with its restore baseline, bench history).
const KEEP_ASSETS: &[&str] = &[
    "libraw",
    "catalog-packs",
    "pi",
    "bench-history.jsonl",
    "nightly",
];

/// Free space below which `cargo xtask ci` cleans before building.
pub const LOW_SPACE_GIB: u64 = 30;

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|p| p.ends_with("target"))
        .unwrap_or_else(|| PathBuf::from("target"))
}

/// Free space in GiB on the volume holding `path`, if it can be determined.
pub fn free_gib(path: &Path) -> Option<u64> {
    let probe = if path.exists() { path } else { Path::new(".") };
    if cfg!(windows) {
        let full = fs::canonicalize(probe).ok()?;
        let text = full
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        let drive = text.chars().next()?;
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-PSDrive -Name {drive}).Free"),
            ])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        Some(bytes / (1 << 30))
    } else {
        let out = Command::new("df").arg("-Pk").arg(probe).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let kib: u64 = text
            .lines()
            .nth(1)?
            .split_whitespace()
            .nth(3)?
            .parse()
            .ok()?;
        Some(kib / (1 << 20))
    }
}

fn remove(path: &Path, removed: &mut Vec<PathBuf>) -> Result<(), String> {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => {
            removed.push(path.to_path_buf());
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// Remove `incremental` directories below a kept build directory (any profile/target triple).
fn prune_incremental(dir: &Path, depth: u8, removed: &mut Vec<PathBuf>) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if entry.file_name() == "incremental" {
            remove(&path, removed)?;
        } else if depth > 0 {
            prune_incremental(&path, depth - 1, removed)?;
        }
    }
    Ok(())
}

/// The newest change below `dir`.
fn newest(dir: &Path) -> Option<SystemTime> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let own = entry.metadata().ok()?.modified().ok();
            let path = entry.path();
            if path.is_dir() {
                own.max(newest(&path))
            } else {
                own
            }
        })
        .max()
}

/// Removes what was built of the workspace crates before `since` (`<profile>/build/<crate>/<hash>`,
/// below a target triple or a subdirectory as well). Returns the number of removed directories.
fn prune_stale(dir: &Path, depth: u8, since: SystemTime) -> usize {
    let directories = |dir: &Path| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
    };
    let mut count = 0;
    for entry in directories(dir) {
        if entry.file_name() == "build" {
            for unit in directories(&entry.path())
                .filter(|package| {
                    let name = package.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("ferrosky") || name == "xtask"
                })
                .flat_map(|package| directories(&package.path()))
            {
                // A directory in use (the running xtask on Windows) simply stays.
                if newest(&unit.path()).is_none_or(|time| time < since)
                    && fs::remove_dir_all(unit.path()).is_ok()
                {
                    count += 1;
                }
            }
        } else if depth > 0 {
            count += prune_stale(&entry.path(), depth - 1, since);
        }
    }
    count
}

/// Run the clean. `all` also removes the kept build directories.
pub fn run(all: bool) -> Result<(), String> {
    let target = target_dir();
    let before = free_gib(&target);
    let mut removed = Vec::new();
    let mut stale = 0;
    let version_raised = fs::metadata("Cargo.toml").and_then(|file| file.modified());
    // The running xtask binary lives in one of the build directories; Windows cannot delete it.
    let own_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| fs::canonicalize(exe).ok());
    if let Ok(entries) = fs::read_dir(&target) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if KEEP_ASSETS.contains(&name.as_str()) {
                continue;
            }
            if KEEP_BUILD.contains(&name.as_str()) {
                let holds_self = own_dir.as_ref().is_some_and(|exe| {
                    fs::canonicalize(&path).is_ok_and(|dir| exe.starts_with(dir))
                });
                if all && !holds_self {
                    remove(&path, &mut removed)?;
                } else {
                    prune_incremental(&path, 2, &mut removed)?;
                    if let Ok(since) = version_raised {
                        stale += prune_stale(&path, 2, since);
                    }
                }
                continue;
            }
            remove(&path, &mut removed)?;
        }
    }
    for path in &removed {
        println!("removed {}", path.display());
    }
    println!("removed {stale} builds of older workspace versions");
    match (before, free_gib(&target)) {
        (Some(b), Some(a)) => println!(
            "clean: {} entries removed, free {b} GiB -> {a} GiB",
            removed.len()
        ),
        _ => println!("clean: {} entries removed", removed.len()),
    }
    Ok(())
}

/// Clean before a CI run when the disk is low. Never fails the run because of the probe.
pub fn ensure_space() -> Result<(), String> {
    match free_gib(&target_dir()) {
        Some(free) if free < LOW_SPACE_GIB => {
            println!("only {free} GiB free (< {LOW_SPACE_GIB} GiB): cleaning build output first");
            run(false)
        }
        Some(free) => {
            println!("disk: {free} GiB free");
            Ok(())
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn only_old_builds_of_workspace_crates_are_removed() {
        let root = std::env::temp_dir().join(format!("ferrosky-clean-{}", std::process::id()));
        let unit = |package: &str| root.join("debug/build").join(package).join("0123/out");
        for package in ["ferrosky-core", "xtask", "serde"] {
            fs::create_dir_all(unit(package)).unwrap();
            fs::write(unit(package).join("lib"), "x").unwrap();
        }
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        assert_eq!(prune_stale(&root, 2, now - hour), 0);
        assert_eq!(prune_stale(&root, 2, now + hour), 2);
        assert!(!unit("ferrosky-core").exists());
        assert!(unit("serde").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
