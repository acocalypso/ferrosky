// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Locate the separately licensed data that ships with the daemon.

use ferrosky_app::config::DaemonConfig;
use std::path::{Path, PathBuf};

pub(super) fn resolve(config: &mut DaemonConfig, data: &Path) {
    if config.catalog_dir.is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(bin) = exe.parent() {
        config.catalog_dir = bundled(bin, &data.join("catalog"));
        // A daemon built from a checkout has no package around it: use the packs in the checkout.
        #[cfg(debug_assertions)]
        if config.catalog_dir.is_none() && !data.join("catalog").exists() {
            let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/catalog");
            config.catalog_dir = checkout.is_dir().then_some(checkout);
        }
    }
}

fn bundled(bin: &Path, local: &Path) -> Option<PathBuf> {
    // Preserve custom catalogues, including errors reading an existing pack.
    match std::fs::read_dir(local) {
        Ok(mut entries) => {
            if entries.any(|entry| {
                entry.is_err()
                    || entry.is_ok_and(|entry| {
                        entry.path().extension().is_some_and(|ext| ext == "fskpack")
                    })
            }) {
                return None;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let sibling = bin.join("ferrosky-catalog");
    if sibling.is_dir() {
        return Some(sibling);
    }
    let packaged = match bin.file_name()?.to_str()? {
        "service" => "ferrosky-catalog",
        "MacOS" => "Resources/catalog",
        "bin" => "share/ferrosky/catalog",
        _ => return None,
    };
    let dir = bin.parent()?.join(packaged);
    dir.is_dir().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_layouts_and_user_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let local = root.join("user");
        std::fs::create_dir(&local).unwrap();
        for (bin, path) in [
            ("debug", "debug/ferrosky-catalog"),
            ("bin", "share/ferrosky/catalog"),
            ("MacOS", "Resources/catalog"),
            ("service", "ferrosky-catalog"),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(&path).unwrap();
            assert_eq!(bundled(&root.join(bin), &local), Some(path));
        }
        std::fs::write(local.join("user.fskpack"), []).unwrap();
        assert_eq!(bundled(&root.join("debug"), &local), None);
        let mut cfg = DaemonConfig {
            catalog_dir: Some(local.clone()),
            ..Default::default()
        };
        resolve(&mut cfg, root);
        assert_eq!(cfg.catalog_dir, Some(local));
    }
}
