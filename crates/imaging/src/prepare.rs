// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Off-the-hot-path preparation: frame statistics and the lazy preview/thumbnail cache.

use bytes::Bytes;
use ferrosky_core::frame::RawFrame;
use ferrosky_image::{
    BayerPattern, RenderFormat, RenderRequest, Statistics, StretchParams, render, statistics,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use uuid::Uuid;

/// Default cache budget: 32 MB (ARCHITECTURE §9).
pub const DEFAULT_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// Thumbnail width in pixels.
pub const THUMBNAIL_WIDTH: u32 = 256;
/// Smallest preview width.
pub const MIN_PREVIEW_WIDTH: u32 = 64;

/// Histogram statistics of a frame (parallel; call from a blocking context).
#[must_use]
pub fn compute_stats(frame: &RawFrame) -> Statistics {
    statistics(&frame.pixels, frame.width, frame.height, frame.bit_depth)
}

/// How to debayer a preview.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DebayerMode {
    /// From the sensor type when the profile enables preview debayering.
    Auto,
    /// Grey.
    None,
    /// Force a pattern.
    Pattern(BayerPattern),
}

/// Preview parameters (the cache key together with the image id).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PreviewParams {
    /// Requested width; clamped to `[64, native]`. `None` = native.
    pub width: Option<u32>,
    /// Output encoding.
    pub format: RenderFormat,
    /// Stretch; `None` = linear.
    pub stretch: Option<StretchParams>,
    /// Debayer mode.
    pub debayer: DebayerMode,
}

impl Default for PreviewParams {
    fn default() -> Self {
        Self {
            width: Some(1280),
            format: RenderFormat::Jpeg { quality: 85 },
            stretch: Some(StretchParams::default()),
            debayer: DebayerMode::Auto,
        }
    }
}

impl PreviewParams {
    /// The 256-px JPEG thumbnail.
    #[must_use]
    pub fn thumbnail() -> Self {
        Self {
            width: Some(THUMBNAIL_WIDTH),
            ..Self::default()
        }
    }
}

/// An encoded preview.
#[derive(Clone, Debug)]
pub struct Rendered {
    /// Encoded bytes (shared).
    pub bytes: Bytes,
    /// `image/jpeg` or `image/png`.
    pub content_type: &'static str,
    /// Strong `ETag`: hash of image id and parameters.
    pub etag: String,
}

/// Build the cache key and `ETag` of a render.
#[must_use]
pub fn cache_key(id: Uuid, p: &PreviewParams) -> (String, String) {
    key_and_etag(format!("{id}|{p:?}"))
}

/// The same for the crops of the aberration inspector.
pub(crate) fn aberration_key(id: Uuid, p: &PreviewParams) -> (String, String) {
    key_and_etag(format!("{id}|aberration|{p:?}"))
}

fn key_and_etag(key: String) -> (String, String) {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    (key, format!("\"{:016x}\"", h.finish()))
}

/// Clamp a requested width to `[min(64, native), native]`.
#[must_use]
pub fn clamp_width(requested: Option<u32>, native: u32) -> u32 {
    requested.map_or(native, |w| w.clamp(MIN_PREVIEW_WIDTH.min(native), native))
}

/// Render a frame (blocking; call from `spawn_blocking`).
pub fn render_frame(
    frame: &RawFrame,
    stats: &Statistics,
    p: &PreviewParams,
    debayer_enabled: bool,
) -> Result<Rendered, crate::ImagingError> {
    let width = clamp_width(p.width, frame.width);
    let debayer = match p.debayer {
        DebayerMode::Auto if debayer_enabled => {
            BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset)
        }
        DebayerMode::Auto | DebayerMode::None => None,
        DebayerMode::Pattern(b) => Some(b),
    };
    let bytes = render(
        frame,
        stats,
        &RenderRequest {
            width: Some(width),
            stretch: p.stretch,
            debayer,
            format: p.format,
        },
    )?;
    let content_type = match p.format {
        RenderFormat::Png => "image/png",
        RenderFormat::Jpeg { .. } => "image/jpeg",
    };
    Ok(Rendered {
        bytes,
        content_type,
        etag: String::new(),
    })
}

struct Entry {
    rendered: Rendered,
    tick: u64,
}

#[derive(Default)]
struct CacheInner {
    map: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    hits: u64,
    misses: u64,
}

/// LRU cache of encoded previews bounded by total bytes.
pub struct PreviewCache {
    cap: usize,
    inner: Mutex<CacheInner>,
}

impl PreviewCache {
    /// Cache holding at most `cap_bytes` of encoded data.
    #[must_use]
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap: cap_bytes,
            inner: Mutex::new(CacheInner::default()),
        }
    }

    /// Look up `key`, refreshing its recency.
    pub fn get(&self, key: &str) -> Option<Rendered> {
        let mut g = self.inner.lock();
        g.tick += 1;
        let tick = g.tick;
        if let Some(e) = g.map.get_mut(key) {
            e.tick = tick;
            let r = e.rendered.clone();
            g.hits += 1;
            Some(r)
        } else {
            g.misses += 1;
            None
        }
    }

    /// Insert, evicting least recently used entries until within budget.
    pub fn put(&self, key: String, rendered: Rendered) {
        let size = rendered.bytes.len();
        if size > self.cap {
            return;
        }
        let mut g = self.inner.lock();
        g.tick += 1;
        let tick = g.tick;
        if let Some(old) = g.map.insert(key, Entry { rendered, tick }) {
            g.bytes -= old.rendered.bytes.len();
        }
        g.bytes += size;
        while g.bytes > self.cap {
            let Some(victim) = g
                .map
                .iter()
                .min_by_key(|(_, e)| e.tick)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(e) = g.map.remove(&victim) {
                g.bytes -= e.rendered.bytes.len();
            }
        }
    }

    /// Drop every entry of an image.
    pub fn remove_image(&self, id: Uuid) {
        let prefix = format!("{id}|");
        let mut g = self.inner.lock();
        let mut freed = 0;
        g.map.retain(|k, e| {
            let keep = !k.starts_with(&prefix);
            if !keep {
                freed += e.rendered.bytes.len();
            }
            keep
        });
        g.bytes -= freed;
    }

    /// `(hits, misses, bytes, entries)`.
    #[must_use]
    pub fn stats(&self) -> (u64, u64, usize, usize) {
        let g = self.inner.lock();
        (g.hits, g.misses, g.bytes, g.map.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(n: usize) -> Rendered {
        Rendered {
            bytes: Bytes::from(vec![0u8; n]),
            content_type: "image/jpeg",
            etag: String::new(),
        }
    }

    #[test]
    fn lru_evicts_oldest_and_counts() {
        let c = PreviewCache::new(100);
        c.put("a".into(), r(40));
        c.put("b".into(), r(40));
        assert!(c.get("a").is_some()); // a is now newer than b
        c.put("c".into(), r(40));
        assert!(c.get("b").is_none());
        assert!(c.get("a").is_some() && c.get("c").is_some());
        let (hits, misses, bytes, n) = c.stats();
        assert_eq!((hits, misses, bytes, n), (3, 1, 80, 2));
        c.put("huge".into(), r(500));
        assert!(c.get("huge").is_none());
    }

    #[test]
    fn width_clamp() {
        assert_eq!(clamp_width(Some(10), 1000), 64);
        assert_eq!(clamp_width(Some(5000), 1000), 1000);
        assert_eq!(clamp_width(None, 1000), 1000);
        assert_eq!(clamp_width(Some(10), 8), 8);
    }

    #[test]
    fn etag_depends_on_params() {
        let id = Uuid::now_v7();
        let a = cache_key(id, &PreviewParams::default());
        let b = cache_key(id, &PreviewParams::thumbnail());
        assert_ne!(a.1, b.1);
        assert_eq!(a, cache_key(id, &PreviewParams::default()));
    }
}
