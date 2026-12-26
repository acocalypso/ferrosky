// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Byte-limited persistent cache for remote tiles. Explicit downloads live
//! outside this directory. All disk operations run on a blocking worker.
use crate::Tile;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// A survey image within one cache namespace.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Asset {
    /// Full sky preview.
    Allsky,
    /// Full resolution image.
    Tile(Tile),
}

impl Asset {
    fn name(self) -> String {
        match self {
            Self::Allsky => "allsky.jpg".into(),
            Self::Tile(tile) => format!("{}-{}.jpg", tile.order(), tile.index()),
        }
    }
    fn parse(name: &str) -> Option<Self> {
        if name == "allsky.jpg" {
            return Some(Self::Allsky);
        }
        let (order, index) = name.strip_suffix(".jpg")?.split_once('-')?;
        let key = Self::Tile(Tile::new(order.parse().ok()?, index.parse().ok()?).ok()?);
        (key.name() == name).then_some(key)
    }
}

/// One survey's process-local index. A file lock and generation counter
/// invalidate the index when another daemon updates it.
pub struct DiskCache {
    root: PathBuf,
    limit: u64,
    generation: Option<u64>,
    entries: HashMap<Asset, (SystemTime, u64)>,
    oldest: BTreeSet<(SystemTime, Asset)>,
    bytes: u64,
}

impl DiskCache {
    /// Open lazily. Zero budget disables storage.
    #[must_use]
    pub fn new(root: PathBuf, limit: u64) -> Self {
        Self {
            root,
            limit,
            generation: None,
            entries: HashMap::new(),
            oldest: BTreeSet::new(),
            bytes: 0,
        }
    }

    fn remove(&mut self, key: Asset) {
        if let Some((at, len)) = self.entries.remove(&key) {
            self.oldest.remove(&(at, key));
            self.bytes -= len;
        }
    }

    fn record(&mut self, key: Asset, path: &Path) -> io::Result<()> {
        let meta = path.metadata()?;
        let at = meta.modified()?;
        self.remove(key);
        self.entries.insert(key, (at, meta.len()));
        self.oldest.insert((at, key));
        self.bytes += meta.len();
        Ok(())
    }

    fn trim(&mut self, limit: u64) -> io::Result<()> {
        while self.bytes > limit {
            let Some(&(_, key)) = self.oldest.first() else {
                break;
            };
            match fs::remove_file(self.root.join(key.name())) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => self.remove(key),
            }
        }
        Ok(())
    }

    fn lock(&mut self) -> io::Result<fs::File> {
        fs::create_dir_all(&self.root)?;
        let mut file = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("generation"))?;
        file.lock()?;
        let mut raw = [0; 8];
        if file.read(&mut raw)? != 8 {
            raw = [0; 8];
        }
        let current = u64::from_le_bytes(raw);
        if self.generation.take() != Some(current) {
            self.entries.clear();
            self.oldest.clear();
            self.bytes = 0;
            for entry in fs::read_dir(&self.root)? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if let Some(key) = Asset::parse(&name) {
                    self.record(key, &entry.path())?;
                } else if name.strip_suffix(".part").and_then(Asset::parse).is_some() {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        let next = current.wrapping_add(1);
        file.rewind()?;
        file.write_all(&next.to_le_bytes())?;
        self.trim(self.limit)?;
        self.generation = Some(next);
        Ok(file)
    }

    /// Read and promote a tile. A missing file is a cache miss.
    ///
    /// # Errors
    /// Directory, locking or file access failures.
    pub fn get(&mut self, key: Asset) -> io::Result<Option<Vec<u8>>> {
        let _lock = self.lock()?;
        if !self.entries.contains_key(&key) {
            return Ok(None);
        }
        let path = self.root.join(key.name());
        let file = match fs::File::options().read(true).write(true).open(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.remove(key);
                return Ok(None);
            }
            result => result?,
        };
        file.set_modified(SystemTime::now())?;
        self.record(key, &path)?;
        let mut bytes = Vec::new();
        file.take(self.limit.saturating_add(1))
            .read_to_end(&mut bytes)?;
        Ok(((bytes.len() as u64) <= self.limit).then_some(bytes))
    }

    /// Store a complete response atomically. Oversized files bypass the cache.
    ///
    /// # Errors
    /// Filesystem or locking failures.
    pub fn put(&mut self, key: Asset, data: &[u8]) -> io::Result<()> {
        let len = data.len() as u64;
        if len > self.limit || len == 0 {
            return Ok(());
        }
        let _lock = self.lock()?;
        let path = self.root.join(key.name());
        let part = path.with_extension("jpg.part");
        let result = (|| {
            fs::write(&part, data)?;
            self.remove(key);
            self.trim(self.limit - len)?;
            fs::rename(&part, &path)?;
            self.record(key, &path)
        })();
        if result.is_err() {
            self.generation = None;
            let _ = fs::remove_file(part);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistent_byte_lru_recovers_after_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let open = || DiskCache::new(dir.path().into(), 10);
        let mut first = open();
        let mut second = open();
        let a = Asset::Allsky;
        let b = Asset::Tile(Tile::new(0, 1).unwrap());
        let c = Asset::Tile(Tile::new(0, 2).unwrap());
        first.put(a, b"aaaa").unwrap();
        second.put(b, b"bbbb").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(first.get(a).unwrap().unwrap(), b"aaaa");
        second.put(c, b"cccccc").unwrap();
        assert_eq!(first.get(b).unwrap(), None);
        first.put(a, &[1; 11]).unwrap();
        let part = dir.path().join("0-1.jpg.part");
        fs::write(&part, b"partial").unwrap();
        assert_eq!(open().get(a).unwrap().unwrap(), b"aaaa");
        assert!(!part.exists());
        assert_eq!(open().get(c).unwrap().unwrap(), b"cccccc");
    }
}
