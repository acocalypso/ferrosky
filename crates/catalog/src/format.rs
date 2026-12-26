// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Versioned little-endian pack format, memory-mapped on load.
//!
//! Layout (all integers little endian):
//!
//! | section | size |
//! |---|---|
//! | magic `FSKCAT2\0`, metadata length, object count, key count, key bytes | 24 |
//! | manifest JSON | metadata length |
//! | object references: payload offset `u64`, length `u32` | 12 per object |
//! | summaries: RA, Dec, magnitude, size as `f64` (NaN when unknown) | 32 per object |
//! | key references: key offset `u32`, length `u32`, object `u32`, sorted by key | 12 per key |
//! | key text, concatenated in sorted order | key bytes |
//! | object payloads (JSON) | rest |
//!
//! Nothing is copied at open: the file is mapped and every table is read in place, so a pack
//! costs only the pages a query touches. Structure is verified in constant time on open;
//! every later access is bounds checked, so a corrupt pack yields misses, never a crash.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use memmap2::Mmap;
use sha2::{Digest as _, Sha256};

use crate::{
    CatalogObject, Distribution, PackManifest, atlas, constellation_at, normalize_identifier,
};

const MAGIC: [u8; 8] = *b"FSKCAT2\0";
const HEADER_BYTES: usize = 24;
const REFERENCE_BYTES: usize = 12;
const SUMMARY_BYTES: usize = 32;
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OBJECTS: u32 = 2_000_000;
const MAX_KEYS: u32 = 8_000_000;
const MAX_KEY_BYTES: u32 = 256 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn json_error(error: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn checked_u32(length: usize) -> io::Result<u32> {
    u32::try_from(length).map_err(|_| invalid("catalogue pack field is too large"))
}

/// Build an atomic pack from one normalized Celestia Atlas JSON dataset.
///
/// The returned manifest includes the input hash, provenance defaults from the source metadata,
/// the distribution tier implied by the licence, and the object count. Datasets with no known
/// licence are always local-build only.
pub fn build_pack(
    source: &Path,
    destination: &Path,
    manifest: &PackManifest,
) -> io::Result<PackManifest> {
    if manifest.id.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "catalogue pack needs an identifier",
        ));
    }
    let mut source_bytes = Vec::new();
    File::open(source)?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut source_bytes)?;
    if source_bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(invalid("normalized catalogue exceeds the build limit"));
    }
    let source_hash = hex::encode(Sha256::digest(&source_bytes));
    let input = serde_json::from_slice(&source_bytes).map_err(json_error)?;
    drop(source_bytes);
    let (metadata, objects) = atlas::records(input)?;
    let mut manifest = manifest.clone();
    atlas::merge_metadata(&mut manifest, &metadata);
    manifest.source_sha256 = source_hash;
    manifest.apply_distribution_policy();
    manifest.object_count = checked_u32(objects.len())?;
    if manifest.object_count > MAX_OBJECTS {
        return Err(invalid("too many objects in catalogue"));
    }
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(parent)?;
    write_pack(
        &mut BufWriter::new(temporary.as_file_mut()),
        &manifest,
        objects,
    )?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(manifest)
}

fn write_pack(
    output: &mut impl Write,
    manifest: &PackManifest,
    objects: Vec<CatalogObject>,
) -> io::Result<()> {
    let metadata = serde_json::to_vec(manifest).map_err(json_error)?;
    let mut terms = Vec::new();
    let mut payloads = Vec::with_capacity(objects.len());
    let mut summaries = Vec::with_capacity(objects.len());
    for (ordinal, item) in objects.into_iter().enumerate() {
        let ordinal = checked_u32(ordinal)?;
        let aliases = [&item.id, &item.name].into_iter().chain(&item.aliases);
        for key in aliases
            .map(|alias| normalize_identifier(alias))
            .filter(|key| !key.is_empty())
        {
            terms.push((key, ordinal));
        }
        summaries.push([
            item.ra_deg.unwrap_or(f64::NAN),
            item.dec_deg.unwrap_or(f64::NAN),
            item.magnitude.unwrap_or(f64::NAN),
            item.size_arcmin.unwrap_or(f64::NAN),
        ]);
        let bytes = serde_json::to_vec(&item).map_err(json_error)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(invalid("catalogue object exceeds record size limit"));
        }
        payloads.push(bytes);
    }
    terms.sort_unstable();
    terms.dedup();
    let key_bytes = terms.iter().try_fold(0_u32, |total, (key, _)| {
        total
            .checked_add(checked_u32(key.len())?)
            .ok_or_else(|| invalid("catalogue key table is too large"))
    })?;
    let key_count = checked_u32(terms.len())?;
    if metadata.len() > MAX_RECORD_BYTES || key_bytes > MAX_KEY_BYTES || key_count > MAX_KEYS {
        return Err(invalid("catalogue indexes exceed pack limits"));
    }
    output.write_all(&MAGIC)?;
    for value in [
        checked_u32(metadata.len())?,
        manifest.object_count,
        key_count,
        key_bytes,
    ] {
        output.write_all(&value.to_le_bytes())?;
    }
    output.write_all(&metadata)?;
    let mut position = 0_u64;
    for bytes in &payloads {
        let length = checked_u32(bytes.len())?;
        output.write_all(&position.to_le_bytes())?;
        output.write_all(&length.to_le_bytes())?;
        position += u64::from(length);
    }
    for summary in &summaries {
        for value in summary {
            output.write_all(&value.to_le_bytes())?;
        }
    }
    let mut position = 0_u32;
    for (key, ordinal) in &terms {
        let length = checked_u32(key.len())?;
        for value in [position, length, *ordinal] {
            output.write_all(&value.to_le_bytes())?;
        }
        position += length;
    }
    for (key, _) in terms {
        output.write_all(key.as_bytes())?;
    }
    for bytes in payloads {
        output.write_all(&bytes)?;
    }
    output.flush()
}

/// Position, brightness and size of an object, readable without decoding its record.
#[derive(Clone, Copy, Debug)]
pub(super) struct Summary {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub magnitude: f64,
    pub size_arcmin: f64,
}

#[derive(Debug)]
pub(super) struct Pack {
    pub manifest: PackManifest,
    map: Mmap,
    object_count: u32,
    key_count: u32,
    objects_at: usize,
    summaries_at: usize,
    entries_at: usize,
    keys_at: usize,
    key_bytes: usize,
    payload_at: usize,
}

#[derive(Clone, Copy)]
pub(super) enum Rank {
    Exact,
    Prefix,
    Substring,
}

/// Map a file read-only.
#[allow(unsafe_code)]
fn map_file(file: &File) -> io::Result<Mmap> {
    // SAFETY: the mapping is read-only and private. Packs are written once to a temporary
    // file and renamed into place (see `build_pack`), never modified in place, so the mapped
    // bytes do not change while the process runs. All accesses are bounds checked.
    unsafe { Mmap::map(file) }
}

impl Pack {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let map = map_file(&file)?;
        let length = map.len();
        if length < HEADER_BYTES || map[..8] != MAGIC {
            return Err(invalid("unsupported catalogue pack format"));
        }
        let word = |at: usize| u32::from_le_bytes([map[at], map[at + 1], map[at + 2], map[at + 3]]);
        let (metadata_len, object_count, key_count, key_bytes) =
            (word(8), word(12), word(16), word(20));
        if metadata_len as usize > MAX_RECORD_BYTES
            || object_count > MAX_OBJECTS
            || key_count > MAX_KEYS
            || key_bytes > MAX_KEY_BYTES
        {
            return Err(invalid("invalid catalogue pack lengths"));
        }
        let objects_at = HEADER_BYTES + metadata_len as usize;
        let summaries_at = objects_at + REFERENCE_BYTES * object_count as usize;
        let entries_at = summaries_at + SUMMARY_BYTES * object_count as usize;
        let keys_at = entries_at + REFERENCE_BYTES * key_count as usize;
        let payload_at = keys_at + key_bytes as usize;
        if payload_at > length {
            return Err(invalid("truncated catalogue pack"));
        }
        let manifest: PackManifest =
            serde_json::from_slice(&map[HEADER_BYTES..objects_at]).map_err(json_error)?;
        if manifest.id.trim().is_empty()
            || manifest.object_count != object_count
            || (manifest.distribution != Distribution::LocalBuildOnly
                && manifest.license.as_deref().is_none_or(str::is_empty))
        {
            return Err(invalid("invalid catalogue pack manifest"));
        }
        let pack = Self {
            manifest,
            map,
            object_count,
            key_count,
            objects_at,
            summaries_at,
            entries_at,
            keys_at,
            key_bytes: key_bytes as usize,
            payload_at,
        };
        // Constant-time structural check: the payloads must exactly fill the file.
        let payload_len = length - payload_at;
        let expected = match object_count.checked_sub(1) {
            None => 0,
            Some(last) => {
                let (offset, len) = pack
                    .object_ref(last)
                    .ok_or_else(|| invalid("invalid catalogue record range"))?;
                offset
                    .checked_add(u64::from(len))
                    .ok_or_else(|| invalid("invalid catalogue record range"))?
            }
        };
        if expected != payload_len as u64 {
            return Err(invalid("catalogue payload does not match the pack length"));
        }
        Ok(pack)
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let bytes = self.map.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn f64_at(&self, at: usize) -> Option<f64> {
        let bytes = self.map.get(at..at + 8)?;
        Some(f64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn object_ref(&self, record: u32) -> Option<(u64, u32)> {
        if record >= self.object_count {
            return None;
        }
        let at = self.objects_at + REFERENCE_BYTES * record as usize;
        let offset = u64::from_le_bytes(self.map.get(at..at + 8)?.try_into().ok()?);
        Some((offset, self.u32_at(at + 8)?))
    }

    /// Decode one object record.
    pub fn object(&self, record: u32) -> io::Result<CatalogObject> {
        let (offset, length) = self
            .object_ref(record)
            .ok_or_else(|| invalid("invalid catalogue record reference"))?;
        let start = usize::try_from(offset)
            .ok()
            .and_then(|offset| offset.checked_add(self.payload_at))
            .ok_or_else(|| invalid("invalid catalogue record range"))?;
        let bytes = start
            .checked_add(length as usize)
            .and_then(|end| self.map.get(start..end))
            .ok_or_else(|| invalid("invalid catalogue record range"))?;
        let mut item: CatalogObject = serde_json::from_slice(bytes).map_err(json_error)?;
        // Many sources do not name it, so the position decides.
        if item.constellation.is_none() {
            item.constellation = item
                .ra_deg
                .zip(item.dec_deg)
                .and_then(|(ra, dec)| constellation_at(ra, dec))
                .map(str::to_owned);
        }
        Ok(item)
    }

    /// Position, magnitude and size of one object without decoding it.
    pub fn summary(&self, record: u32) -> Option<Summary> {
        if record >= self.object_count {
            return None;
        }
        let at = self.summaries_at + SUMMARY_BYTES * record as usize;
        Some(Summary {
            ra_deg: self.f64_at(at)?,
            dec_deg: self.f64_at(at + 8)?,
            magnitude: self.f64_at(at + 16)?,
            size_arcmin: self.f64_at(at + 24)?,
        })
    }

    /// `(start, length, record)` of one key reference.
    fn entry(&self, index: u32) -> Option<(usize, usize, u32)> {
        if index >= self.key_count {
            return None;
        }
        let at = self.entries_at + REFERENCE_BYTES * index as usize;
        Some((
            self.u32_at(at)? as usize,
            self.u32_at(at + 4)? as usize,
            self.u32_at(at + 8)?,
        ))
    }

    fn key_blob(&self) -> &[u8] {
        self.map
            .get(self.keys_at..self.keys_at + self.key_bytes)
            .unwrap_or_default()
    }

    fn key(&self, index: u32) -> &[u8] {
        self.entry(index)
            .and_then(|(start, length, _)| self.key_blob().get(start..start.checked_add(length)?))
            .unwrap_or_default()
    }

    /// First entry whose key is not smaller than `query`.
    fn lower_bound(&self, query: &[u8]) -> u32 {
        let (mut low, mut high) = (0, self.key_count);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.key(middle) < query {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// Records whose normalized keys match `query` at the given rank, in catalogue order.
    pub fn hits(&self, query: &str, rank: Rank) -> Vec<u32> {
        let needle = query.as_bytes();
        let start = self.lower_bound(needle);
        let mut records = Vec::new();
        match rank {
            Rank::Exact => {
                for index in start..self.key_count {
                    if self.key(index) != needle {
                        break;
                    }
                    records.extend(self.entry(index).map(|entry| entry.2));
                }
            }
            Rank::Prefix => {
                for index in start..self.key_count {
                    let key = self.key(index);
                    if !key.starts_with(needle) {
                        break;
                    }
                    if key != needle {
                        records.extend(self.entry(index).map(|entry| entry.2));
                    }
                }
            }
            Rank::Substring => self.substring_hits(needle, &mut records),
        }
        records.sort_unstable();
        records.dedup();
        records
    }

    /// Scan the concatenated key text once, then map each match back to its key.
    fn substring_hits(&self, needle: &[u8], records: &mut Vec<u32>) {
        let blob = self.key_blob();
        let finder = memchr::memmem::Finder::new(needle);
        let mut position = 0;
        while let Some(found) = finder.find(&blob[position..]) {
            let at = position + found;
            let Some(index) = self.entry_containing(at) else {
                break;
            };
            let Some((start, length, record)) = self.entry(index) else {
                break;
            };
            if at + needle.len() > start + length {
                // The match straddles two keys.
                position = at + 1;
                continue;
            }
            if at != start {
                records.push(record);
            }
            position = start + length.max(1);
        }
    }

    /// The key whose text covers byte `at` of the key blob.
    fn entry_containing(&self, at: usize) -> Option<u32> {
        let (mut low, mut high) = (0, self.key_count);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.entry(middle)?.0 <= at {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low.checked_sub(1)
    }
}
