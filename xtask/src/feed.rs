// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask release-feed <directory>`: describe the packages of a release.
//!
//! Writes `ferrosky-release.json`, which every Ferrosky reads to find an update, and
//! `SHA256SUMS` for people. Sign the first one afterwards:
//!
//! ```sh
//! ferrosky plugin sign --key <private key> <directory>/ferrosky-release.json
//! ```

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const FEED: &str = "ferrosky-release.json";
const DOWNLOADS: &str = "https://github.com/acocalypso/ferrosky/releases/download";
/// How many versions of the changelog go into the feed.
const VERSIONS: usize = 20;

/// Write the feed for every package of this version in the directory.
pub fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let (Some(dir), None) = (args.next(), args.next()) else {
        return Err("usage: cargo xtask release-feed <directory>".into());
    };
    let dir = Path::new(&dir);
    let version = env!("CARGO_PKG_VERSION");
    let root = crate::headers::workspace_root()?;
    let changelog = fs::read_to_string(root.join("CHANGELOG.md")).map_err(|e| e.to_string())?;
    let published = std::process::Command::new("git")
        .current_dir(&root)
        .args(["log", "-1", "--format=%cI"])
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let published = String::from_utf8_lossy(&published.stdout).trim().to_owned();

    let mut names: Vec<String> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    let (mut packages, mut sums) = (Vec::new(), String::new());
    for name in names {
        let Some(kind) = classify(&name, version) else {
            continue;
        };
        let bytes = fs::read(dir.join(&name)).map_err(|e| format!("{name}: {e}"))?;
        let hash = hex::encode(Sha256::digest(&bytes));
        let _ = writeln!(sums, "{hash}  {name}");
        if let Some([component, os, arch, format]) = kind {
            println!("{name}: {component} for {os} {arch}, {format}");
            let machines: &[&str] = match arch {
                "universal" => &["x86_64", "aarch64"],
                _ => &[arch],
            };
            for arch in machines {
                packages.push(json!({
                    "component": component, "os": os, "arch": arch, "format": format,
                    "name": name, "url": format!("{DOWNLOADS}/v{version}/{name}"),
                    "size": bytes.len(), "sha256": hash,
                }));
            }
        }
    }
    if packages.is_empty() {
        return Err(format!(
            "no package of version {version} in {}",
            dir.display()
        ));
    }
    let changes = changes(&changelog);
    if changes
        .first()
        .and_then(|change| change["version"].as_str())
        != Some(version)
    {
        return Err(format!(
            "CHANGELOG.md has no section [{version}] at the top"
        ));
    }
    let feed = json!({
        "schemaVersion": 1,
        "version": version,
        "published": published,
        "changes": changes,
        "packages": packages,
    });
    let text = serde_json::to_string_pretty(&feed).map_err(|e| e.to_string())?;
    fs::write(dir.join(FEED), text + "\n").map_err(|e| e.to_string())?;
    fs::write(dir.join("SHA256SUMS"), sums).map_err(|e| e.to_string())?;
    println!("wrote {}", dir.join(FEED).display());
    Ok(())
}

/// `None` for a foreign file, `Some(None)` for one that is only offered to people.
#[allow(
    clippy::option_option,
    reason = "a foreign file and one without an update are different answers"
)]
fn classify(name: &str, version: &str) -> Option<Option<[&'static str; 4]>> {
    let arch = |text: &str| match text {
        "amd64" | "x86_64" | "x64" => Some("x86_64"),
        "arm64" | "aarch64" => Some("aarch64"),
        "universal" => Some("universal"),
        _ => None,
    };
    let part = |prefix: String, suffix: &str| {
        name.strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_suffix(suffix))
            .and_then(arch)
    };
    for component in ["ferrosky", "ferrosky-gui"] {
        if let Some(arch) = part(format!("{component}_{version}_"), ".deb") {
            return Some(Some([component, "linux", arch, "deb"]));
        }
        if let Some(arch) = part(format!("{component}-{version}-1-"), ".pkg.tar.zst") {
            return Some(Some([component, "linux", arch, "pacman"]));
        }
    }
    for (suffix, os, format) in [
        (".AppImage", "linux", "appimage"),
        (".msi", "windows", "msi"),
        (".dmg", "macos", "dmg"),
    ] {
        if let Some(arch) = part(format!("Ferrosky-{version}-"), suffix) {
            return Some(Some(["ferrosky", os, arch, format]));
        }
    }
    if name == format!("Ferrosky-{version}.apk") {
        return Some(None);
    }
    // The app finds its pages through the release itself, not through the feed.
    let pages = name
        .strip_prefix(format!("ferrosky-app-{version}-shell").as_str())
        .and_then(|rest| rest.strip_suffix(".zip"));
    if pages.is_some_and(|shell| !shell.is_empty() && shell.bytes().all(|b| b.is_ascii_digit())) {
        return Some(None);
    }
    part(format!("ferrosky-{version}-linux-"), ".tar.gz").map(|_| None)
}

/// The released sections of the changelog, newest first.
fn changes(changelog: &str) -> Vec<Value> {
    let mut changes: Vec<(String, String)> = Vec::new();
    let mut open = false;
    for line in changelog.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            let version = title
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'))
                .map(|(version, _)| version)
                .filter(|version| version.starts_with(|c: char| c.is_ascii_digit()));
            open = version.is_some();
            if let Some(version) = version {
                changes.push((version.to_owned(), String::new()));
            }
        } else if open && let Some((_, notes)) = changes.last_mut() {
            notes.push_str(line);
            notes.push('\n');
        }
    }
    changes
        .into_iter()
        .take(VERSIONS)
        .map(|(version, notes)| json!({ "version": version, "notes": notes.trim() }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_names_of_the_package_scripts() {
        let kind = |name| classify(name, "0.3.0");
        let deb = Some(Some(["ferrosky", "linux", "x86_64", "deb"]));
        assert_eq!(kind("ferrosky_0.3.0_amd64.deb"), deb);
        assert_eq!(
            kind("ferrosky-gui-0.3.0-1-aarch64.pkg.tar.zst"),
            Some(Some(["ferrosky-gui", "linux", "aarch64", "pacman"]))
        );
        assert_eq!(
            kind("Ferrosky-0.3.0-x64.msi"),
            Some(Some(["ferrosky", "windows", "x86_64", "msi"]))
        );
        assert_eq!(
            kind("Ferrosky-0.3.0-arm64.dmg"),
            Some(Some(["ferrosky", "macos", "aarch64", "dmg"]))
        );
        assert_eq!(kind("ferrosky-0.3.0-linux-x86_64.tar.gz"), Some(None));
        // The checksum is for people; an installed Ferrosky must not see them as packages.
        assert_eq!(kind("Ferrosky-0.3.0.apk"), Some(None));
        assert_eq!(kind("ferrosky-app-0.3.0-shell1.zip"), Some(None));
        assert_eq!(kind("Ferrosky-0.2.9.apk"), None);
        assert_eq!(kind("ferrosky-app-0.3.0-shell.zip"), None);
        assert_eq!(kind("ferrosky_0.2.9_amd64.deb"), None);
        assert_eq!(kind("notes.txt"), None);
    }

    #[test]
    fn takes_only_released_sections() {
        let text = "# Changelog\n\n## [Unreleased]\n\n- later\n\n## [0.3.0] - 2027-01-02\n\n\
                    ### Added\n\n- new\n\n## [0.2.0] - 2026-12-01\n\n- old\n";
        let changes = changes(text);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0]["version"], "0.3.0");
        assert_eq!(changes[0]["notes"], "### Added\n\n- new");
        assert_eq!(changes[1]["notes"], "- old");
    }
}
