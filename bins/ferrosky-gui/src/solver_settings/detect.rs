// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Look for installed tools without starting any candidates or walking a drive.

use super::Draft;
use std::env;
use std::path::{Path, PathBuf};

pub(super) fn program(path: &Path) -> bool {
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }
    #[cfg(not(any(windows, unix)))]
    {
        true
    }
}

pub(super) fn index(path: &Path) -> bool {
    ["manifest.json", "stars.bin", "cells.bin", "keys.bin"]
        .iter()
        .all(|file| path.join(file).is_file())
}

pub(super) fn database(dir: &Path) -> bool {
    let Ok(files) = dir.read_dir() else {
        return false;
    };
    files.take(256).flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some((prefix, suffix)) = name.split_once('_') else {
            return false;
        };
        prefix.len() == 3
            && matches!(prefix.as_bytes()[0], b'd' | b'w' | b'g' | b'h')
            && prefix.as_bytes()[1..].iter().all(u8::is_ascii_digit)
            && suffix.split_once('.').is_some_and(|(zone, ext)| {
                !zone.is_empty()
                    && zone.bytes().all(|c| c.is_ascii_digit())
                    && !ext.is_empty()
                    && ext.bytes().all(|c| c.is_ascii_digit())
            })
            && entry.path().is_file()
    })
}

pub(super) fn find(config: &Path, draft: &Draft) -> Draft {
    let mut bins = Vec::new();
    let mut data = Vec::new();
    if let Some(dir) = config.parent() {
        bins.push(dir.join("solvers/arcsec-0.7.1"));
        data.extend([
            dir.join("solvers/arcsec-d50"),
            dir.join("solvers/skyshot-full"),
        ]);
    }
    for key in ["ARCSEC_CATALOG_DIR", "SKYSHOT_INDEX", "ASTAP_DB"] {
        if let Some(dir) = env::var_os(key) {
            data.push(PathBuf::from(dir));
        }
    }
    for text in [&draft.arcsec, &draft.skyshot, &draft.astap] {
        if let Some(dir) = Path::new(text.trim()).parent() {
            data.push(dir.to_owned());
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        bins.extend([dir.to_owned(), dir.join("solvers")]);
    }
    for key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
        "XDG_DATA_HOME",
        "HOME",
        "USERPROFILE",
    ] {
        if let Some(dir) = env::var_os(key).map(PathBuf::from) {
            for sub in [
                "arcsec",
                "astap",
                "skyshot",
                "PlateSolve2",
                "PlateSolve3",
                "AllSkEye",
                "All Sky Plate Solver",
                "PlateSolve 3",
                "PlateSolve 2",
                "Programs/Arcsec",
                "Programs/ASTAP",
                "Programs/Skyshot",
                ".cargo/bin",
                ".local/bin",
            ] {
                bins.push(dir.join(sub));
            }
            for sub in [
                "arcsec/catalogs",
                ".local/share/arcsec/catalogs",
                "Library/Application Support/arcsec/catalogs",
                "skyshot",
                "skyshot-full",
                ".local/share/skyshot",
            ] {
                data.push(dir.join(sub));
            }
        }
    }
    #[cfg(unix)]
    for dir in [
        "/usr/local/bin",
        "/usr/bin",
        "/opt/astap",
        "/opt/skyshot",
        "/opt/homebrew/bin",
        "/Applications/ASTAP.app/Contents/MacOS",
        "/Applications/ASTAP.app/Contents/Resources",
    ] {
        bins.push(PathBuf::from(dir));
    }
    if let Some(path) = env::var_os("PATH") {
        bins.extend(env::split_paths(&path));
    }
    locate(&bins, data)
}

fn locate(bins: &[PathBuf], mut data: Vec<PathBuf>) -> Draft {
    let find_tool = |names: &[&str]| {
        names.iter().find_map(|name| {
            let filename = format!("{name}{}", env::consts::EXE_SUFFIX);
            bins.iter()
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(&filename))
                .find(|file| program(file))
        })
    };
    let arcsec = find_tool(&["arcsec"]);
    let skyshot = find_tool(&["skyshot"]);
    let astap = find_tool(&["astap_cli", "astap"]);
    for exe in [&arcsec, &skyshot, &astap].into_iter().flatten() {
        if let Some(dir) = exe.parent() {
            data.push(dir.to_owned());
        }
    }
    data.retain(|dir| dir.is_absolute());
    let database = data.iter().find(|dir| database(dir)).cloned();
    let index = data
        .iter()
        .flat_map(|p| [p.clone(), p.join("index"), p.join("full/index")])
        .find(|p| index(p));
    let display = |p: Option<PathBuf>| {
        p.and_then(|v| v.into_os_string().into_string().ok())
            .unwrap_or_default()
    };
    Draft {
        arcsec: display(arcsec),
        database: display(database),
        skyshot: display(skyshot),
        index: display(index),
        astap: display(astap),
        extra: [
            display(find_tool(&["solve-field"])),
            display(
                cfg!(windows)
                    .then(|| find_tool(&["PlateSolve3", "PS3CLI"]))
                    .flatten(),
            ),
            display(cfg!(windows).then(|| find_tool(&["PlateSolve2"])).flatten()),
            display(
                cfg!(windows)
                    .then(|| find_tool(&["PlateSolver", "AllSkyPlateSolver"]))
                    .flatten(),
            ),
        ],
        ..Draft::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_executable_variants_and_only_recognizable_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["arcsec", "astap", "astap_cli", "skyshot"] {
            let file = root.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            std::fs::write(&file, b"fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let bins = [root.to_owned()];
        let first = locate(&bins, vec![]);
        assert!(first.astap.contains("astap_cli"));
        assert!(first.skyshot.contains("skyshot") && first.arcsec.contains("arcsec"));
        assert!(first.database.is_empty() && first.index.is_empty());
        std::fs::write(root.join("d50_0101.1476"), b"fixture").unwrap();
        let idx = root.join("index");
        std::fs::create_dir(&idx).unwrap();
        for name in ["manifest.json", "stars.bin", "cells.bin", "keys.bin"] {
            std::fs::write(idx.join(name), b"fixture").unwrap();
        }
        let second = locate(&bins, vec![]);
        assert_eq!(Path::new(&second.database), root);
        assert_eq!(Path::new(&second.index), idx);
    }
}
