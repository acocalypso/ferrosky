// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Blocking file operations relative to pre-opened directory capabilities.

mod image;

pub use image::{MAX_IMAGE_FILE_BYTES, is_raw_path};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, OpenOptions};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::time::SystemTime;

/// Root aliases configured by the daemon operator.
#[derive(Default)]
pub struct FileBrowser {
    roots: BTreeMap<String, Dir>,
}

/// Metadata for a regular file or directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Final component relative to the requested directory.
    pub name: String,
    /// Whether this entry is a directory.
    pub directory: bool,
    /// Regular file size in bytes.
    pub size_bytes: Option<u64>,
    /// Modification time if supplied by the filesystem.
    pub modified_at: Option<SystemTime>,
}

/// Atomic upload. The partial file is removed if the upload does not commit.
pub struct Upload {
    parent: Dir,
    temporary: String,
    target: String,
}

impl Upload {
    /// Flushes filesystem data and publishes a complete file through a same-directory rename.
    /// Existing files at the destination are atomically replaced.
    pub fn commit(self, file: File) -> io::Result<()> {
        file.sync_all()?;
        drop(file);
        self.parent
            .rename(&self.temporary, &self.parent, &self.target)
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = self.parent.remove_file(&self.temporary);
    }
}

impl FileBrowser {
    /// Open configured absolute directories without creating them.
    pub fn open_roots(paths: &BTreeMap<String, PathBuf>) -> io::Result<Self> {
        let mut roots = BTreeMap::new();
        for (alias, path) in paths {
            if alias.is_empty()
                || alias.len() > 64
                || !alias
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || !path.is_absolute()
            {
                return Err(invalid(
                    "file root requires an alias and absolute directory",
                ));
            }
            roots.insert(
                alias.clone(),
                Dir::open_ambient_dir(path, ambient_authority())?,
            );
        }
        Ok(Self { roots })
    }

    /// Configured alias names, in sorted order.
    pub fn roots(&self) -> impl Iterator<Item = &str> {
        self.roots.keys().map(String::as_str)
    }

    fn root(&self, alias: &str) -> io::Result<&Dir> {
        self.roots
            .get(alias)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown file root"))
    }

    /// List up to `limit` entries after the supplied final component in lexical order.
    /// Other types and names that cannot be addressed by the API are omitted.
    pub fn list(
        &self,
        alias: &str,
        path: &str,
        after: Option<&str>,
        limit: usize,
    ) -> io::Result<(Vec<Entry>, bool)> {
        if !(1..=1000).contains(&limit) || after.is_some_and(|name| !safe_name(name)) {
            return Err(invalid("invalid file listing cursor or limit"));
        }
        let dir = self.root(alias)?.open_dir(relative_path(path, true)?)?;
        let mut entries = BTreeMap::new();
        for item in dir.entries()? {
            let item = item?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if !safe_name(&name) || after.is_some_and(|after| name.as_str() <= after) {
                continue;
            }
            let metadata = match item.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if let Some(value) = entry(&name, &metadata) {
                entries.insert(name, value);
                if entries.len() > limit + 1 {
                    entries.pop_last();
                }
            }
        }
        let more = entries.len() > limit;
        Ok((entries.into_values().take(limit).collect(), more))
    }

    /// Inspect a regular file or directory.
    pub fn stat(&self, alias: &str, path: &str) -> io::Result<Entry> {
        let metadata = self
            .root(alias)?
            .symlink_metadata(relative_path(path, true)?)?;
        entry(path.rsplit('/').next().unwrap_or_default(), &metadata)
            .ok_or_else(|| invalid("expected a regular file or directory"))
    }

    /// Open an existing regular file for streaming, preserving the confined file handle.
    pub fn read(&self, alias: &str, path: &str) -> io::Result<File> {
        let root = self.root(alias)?;
        let path = relative_path(path, false)?;
        if !root.symlink_metadata(path)?.is_file() {
            return Err(invalid("expected a regular file"));
        }
        let file = root.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("expected a regular file"));
        }
        Ok(file.into_std())
    }

    /// Create a single directory. Its parent must already exist.
    pub fn mkdir(&self, alias: &str, path: &str) -> io::Result<()> {
        self.root(alias)?.create_dir(relative_path(path, false)?)
    }

    /// Move within one configured root, replacing an existing compatible destination.
    pub fn rename(&self, alias: &str, source: &str, target: &str) -> io::Result<()> {
        let root = self.root(alias)?;
        root.rename(
            relative_path(source, false)?,
            root,
            relative_path(target, false)?,
        )
    }

    /// Remove a regular file or an empty directory.
    pub fn delete(&self, alias: &str, path: &str) -> io::Result<()> {
        let root = self.root(alias)?;
        let path = relative_path(path, false)?;
        let metadata = root.symlink_metadata(path)?;
        if metadata.is_dir() {
            root.remove_dir(path)
        } else if metadata.is_file() {
            root.remove_file(path)
        } else {
            Err(invalid("expected a regular file or directory"))
        }
    }

    /// Create a private partial file and obtain its atomic publisher.
    pub fn begin_upload(&self, alias: &str, path: &str) -> io::Result<(File, Upload)> {
        let path = relative_path(path, false)?;
        let (parent, target) = path.rsplit_once('/').unwrap_or((".", path));
        let parent = self.root(alias)?.open_dir(parent)?;
        let temporary = format!(".ferrosky-{}.part", uuid::Uuid::new_v4().simple());
        let file = parent.open_with(&temporary, OpenOptions::new().write(true).create_new(true))?;
        Ok((
            file.into_std(),
            Upload {
                parent,
                temporary,
                target: target.to_owned(),
            },
        ))
    }
}

fn entry(name: &str, metadata: &Metadata) -> Option<Entry> {
    (metadata.is_dir() || metadata.is_file()).then(|| Entry {
        name: name.to_owned(),
        directory: metadata.is_dir(),
        size_bytes: metadata.is_file().then(|| metadata.len()),
        modified_at: metadata
            .modified()
            .ok()
            .map(cap_std::time::SystemTime::into_std),
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn relative_path(path: &str, allow_root: bool) -> io::Result<&str> {
    if path.is_empty() && allow_root {
        return Ok(".");
    }
    if path.len() > 4096 || !path.split('/').all(safe_name) {
        return Err(invalid("expected a relative file path"));
    }
    Ok(path)
}

fn safe_name(name: &str) -> bool {
    // Longest component accepted by common file systems; also keeps uploads from failing late.
    if name.is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || name.starts_with(".ferrosky-")
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '<' | '>' | '|' | '?' | '*' | '"')
        })
    {
        return false;
    }
    // Cross-platform names must also avoid the Windows device namespace.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::Path;

    fn browser(path: &Path) -> FileBrowser {
        FileBrowser::open_roots(&BTreeMap::from([("images".to_owned(), path.to_owned())])).unwrap()
    }

    #[test]
    fn sorted_atomic_file_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let store = browser(dir.path());
        store.mkdir("images", "session").unwrap();
        let (mut file, publish) = store.begin_upload("images", "session/target.fits").unwrap();
        file.write_all(b"frame").unwrap();
        assert!(!store.list("images", "session", None, 4).unwrap().1);
        assert_eq!(store.list("images", "session", None, 4).unwrap().0, []);
        publish.commit(file).unwrap();
        store
            .rename("images", "session/target.fits", "session/a.fits")
            .unwrap();
        let mut content = Vec::new();
        store
            .read("images", "session/a.fits")
            .unwrap()
            .read_to_end(&mut content)
            .unwrap();
        assert_eq!(content, b"frame");
        store.mkdir("images", "session/b").unwrap();
        let (first, more) = store.list("images", "session", None, 1).unwrap();
        assert!(more);
        assert_eq!(first[0].name, "a.fits");
        assert_eq!(
            store
                .list("images", "session", Some("a.fits"), 1)
                .unwrap()
                .0[0]
                .name,
            "b"
        );
        store.delete("images", "session/a.fits").unwrap();
        store.delete("images", "session/b").unwrap();
        store.delete("images", "session").unwrap();
    }

    #[test]
    fn confines_paths_and_hides_partial_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let store = browser(dir.path());
        for invalid in [
            "/absolute",
            "../neighbor",
            "sub/../other",
            "C:/data",
            "dir\\name",
            "COM1.fits",
        ] {
            assert_eq!(
                store.stat("images", invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let (file, pending) = store.begin_upload("images", "cancelled").unwrap();
        drop(file);
        drop(pending);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(store.delete("images", "").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn confined_handles_reject_links_outside_the_root() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), root.path().join("outside")).unwrap();
        let store = browser(root.path());
        assert!(store.list("images", "outside", None, 10).is_err());
        assert!(store.mkdir("images", "outside/sub").is_err());
        assert!(store.begin_upload("images", "outside/new").is_err());
    }
}
