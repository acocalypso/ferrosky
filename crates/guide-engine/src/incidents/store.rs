// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Incidents/IncidentStore.cs

//! Incidents on disk, one folder per incident (C# `IncidentStore`).
//!
//! The records ([`IncidentImageKind`], [`IncidentImage`], [`IncidentStoreOptions`],
//! [`IncidentStoreUsage`]) and the [`IncidentStore`]. JSON files are written like the C#
//! `IncidentStore.Json` options (see [`super::model`]), so folders written by PINS read back and
//! vice versa. Archives are written with the `zip` crate (deflate only, ARCHITECTURE §10.1).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::model::{Incident, IncidentFrameRecord, IncidentFramesOmitted, IncidentKind, net_json};
use crate::core::clock::Time;
use crate::imaging::fits_writer;

/// Kind of a stored incident image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum IncidentImageKind {
    /// The whole processed frame, mean-binned by `Incident::context_binning`.
    #[default]
    Context,
    /// A full-resolution processed frame of a key moment.
    Key,
    /// A star crop (primary or secondary), full resolution.
    Crop,
}

/// One stored image of an incident frame. Positions are sensor (frame) pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentImage {
    /// Frame number.
    pub frame: i64,
    /// Image kind.
    pub kind: IncidentImageKind,
    /// Crops: index of the star in the frame's star list; 0 otherwise.
    pub star: i32,
    /// Left edge in sensor pixels (0 for context and key images).
    pub x0: i32,
    /// Top edge in sensor pixels.
    pub y0: i32,
    /// Width in the image's own pixels; one pixel covers `binning` × `binning` sensor pixels.
    pub width: i32,
    /// Height in the image's own pixels.
    pub height: i32,
    /// Binning.
    pub binning: i32,
    /// Exposure start (or the frame time when unknown).
    pub time: Time,
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Row-major 16-bit pixels.
    pub pixels: Vec<u16>,
    /// Extra FITS keywords (preprocessing), values as FITS values (strings quoted).
    pub keywords: Option<BTreeMap<String, String>>,
}

impl Default for IncidentImage {
    fn default() -> Self {
        Self {
            frame: 0,
            kind: IncidentImageKind::Context,
            star: 0,
            x0: 0,
            y0: 0,
            width: 0,
            height: 0,
            binning: 1,
            time: Time::UNIX_EPOCH,
            exposure_ms: 0.0,
            pixels: Vec::new(),
            keywords: None,
        }
    }
}

/// Disk budgets of an [`IncidentStore`], per class (real equipment / simulator). An incident
/// takes about 40-45 MB for a single occurrence and 70-100 MB when ongoing, so the default budget
/// keeps the last 10-25 real incidents; hosts on small SD cards lower `budget_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IncidentStoreOptions {
    /// Budget of the real incidents: 1000 MB, about 10-25 incidents.
    pub budget_bytes: i64,
    /// Most real incidents kept, whatever their size: keeps the list and the startup scan short.
    pub max_incidents: i32,
    /// Budget of the simulator incidents: 200 MB, kept apart so that tests never rotate out real
    /// incidents.
    pub simulator_budget_bytes: i64,
    /// Most simulator incidents kept.
    pub simulator_max_incidents: i32,
    /// Images are left out when saving them would leave less free disk space than this: 2 GB
    /// keeps room for the night's images, which matter more than an incident's frames.
    pub min_free_bytes: i64,
}

impl IncidentStoreOptions {
    /// One megabyte (MiB), the unit of the budgets.
    pub const MB: i64 = 1024 * 1024;
}

impl Default for IncidentStoreOptions {
    fn default() -> Self {
        Self {
            budget_bytes: 1000 * Self::MB,
            max_incidents: 50,
            simulator_budget_bytes: 200 * Self::MB,
            simulator_max_incidents: 50,
            min_free_bytes: 2048 * Self::MB,
        }
    }
}

/// Disk use of an [`IncidentStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IncidentStoreUsage {
    /// Bytes of the real incidents.
    pub bytes: i64,
    /// Number of real incidents.
    pub count: i32,
    /// Bytes of the simulator incidents.
    pub simulator_bytes: i64,
    /// Number of simulator incidents.
    pub simulator_count: i32,
}

/// Free bytes on the disk of a folder (tests inject it).
pub type FreeBytesFn = Box<dyn Fn(&Path) -> u64 + Send + Sync>;

/// Subscriber of [`IncidentStore::on_saved`].
type SavedFn = Arc<dyn Fn(&Incident) + Send + Sync>;

/// Subscriber of [`IncidentStore::on_deleted`].
type DeletedFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Incidents on disk, one folder per incident: `incident.json` (the [`Incident`] with all
/// frames), `summary.json` (the same without frames, for fast listing; it also holds the kept
/// flag), the images as multi-HDU 16-bit FITS (`context.fits`, `crops.fits`, `key.fits`) and
/// `images.json` (HDU offsets for random access). Budgets per class (real / simulator) rotate
/// out the oldest incidents that are not kept; a disk-space guard leaves the images out when the
/// disk runs full. Thread-safe; folders that cannot be read are skipped.
///
/// Every method does synchronous file I/O: hosts call it from a blocking thread
/// (`spawn_blocking`, a device thread), never from a tokio worker thread.
pub struct IncidentStore {
    directory: PathBuf,
    free_bytes: FreeBytesFn,
    state: Mutex<State>,
    saved: Mutex<Vec<SavedFn>>,
    deleted: Mutex<Vec<DeletedFn>>,
}

/// What C# guards with `gate`.
struct State {
    summaries: Option<HashMap<String, Incident>>,
    options: IncidentStoreOptions,
    reserved: HashSet<String>,
    index_cache: Option<(String, Arc<ImageIndex>)>,
}

impl std::fmt::Debug for IncidentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncidentStore")
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Old enough that no save, also of another store on this folder, can still be writing it.
const PARTIAL_ABANDONED_AFTER: Duration = Duration::from_secs(3600);

impl IncidentStore {
    /// File name of the full record.
    pub const INCIDENT_FILE: &str = "incident.json";
    /// File name of the summary.
    pub const SUMMARY_FILE: &str = "summary.json";
    /// File name of the image index.
    pub const INDEX_FILE: &str = "images.json";

    /// A store in `dir` (created when needed). `free_bytes` gives the free bytes on the disk of
    /// a folder; without it the disk-space guard is off (the engine has no portable free-space
    /// query; C# falls back to `long.MaxValue` the same way when the drive cannot be read), so
    /// hosts pass one.
    #[must_use]
    pub fn new(dir: PathBuf, o: IncidentStoreOptions, free_bytes: Option<FreeBytesFn>) -> Self {
        Self {
            directory: dir,
            free_bytes: free_bytes.unwrap_or_else(|| Box::new(|_: &Path| u64::MAX)),
            state: Mutex::new(State {
                summaries: None,
                options: o,
                reserved: HashSet::new(),
                index_cache: None,
            }),
            saved: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
        }
    }

    /// Folder of the incident folders.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Calls `f` with the summary (no frames) whenever an incident was written, new or rewritten
    /// after it was reopened (C# event `Saved`).
    pub fn on_saved(&self, f: Arc<dyn Fn(&Incident) + Send + Sync>) {
        lock(&self.saved).push(f);
    }

    /// Calls `f` with the id whenever an incident was deleted, by request or by the budget
    /// rotation (C# event `Deleted`).
    pub fn on_deleted(&self, f: Arc<dyn Fn(&str) + Send + Sync>) {
        lock(&self.deleted).push(f);
    }

    /// The budgets in use (C# `Options` getter; addition to the contract).
    #[must_use]
    pub fn options(&self) -> IncidentStoreOptions {
        lock(&self.state).options
    }

    /// Replaces the budgets.
    pub fn set_options(&self, o: IncidentStoreOptions) {
        lock(&self.state).options = o;
    }

    /// Disk use (C# `Usage`; addition to the contract).
    #[must_use]
    pub fn usage(&self) -> IncidentStoreUsage {
        let mut st = lock(&self.state);
        let all = self.summaries(&mut st);
        let real = all.values().filter(|s| !s.tags.simulator);
        let sim = all.values().filter(|s| s.tags.simulator);
        IncidentStoreUsage {
            bytes: real.clone().map(|s| s.size_bytes).sum(),
            count: count_i32(real.count()),
            simulator_bytes: sim.clone().map(|s| s.size_bytes).sum(),
            simulator_count: count_i32(sim.count()),
        }
    }

    /// Whether `id` can name an incident (ASCII letters, digits and '-', at most 100
    /// characters; C# `IsValidId`, addition to the contract).
    #[must_use]
    pub fn is_valid_id(id: Option<&str>) -> bool {
        id.is_some_and(|id| {
            !id.is_empty()
                && id.len() <= 100
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
    }

    /// Summaries (no frames), newest first.
    #[must_use]
    pub fn list(&self) -> Vec<Incident> {
        let mut st = lock(&self.state);
        let mut list: Vec<Incident> = self.summaries(&mut st).values().cloned().collect();
        list.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.id.cmp(&a.id)));
        list
    }

    /// Whether the incident exists (C# `Exists`; addition to the contract).
    #[must_use]
    pub fn exists(&self, id: &str) -> bool {
        if !Self::is_valid_id(Some(id)) {
            return false;
        }
        let mut st = lock(&self.state);
        self.summaries(&mut st).contains_key(id)
    }

    /// The incident with all frames, `None` when unknown or unreadable.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Incident> {
        let summary = {
            let mut st = lock(&self.state);
            if !Self::is_valid_id(Some(id)) {
                return None;
            }
            self.summaries(&mut st).get(id)?.clone()
        };

        let text = fs::read_to_string(self.folder(id).join(Self::INCIDENT_FILE)).ok()?;
        let mut full: Incident = serde_json::from_str(&text).ok()?;
        full.kept = summary.kept;
        full.size_bytes = summary.size_bytes;
        full.frames_omitted = summary.frames_omitted;
        full.frame_count = count_i32(full.frames.len());
        Some(full)
    }

    /// The context or key image of a frame, `None` when it has none.
    #[must_use]
    pub fn read_image(&self, id: &str, k: IncidentImageKind, frame: i64) -> Option<IncidentImage> {
        let index = self.read_index(id)?;
        let entry = index
            .images
            .iter()
            .find(|e| e.kind == k && e.frame == frame)?;
        self.read_pixels(id, entry)
    }

    /// The star crops of a frame, primary first; empty when none were kept.
    #[must_use]
    pub fn read_crops(&self, id: &str, frame: i64) -> Vec<IncidentImage> {
        let Some(index) = self.read_index(id) else {
            return Vec::new();
        };

        let mut entries: Vec<&IndexEntry> = index
            .images
            .iter()
            .filter(|e| e.kind == IncidentImageKind::Crop && e.frame == frame)
            .collect();
        entries.sort_by_key(|e| e.star);
        entries
            .into_iter()
            .filter_map(|e| self.read_pixels(id, e))
            .collect()
    }

    /// Keeps (the rotation skips it) or releases an incident. Returns the updated summary,
    /// `None` when unknown (or when the summary cannot be written).
    #[must_use]
    pub fn set_kept(&self, id: &str, kept: bool) -> Option<Incident> {
        let mut st = lock(&self.state);
        if !Self::is_valid_id(Some(id)) {
            return None;
        }
        let mut updated = self.summaries(&mut st).get(id)?.clone();
        updated.kept = kept;
        let json = to_json(&updated).ok()?;
        write_atomic(&self.folder(id).join(Self::SUMMARY_FILE), &json).ok()?;
        self.summaries(&mut st)
            .insert(id.to_owned(), updated.clone());
        Some(updated)
    }

    /// Deletes an incident; false when it is unknown.
    #[must_use]
    pub fn delete(&self, id: &str) -> bool {
        {
            let mut st = lock(&self.state);
            if !Self::is_valid_id(Some(id))
                || (!self.summaries(&mut st).contains_key(id) && !self.folder(id).is_dir())
            {
                return false;
            }

            self.delete_core(&mut st, id);
        }

        self.raise_deleted(&[id.to_owned()]);
        true
    }

    /// Deletes every incident that is not kept; returns how many.
    #[must_use]
    pub fn delete_all_not_kept(&self) -> usize {
        let ids: Vec<String> = {
            let mut st = lock(&self.state);
            let ids: Vec<String> = self
                .summaries(&mut st)
                .values()
                .filter(|s| !s.kept)
                .map(|s| s.id.clone())
                .collect();
            for id in &ids {
                self.delete_core(&mut st, id);
            }
            ids
        };

        self.raise_deleted(&ids);
        ids.len()
    }

    /// A free id `yyyyMMdd-HHmmss-Kind` (UTC) for an incident about to be recorded, with a -2,
    /// -3 … suffix when taken. The id stays reserved for this store instance.
    #[must_use]
    pub fn reserve_id(&self, t: Time, k: IncidentKind) -> String {
        let stamp = jiff::fmt::strtime::format("%Y%m%d-%H%M%S", t).unwrap_or_default();
        let base_id = format!("{stamp}-{k:?}");
        let mut st = lock(&self.state);
        self.summaries(&mut st);
        let mut id = base_id.clone();
        let mut n = 2;
        while st.summaries.as_ref().is_some_and(|m| m.contains_key(&id))
            || st.reserved.contains(&id)
            || self.folder(&id).is_dir()
        {
            id = format!("{base_id}-{n}");
            n += 1;
        }

        st.reserved.insert(id.clone());
        id
    }

    /// Saves an incident with its images. When the incident exists already (reopened), its
    /// record is rewritten and the images are appended (the kept flag stays). First the oldest
    /// incidents of the same class that are not kept are deleted until the new data fits the
    /// budget; when it still doesn't fit, or when the images would leave less than
    /// [`IncidentStoreOptions::min_free_bytes`] free, the images are left out
    /// ([`Incident::frames_omitted`]). The frames' image flags are set from what is stored.
    /// Returns the stored summary.
    ///
    /// # Errors
    /// `InvalidInput` for an invalid id (C# `ArgumentException`); I/O errors of the incident
    /// folder (a new incident's partial folder is removed then).
    pub fn save(&self, i: Incident, images: &[IncidentImage]) -> std::io::Result<Incident> {
        let incident = i;
        let id = incident.id.clone();
        if !Self::is_valid_id(Some(&id)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid incident id '{id}'"),
            ));
        }

        let sim = incident.tags.simulator;
        let image_bytes: i64 = images
            .iter()
            .map(|img| {
                let size = fits_writer::hdu_size(
                    img.width,
                    img.height,
                    count_i32(hdu_keywords(img).len()),
                );
                i64::try_from(size).unwrap_or(i64::MAX)
            })
            .sum();
        let json_bytes = i64::try_from(to_json(&incident)?.len()).unwrap_or(i64::MAX);
        let rotated;
        let exists;
        let mut omitted = IncidentFramesOmitted::None;
        {
            let mut st = lock(&self.state);
            exists = self.summaries(&mut st).contains_key(&id);
            rotated = self.rotate(&mut st, sim, &id, image_bytes + json_bytes, !exists);
            let opts = st.options;
            let same: Vec<&Incident> = self
                .summaries(&mut st)
                .values()
                .filter(|s| s.tags.simulator == sim)
                .collect();
            let class_bytes: i64 = same.iter().map(|s| s.size_bytes).sum();
            let count = count_i32(same.len()) + i32::from(!exists);
            if !images.is_empty() {
                let (budget, max) = if sim {
                    (opts.simulator_budget_bytes, opts.simulator_max_incidents)
                } else {
                    (opts.budget_bytes, opts.max_incidents)
                };
                if class_bytes + image_bytes + json_bytes > budget || count > max {
                    omitted = IncidentFramesOmitted::Budget;
                } else {
                    fs::create_dir_all(&self.directory)?;
                    let free =
                        i64::try_from((self.free_bytes)(&self.directory)).unwrap_or(i64::MAX);
                    if free - image_bytes < opts.min_free_bytes {
                        omitted = IncidentFramesOmitted::DiskSpace;
                    }
                }
            }
        }

        self.raise_deleted(&rotated);

        let folder = self.folder(&id);
        let target = if exists {
            folder.clone()
        } else {
            self.directory
                .join(format!("{id}.partial-{}", partial_suffix()))
        };
        fs::create_dir_all(&target)?;
        let result = self.save_into(&incident, images, &folder, &target, exists, omitted);
        if result.is_err() && !exists {
            try_delete_folder(&target);
        }

        let summary = result?;
        let subscribers = lock(&self.saved).clone();
        for f in subscribers {
            f(&summary);
        }

        Ok(summary)
    }

    /// The `try` block of C# `Save`.
    fn save_into(
        &self,
        incident: &Incident,
        images: &[IncidentImage],
        folder: &Path,
        target: &Path,
        exists: bool,
        omitted: IncidentFramesOmitted,
    ) -> io::Result<Incident> {
        let id = incident.id.as_str();
        let mut index = (if exists {
            read_index_file(folder)
        } else {
            None
        })
        .unwrap_or_default();
        if omitted == IncidentFramesOmitted::None && !images.is_empty() {
            append_images(target, &mut index, images)?;
        }

        write_atomic(&target.join(Self::INDEX_FILE), &to_json(&index)?)?;

        // the frames' image flags follow what is stored (older images of a reopened incident
        // included)
        let mut by_frame: HashMap<i64, (bool, bool, i32)> = HashMap::new();
        for e in &index.images {
            let flags = by_frame.entry(e.frame).or_default();
            match e.kind {
                IncidentImageKind::Context => flags.0 = true,
                IncidentImageKind::Key => flags.1 = true,
                IncidentImageKind::Crop => flags.2 += 1,
            }
        }
        let frames: Vec<IncidentFrameRecord> = incident
            .frames
            .iter()
            .map(|f| {
                let (has_context, has_key, crops) =
                    by_frame.get(&f.frame).copied().unwrap_or_default();
                IncidentFrameRecord {
                    has_context,
                    has_key,
                    crops,
                    ..f.clone()
                }
            })
            .collect();
        let fits_bytes: i64 = index.files.values().sum();
        let index_bytes =
            i64::try_from(fs::metadata(target.join(Self::INDEX_FILE))?.len()).unwrap_or(i64::MAX);

        let mut st = lock(&self.state);
        let previous = self.summaries(&mut st).get(id).cloned();
        let kept = previous.as_ref().map_or(incident.kept, |p| p.kept);
        let previous_omitted = previous
            .as_ref()
            .map_or(IncidentFramesOmitted::None, |p| p.frames_omitted);
        let frame_count = count_i32(frames.len());
        let mut full = Incident {
            kept,
            frames,
            frame_count,
            frames_omitted: if omitted == IncidentFramesOmitted::None {
                previous_omitted
            } else {
                omitted
            },
            size_bytes: 0,
            ..incident.clone()
        };
        let without_frames = Incident {
            frames: Vec::new(),
            ..full.clone()
        };
        let json_length = to_json(&full)?.len() + to_json(&without_frames)?.len();
        full.size_bytes = fits_bytes + index_bytes + i64::try_from(json_length).unwrap_or(i64::MAX);
        let summary = Incident {
            frames: Vec::new(),
            ..full.clone()
        };
        write_atomic(&target.join(Self::INCIDENT_FILE), &to_json(&full)?)?;
        write_atomic(&target.join(Self::SUMMARY_FILE), &to_json(&summary)?)?;
        if !exists {
            if folder.is_dir() {
                fs::remove_dir_all(folder)?;
            }

            fs::rename(target, folder)?;
        }

        self.summaries(&mut st)
            .insert(id.to_owned(), summary.clone());
        st.reserved.remove(id);
        st.index_cache = None;
        Ok(summary)
    }

    /// Writes the incident as a zip archive: `incident.json`, the FITS files that exist, the
    /// `extras` (name, content; e.g. settings and log excerpts, file names only) and
    /// `README.txt`. False when the incident is unknown or cannot be read, or when writing to
    /// `out` fails. `out` needs no seeking (an HTTP response body works).
    #[must_use]
    pub fn write_zip(
        &self,
        id: &str,
        out: &mut dyn std::io::Write,
        extras: &[(String, String)],
    ) -> bool {
        let Some(incident) = self.get(id) else {
            return false;
        };
        let index = self.read_index(id).unwrap_or_default();
        self.write_zip_core(&incident, &index, out, extras).is_ok()
    }

    fn write_zip_core(
        &self,
        incident: &Incident,
        index: &ImageIndex,
        out: &mut dyn std::io::Write,
        extras: &[(String, String)],
    ) -> zip::result::ZipResult<()> {
        // C# CompressionLevel.Optimal (zlib 6) for text, Fastest (1) for the FITS files
        let text_options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(6));
        let fits_options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(1));
        let mut zip = ZipWriter::new_stream(out);
        let mut names: Vec<String> = Vec::new();

        let pretty = serde_json::to_string_pretty(incident).map_err(io::Error::other)?;
        zip.start_file(Self::INCIDENT_FILE, text_options)?;
        zip.write_all(pretty.as_bytes())?;
        names.push(Self::INCIDENT_FILE.to_owned());

        for kind in [
            IncidentImageKind::Context,
            IncidentImageKind::Crop,
            IncidentImageKind::Key,
        ] {
            let file = file_of(kind);
            let length = index.files.get(file).copied().unwrap_or(0);
            if length <= 0 {
                continue;
            }

            zip.start_file(file, fits_options)?;
            let src = File::open(self.folder(&incident.id).join(file))?;
            io::copy(&mut src.take(u64::try_from(length).unwrap_or(0)), &mut zip)?;
            names.push(file.to_owned());
        }

        for (name, content) in extras {
            let safe = Path::new(name)
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            if !safe.is_empty() && !names.contains(&safe) && safe != "README.txt" {
                zip.start_file(safe.as_str(), text_options)?;
                zip.write_all(content.as_bytes())?;
                names.push(safe);
            }
        }

        zip.start_file("README.txt", text_options)?;
        zip.write_all(readme(incident, index, &names).as_bytes())?;
        zip.finish()?;
        Ok(())
    }

    // ---- internals ----

    fn folder(&self, id: &str) -> PathBuf {
        self.directory.join(id)
    }

    /// The summaries, read from disk on first use.
    fn summaries<'s>(&self, st: &'s mut State) -> &'s mut HashMap<String, Incident> {
        st.summaries.get_or_insert_with(|| {
            let mut map = HashMap::new();
            if let Ok(entries) = fs::read_dir(&self.directory) {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if !dir.is_dir() {
                        continue;
                    }
                    let id = entry.file_name().to_string_lossy().into_owned();
                    if is_abandoned_partial(&dir, &id) {
                        // a save cut short by a power loss or a crash: never moved in place, it
                        // would only take space
                        try_delete_folder(&dir);
                        continue;
                    }

                    if !Self::is_valid_id(Some(&id)) {
                        continue;
                    }

                    if let Some(s) = read_summary(&dir)
                        && s.id == id
                    {
                        map.insert(id, s);
                    }
                }
            }
            map
        })
    }

    fn rotate(
        &self,
        st: &mut State,
        sim: bool,
        id: &str,
        need_bytes: i64,
        is_new: bool,
    ) -> Vec<String> {
        let mut deleted = Vec::new();
        let opts = st.options;
        let budget = if sim {
            opts.simulator_budget_bytes
        } else {
            opts.budget_bytes
        };
        let max = if sim {
            opts.simulator_max_incidents
        } else {
            opts.max_incidents
        };
        loop {
            let same: Vec<&Incident> = self
                .summaries(st)
                .values()
                .filter(|s| s.tags.simulator == sim)
                .collect();
            let bytes: i64 = same.iter().map(|s| s.size_bytes).sum();
            let count = count_i32(same.len()) + i32::from(is_new);
            if bytes + need_bytes <= budget && count <= max {
                break;
            }

            let victim = same
                .iter()
                .filter(|s| !s.kept && s.id != id)
                .min_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)))
                .map(|s| s.id.clone());
            let Some(victim) = victim else {
                break;
            };

            self.delete_core(st, &victim);
            deleted.push(victim);
        }

        deleted
    }

    fn delete_core(&self, st: &mut State, id: &str) {
        if let Some(m) = st.summaries.as_mut() {
            m.remove(id);
        }
        if st.index_cache.as_ref().is_some_and(|(c, _)| c == id) {
            st.index_cache = None;
        }

        try_delete_folder(&self.folder(id));
    }

    fn raise_deleted(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let subscribers = lock(&self.deleted).clone();
        for id in ids {
            for f in &subscribers {
                // subscribers must not break the store
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| f(id)));
            }
        }
    }

    fn read_index(&self, id: &str) -> Option<Arc<ImageIndex>> {
        if !Self::is_valid_id(Some(id)) {
            return None;
        }

        {
            let mut st = lock(&self.state);
            if !self.summaries(&mut st).contains_key(id) {
                return None;
            }

            if let Some((c, index)) = &st.index_cache
                && c == id
            {
                return Some(Arc::clone(index));
            }
        }

        let index = Arc::new(read_index_file(&self.folder(id))?);
        lock(&self.state).index_cache = Some((id.to_owned(), Arc::clone(&index)));
        Some(index)
    }

    fn read_pixels(&self, id: &str, e: &IndexEntry) -> Option<IncidentImage> {
        // images.json names a FITS file in the incident's folder and where its pixels are;
        // anything else is a damaged index
        if e.file.is_empty()
            || Path::new(&e.file).file_name() != Some(OsStr::new(&e.file))
            || e.width <= 0
            || e.height <= 0
            || e.data_offset < 0
        {
            return None;
        }

        let n = usize::try_from(e.width.checked_mul(e.height)?).ok()?;
        let byte_count = n.checked_mul(2)?;
        let mut file = File::open(self.folder(id).join(&e.file)).ok()?;
        let offset = u64::try_from(e.data_offset).ok()?;
        // a damaged index must not allocate beyond the file (C# ReadExactly fails there)
        if file.metadata().ok()?.len() < offset.checked_add(u64::try_from(byte_count).ok()?)? {
            return None;
        }
        let mut bytes = vec![0u8; byte_count];
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut bytes).ok()?;

        let pixels = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                // (ushort)(v + 32768)
                i16::from_be_bytes(*b).cast_unsigned().wrapping_add(0x8000)
            })
            .collect();
        Some(IncidentImage {
            frame: e.frame,
            kind: e.kind,
            star: e.star,
            x0: e.x0,
            y0: e.y0,
            width: e.width,
            height: e.height,
            binning: e.binning,
            time: e.time,
            exposure_ms: e.exposure_ms,
            pixels,
            keywords: None,
        })
    }
}

/// Committed length of each FITS file (a reader never reads beyond it) and the HDUs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ImageIndex {
    files: BTreeMap<String, i64>,
    images: Vec<IndexEntry>,
}

/// One HDU of an incident's FITS files.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct IndexEntry {
    kind: IncidentImageKind,
    frame: i64,
    star: i32,
    file: String,
    /// Start of the HDU in the file.
    offset: i64,
    /// Start of the HDU's pixel data in the file.
    data_offset: i64,
    x0: i32,
    y0: i32,
    width: i32,
    height: i32,
    binning: i32,
    #[serde(with = "net_json::time")]
    time: Time,
    #[serde(with = "net_json::f64_named")]
    exposure_ms: f64,
}

impl Default for IndexEntry {
    fn default() -> Self {
        Self {
            kind: IncidentImageKind::Context,
            frame: 0,
            star: 0,
            file: String::new(),
            offset: 0,
            data_offset: 0,
            x0: 0,
            y0: 0,
            width: 0,
            height: 0,
            binning: 0,
            // C# default(DateTimeOffset)
            time: Time::MIN,
            exposure_ms: 0.0,
        }
    }
}

fn file_of(kind: IncidentImageKind) -> &'static str {
    match kind {
        IncidentImageKind::Context => "context.fits",
        IncidentImageKind::Key => "key.fits",
        IncidentImageKind::Crop => "crops.fits",
    }
}

fn count_i32(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Serializes with the C# store's options (see [`super::model`]).
fn to_json<T: Serialize>(v: &T) -> io::Result<String> {
    serde_json::to_string(v).map_err(io::Error::other)
}

/// A unique suffix for a partial folder (C# `Guid.NewGuid().ToString("N")`).
fn partial_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:024x}{:08x}",
        nanos & 0xffff_ffff_ffff_ffff_ffff_ffff,
        (u64::from(std::process::id()) << 16 ^ n) & 0xffff_ffff
    )
}

fn is_abandoned_partial(dir: &Path, name: &str) -> bool {
    if !name.contains(".partial-") {
        return false;
    }

    fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age > PARTIAL_ABANDONED_AFTER)
}

fn read_summary(dir: &Path) -> Option<Incident> {
    for file in [IncidentStore::SUMMARY_FILE, IncidentStore::INCIDENT_FILE] {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }

        // unreadable files: try the next one; unreadable folders are skipped
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(s) = serde_json::from_str::<Incident>(&text) {
            let frame_count = if s.frames.is_empty() {
                s.frame_count
            } else {
                count_i32(s.frames.len())
            };
            return Some(Incident {
                frames: Vec::new(),
                frame_count,
                ..s
            });
        }
    }

    None
}

fn try_delete_folder(path: &Path) {
    // best effort: a folder that cannot be deleted is skipped from now on (no summary)
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    }
}

fn append_images(
    folder: &Path,
    index: &mut ImageIndex,
    images: &[IncidentImage],
) -> io::Result<()> {
    // group by file in the order of first appearance (LINQ GroupBy)
    let mut groups: Vec<(&'static str, Vec<&IncidentImage>)> = Vec::new();
    for img in images {
        let file = file_of(img.kind);
        match groups.iter_mut().find(|(f, _)| *f == file) {
            Some((_, list)) => list.push(img),
            None => groups.push((file, vec![img])),
        }
    }

    for (file, group) in groups {
        let committed = index.files.get(file).copied().unwrap_or(0);
        let committed_u = u64::try_from(committed).unwrap_or(0);
        let mut fs = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join(file))?;

        // anything after the committed length is a leftover of an interrupted write
        fs.set_len(committed_u)?;
        fs.seek(SeekFrom::Start(committed_u))?;
        let mut buffered = BufWriter::with_capacity(1 << 16, fs);
        let mut position = committed;
        for img in group {
            let keywords = hdu_keywords(img);
            let (header, total) = fits_writer::write_hdu(
                &mut buffered,
                img.width,
                img.height,
                &img.pixels,
                keywords.iter().map(|(k, v)| (k.as_str(), v.as_str())),
                position == 0,
            )?;
            index.images.push(IndexEntry {
                kind: img.kind,
                frame: img.frame,
                star: img.star,
                file: file.to_owned(),
                offset: position,
                data_offset: position + i64::try_from(header).unwrap_or(i64::MAX),
                x0: img.x0,
                y0: img.y0,
                width: img.width,
                height: img.height,
                binning: img.binning,
                time: img.time,
                exposure_ms: img.exposure_ms,
            });
            position += i64::try_from(total).unwrap_or(i64::MAX);
        }

        let fs = buffered
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        fs.sync_all()?;
        index.files.insert(
            file.to_owned(),
            i64::try_from(fs.metadata()?.len()).unwrap_or(i64::MAX),
        );
    }

    Ok(())
}

fn hdu_keywords(img: &IncidentImage) -> Vec<(String, String)> {
    let kind = format!("{:?}", img.kind).to_lowercase();
    let date = jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%S%.3f", img.time).unwrap_or_default();
    let mut kw = vec![
        ("FRAME".to_owned(), img.frame.to_string()),
        ("KIND".to_owned(), fits_writer::quote(&kind)),
        ("STAR".to_owned(), img.star.to_string()),
        ("X0".to_owned(), img.x0.to_string()),
        ("Y0".to_owned(), img.y0.to_string()),
        ("BINNING".to_owned(), img.binning.to_string()),
        ("DATE-OBS".to_owned(), fits_writer::quote(&date)),
        (
            "EXPTIME".to_owned(),
            fits_writer::number(img.exposure_ms / 1000.0),
        ),
    ];
    if let Some(extra) = &img.keywords {
        kw.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    kw
}

fn read_index_file(folder: &Path) -> Option<ImageIndex> {
    let path = folder.join(IncidentStore::INDEX_FILE);
    if !path.is_file() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)
}

fn readme(incident: &Incident, index: &ImageIndex, files: &[String]) -> String {
    let utc = |t: Time, f: &str| jiff::fmt::strtime::format(f, t).unwrap_or_default();
    let mut sb = String::new();
    let mut line = |s: &str| {
        sb.push_str(s);
        sb.push('\n');
    };
    line(&format!("PINS native guider incident {}", incident.id));
    line(&format!(
        "{:?}, {} - {} UTC, {} frames, end: {:?}",
        incident.kind,
        utc(incident.start, "%Y-%m-%d %H:%M:%S"),
        utc(incident.end, "%H:%M:%S"),
        incident.frame_count,
        incident.end_reason
    ));
    if let Some(d) = &incident.diagnosis {
        line(&format!("Likely cause: {:?} - {}", d.cause, d.message));
    }

    line("");
    line("Files:");
    let b = incident.context_binning;
    let describe = |f: &str| -> String {
        match f {
            IncidentStore::INCIDENT_FILE => "the incident: triggers, timeline markers, diagnosis, tags and the telemetry of every frame (JSON, sensor pixel coordinates)".to_owned(),
            "context.fits" => format!("the whole processed guide frame of each frame with images, mean-binned {b}x{b} (one HDU per frame)"),
            "crops.fits" => "star crops at full resolution: the primary star, then up to 8 secondaries (one HDU per crop)".to_owned(),
            "key.fits" => "full-resolution processed frames of the key moments: the last good frame before a trigger, the trigger frame, the first frame after recovery".to_owned(),
            "settings.json" => "guider settings".to_owned(),
            "guide-log.txt" => "the guide log lines of the incident's time (±1 min)".to_owned(),
            "pins-log.txt" => "the PINS log lines of the incident's time (±1 min), site location and home directory masked".to_owned(),
            _ => "extra file".to_owned(),
        }
    };
    for f in files {
        line(&format!("  {f}: {}", describe(f)));
    }

    line("  README.txt: this file");
    line("");
    line(
        "FITS: 16-bit (BZERO 32768), pixels as the guider used them (after dark/defect correction and noise reduction).",
    );
    line(
        "Each HDU has FRAME (frame number, see incident.json), KIND (context, crop, key), STAR (crops: index in the frame's",
    );
    line(
        "star list), X0/Y0 (top-left corner in sensor pixels), BINNING (sensor pixels per image pixel), DATE-OBS (exposure",
    );
    line(
        "start, UTC), EXPTIME (s) and the preprocessing: DARKSUB, DARKEXP, DARKLIB, DEFECTS, NOISERED, SWBIN.",
    );
    let count = |k: IncidentImageKind| index.images.iter().filter(|i| i.kind == k).count();
    line(&format!(
        "Images: {} context, {} crops, {} key frames.",
        count(IncidentImageKind::Context),
        count(IncidentImageKind::Crop),
        count(IncidentImageKind::Key)
    ));
    if incident.frames_omitted != IncidentFramesOmitted::None {
        line(&format!(
            "Images were left out: {:?} (the telemetry is complete).",
            incident.frames_omitted
        ));
    }

    sb
}
