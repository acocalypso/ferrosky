// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image catalog: id-addressed, newest-first, cursor-paginated.

use ferrosky_core::meta::{ImageMetadata, ImageType};
use ferrosky_image::Statistics;
use ferrosky_profile::FileFormat;
use jiff::Timestamp;
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A file written by the save queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFile {
    /// Absolute path.
    pub path: PathBuf,
    /// Path relative to the images directory, `/` separated.
    pub relative: String,
    /// File format.
    pub format: FileFormat,
    /// Size in bytes.
    pub size_bytes: u64,
}

/// Summary of the stars detected in a light or snapshot exposure.
#[derive(Clone, Copy, Debug)]
pub struct ImageStarMetrics {
    /// Number of stars found in the frame.
    pub count: u32,
    /// Median half-flux radius in pixels.
    pub hfr_px: Option<f64>,
    /// Median full width at half maximum in pixels.
    pub fwhm_px: Option<f64>,
    /// Median eccentricity on a scale from zero (round) to one (elongated).
    pub eccentricity: Option<f64>,
}

/// One catalog entry (immutable; updates replace the `Arc`).
#[derive(Clone, Debug)]
pub struct ImageRecord {
    /// Image id.
    pub id: Uuid,
    /// Exposure start.
    pub captured_at: Timestamp,
    /// Frame type.
    pub image_type: ImageType,
    /// Exposure time.
    pub exposure: Duration,
    /// Filter name.
    pub filter: Option<String>,
    /// Target name.
    pub target_name: Option<String>,
    /// Camera name.
    pub camera_name: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Binning.
    pub binning: u8,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Sensor temperature.
    pub sensor_temperature_c: Option<f64>,
    /// Statistics (filled after the prepare step).
    pub stats: Option<Statistics>,
    /// Star measurements (filled after the prepare step for light and snapshot frames).
    pub stars: Option<ImageStarMetrics>,
    /// Written to disk.
    pub saved: bool,
    /// The stored file.
    pub file: Option<StoredFile>,
    /// Full metadata.
    pub meta: Arc<ImageMetadata>,
}

/// List filter.
#[derive(Clone, Debug, Default)]
pub struct ImageFilter {
    /// Frame type.
    pub image_type: Option<ImageType>,
    /// Target name (case-insensitive equality).
    pub target: Option<String>,
    /// Filter name (case-insensitive equality).
    pub filter: Option<String>,
    /// Only saved images.
    pub saved_only: bool,
}

impl ImageFilter {
    fn matches(&self, r: &ImageRecord) -> bool {
        fn eq(want: Option<&String>, have: Option<&String>) -> bool {
            want.is_none_or(|w| have.is_some_and(|h| h.eq_ignore_ascii_case(w)))
        }
        self.image_type.is_none_or(|t| t == r.image_type)
            && eq(self.target.as_ref(), r.target_name.as_ref())
            && eq(self.filter.as_ref(), r.filter.as_ref())
            && (!self.saved_only || r.saved)
    }
}

type Key = (Timestamp, Uuid);

#[derive(Default)]
struct Inner {
    by_time: BTreeMap<Key, Arc<ImageRecord>>,
    keys: HashMap<Uuid, Key>,
}

/// Newest-first catalog of every capture. Cloning shares the catalog.
#[derive(Clone, Default)]
pub struct ImageCatalog(Arc<RwLock<Inner>>);

impl std::fmt::Debug for ImageCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageCatalog(len={})", self.len())
    }
}

/// Encode a pagination cursor for the entry `(captured_at, id)`.
fn cursor_of(k: Key) -> String {
    format!("{}.{}", k.0.as_nanosecond(), k.1.simple())
}

/// Decode a cursor produced by [`ImageCatalog::list`]; `None` when malformed.
#[must_use]
pub fn parse_cursor(s: &str) -> Option<(Timestamp, Uuid)> {
    let (ns, id) = s.split_once('.')?;
    let ts = Timestamp::from_nanosecond(ns.parse().ok()?).ok()?;
    Some((ts, Uuid::parse_str(id).ok()?))
}

impl ImageCatalog {
    /// Empty catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.read().keys.len()
    }

    /// True when empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Insert (or replace) a record.
    pub fn insert(&self, r: Arc<ImageRecord>) {
        let mut g = self.0.write();
        let key = (r.captured_at, r.id);
        if let Some(old) = g.keys.insert(r.id, key) {
            g.by_time.remove(&old);
        }
        g.by_time.insert(key, r);
    }

    /// Record by id.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<Arc<ImageRecord>> {
        let g = self.0.read();
        g.keys.get(&id).and_then(|k| g.by_time.get(k)).cloned()
    }

    /// Remove a record.
    #[allow(clippy::must_use_candidate)]
    pub fn remove(&self, id: Uuid) -> Option<Arc<ImageRecord>> {
        let mut g = self.0.write();
        let key = g.keys.remove(&id)?;
        g.by_time.remove(&key)
    }

    /// Replace a record by a modified copy; returns the new record, `None` if gone.
    pub fn update(&self, id: Uuid, f: impl FnOnce(&mut ImageRecord)) -> Option<Arc<ImageRecord>> {
        let mut g = self.0.write();
        let key = *g.keys.get(&id)?;
        let slot = g.by_time.get_mut(&key)?;
        let mut copy = (**slot).clone();
        f(&mut copy);
        *slot = Arc::new(copy);
        Some(slot.clone())
    }

    /// Newest-first page of at most `limit` (1..=1000) matching records strictly older than
    /// `cursor`. Returns the next cursor when more remain. A malformed cursor yields an empty
    /// page (validate with [`parse_cursor`] to report it). Stable while newer images arrive.
    #[must_use]
    pub fn list(
        &self,
        filter: &ImageFilter,
        cursor: Option<&str>,
        limit: usize,
    ) -> (Vec<Arc<ImageRecord>>, Option<String>) {
        let limit = limit.clamp(1, 1000);
        let upper = match cursor {
            None => None,
            Some(c) => match parse_cursor(c) {
                Some(k) => Some(k),
                None => return (Vec::new(), None),
            },
        };
        let g = self.0.read();
        let iter: Box<dyn Iterator<Item = (&Key, &Arc<ImageRecord>)>> = match upper {
            Some(k) => Box::new(g.by_time.range(..k).rev()),
            None => Box::new(g.by_time.iter().rev()),
        };
        let mut out = Vec::new();
        let mut more = false;
        for (_, r) in iter {
            if !filter.matches(r) {
                continue;
            }
            if out.len() == limit {
                more = true;
                break;
            }
            out.push(r.clone());
        }
        let next = if more {
            out.last().map(|r| cursor_of((r.captured_at, r.id)))
        } else {
            None
        };
        (out, next)
    }
}
