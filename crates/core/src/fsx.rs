// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filesystem helpers: atomic writes and `.part` paths.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Path of the in-progress file for `final_path`: `<name>.part`.
#[must_use]
pub fn part_path(final_path: &Path) -> PathBuf {
    let mut name = final_path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    final_path.with_file_name(name)
}

/// Atomically replace `path` with `bytes`: write a temp file in the same directory,
/// `sync_all`, rename over the target, then fsync the directory (unix).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomically(path, bytes, false)
}

/// [`atomic_write`] for files that hold secrets: on Unix the file is created with mode `0600`
/// (owner read and write only), also when it replaces a file with wider permissions.
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomically(path, bytes, true)
}

fn create_part(tmp: &Path, private: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(tmp)?;
        // An existing `.part` keeps its old mode; tighten it explicitly.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        return Ok(file);
    }
    #[cfg(not(unix))]
    let _ = private;
    options.open(tmp)
}

fn write_atomically(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    let tmp = part_path(path);
    let result = (|| {
        let mut f = create_part(&tmp, private)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_path_appends() {
        assert_eq!(
            part_path(Path::new("a/b.fits")),
            PathBuf::from("a/b.fits.part")
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_write_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("secret.json");
        atomic_write(&p, b"{}").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write_private(&p, b"{}").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn atomic_write_leaves_no_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.json");
        atomic_write(&p, b"one").unwrap();
        atomic_write(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn crash_leftover_tmp_is_ignored_and_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.json");
        atomic_write(&p, b"good").unwrap();
        // Simulated crash: a stale partial temp file exists; the final file is intact.
        std::fs::write(part_path(&p), b"gar").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"good");
        atomic_write(&p, b"better").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"better");
        assert!(!part_path(&p).exists());
    }
}
