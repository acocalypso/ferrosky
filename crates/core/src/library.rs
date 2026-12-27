// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! File names of installed shared libraries.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// The library `file` in `directory`, also when only a versioned name is there.
///
/// Linux distributions often ship `libname.so.1` and leave `libname.so` to a development package.
/// The highest version wins. Other file names are only found as they are.
#[must_use]
pub fn installed(directory: &Path, file: &str) -> Option<PathBuf> {
    let exact = directory.join(file);
    if exact.is_file() {
        return Some(exact);
    }
    if Path::new(file).extension().is_none_or(|ext| ext != "so") {
        return None;
    }
    fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let version = version(name.to_str()?, file)?;
            let path = entry.path();
            path.is_file().then_some((version, path))
        })
        .max()
        .map(|(_, path)| path)
}

/// The numbers after `file` in `name`, for example `[1, 41]` of `libname.so.1.41`.
fn version(name: &str, file: &str) -> Option<Vec<u64>> {
    name.strip_prefix(file)?
        .strip_prefix('.')?
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_versioned_library_is_found_without_its_development_link() {
        let dir = tempfile::tempdir().unwrap();
        let find = |file| installed(dir.path(), file);
        assert_eq!(find("libcam.so"), None);
        for file in [
            "libcam.so.1.9",
            "libcam.so.1.41",
            "libcam.so.old",
            "libcamera.so.7",
            "cam.dll.2",
        ] {
            fs::write(dir.path().join(file), []).unwrap();
        }
        assert_eq!(find("libcam.so"), Some(dir.path().join("libcam.so.1.41")));
        assert_eq!(find("cam.dll"), None);
        fs::write(dir.path().join("libcam.so"), []).unwrap();
        assert_eq!(find("libcam.so"), Some(dir.path().join("libcam.so")));
    }
}
