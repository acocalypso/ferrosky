// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pooled, zero-copy pixel buffers.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

/// Colour filter array / sensor layout. Order matches NINA; `ordinal()` is the NINA value.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensorType {
    /// Monochrome.
    Monochrome,
    /// Colour (already debayered).
    Color,
    /// RGGB Bayer.
    Rggb,
    /// CMYG.
    Cmyg,
    /// CMYG2.
    Cmyg2,
    /// LRGB.
    Lrgb,
    /// BGGR Bayer.
    Bggr,
    /// GBRG Bayer.
    Gbrg,
    /// GRBG Bayer.
    Grbg,
    /// GRGB.
    Grgb,
    /// GBGR.
    Gbgr,
    /// RGBG.
    Rgbg,
    /// BGRG.
    Bgrg,
}

impl SensorType {
    /// NINA enum value.
    #[must_use]
    pub fn ordinal(self) -> i32 {
        self as i32
    }
}

struct PoolInner {
    free: Mutex<Vec<Vec<u16>>>,
    max_frames: usize,
    allocations: AtomicUsize,
}

/// Pool of reusable `Vec<u16>` frame buffers. Cloning shares the pool.
#[derive(Clone)]
pub struct FramePool(Arc<PoolInner>);

impl fmt::Debug for FramePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FramePool")
            .field("idle", &self.idle_count())
            .field("max_frames", &self.0.max_frames)
            .finish()
    }
}

impl FramePool {
    /// Create a pool retaining at most `max_frames` idle buffers.
    #[must_use]
    pub fn new(max_frames: usize) -> Self {
        Self(Arc::new(PoolInner {
            free: Mutex::new(Vec::new()),
            max_frames,
            allocations: AtomicUsize::new(0),
        }))
    }

    /// Get a buffer of exactly `len` pixels. Contents are unspecified (not guaranteed zeroed).
    #[must_use]
    pub fn acquire(&self, len: usize) -> PixelsMut {
        let reused = {
            let mut free = self.0.free.lock();
            // Smallest buffer that fits, to keep big ones for big frames.
            let best = free
                .iter()
                .enumerate()
                .filter(|(_, v)| v.capacity() >= len)
                .min_by_key(|(_, v)| v.capacity())
                .map(|(i, _)| i);
            best.map(|i| free.swap_remove(i))
        };
        let mut buf = reused.unwrap_or_else(|| {
            self.0.allocations.fetch_add(1, Ordering::Relaxed);
            Vec::with_capacity(len)
        });
        buf.truncate(len);
        buf.resize(len, 0);
        PixelsMut {
            buf,
            pool: Arc::downgrade(&self.0),
        }
    }

    /// Number of fresh heap allocations made by this pool (for tests and diagnostics).
    #[must_use]
    pub fn allocations(&self) -> usize {
        self.0.allocations.load(Ordering::Relaxed)
    }

    /// Number of idle buffers currently held.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.0.free.lock().len()
    }

    /// Drop all idle buffers (call after a period of inactivity to release memory).
    pub fn trim(&self) {
        self.0.free.lock().clear();
    }
}

fn give_back(pool: &Weak<PoolInner>, buf: Vec<u16>) {
    if buf.capacity() == 0 {
        return;
    }
    if let Some(p) = pool.upgrade() {
        let mut free = p.free.lock();
        if free.len() < p.max_frames {
            free.push(buf);
        }
    }
}

/// A mutable pooled buffer; call [`PixelsMut::freeze`] to share it.
pub struct PixelsMut {
    buf: Vec<u16>,
    pool: Weak<PoolInner>,
}

impl PixelsMut {
    /// Mutable view of the pixels.
    pub fn as_mut_slice(&mut self) -> &mut [u16] {
        &mut self.buf
    }

    /// Retains the first `len` pixels while preserving the pooled allocation.
    pub fn truncate(&mut self, len: usize) {
        self.buf.truncate(len);
    }

    /// Make the buffer immutable and cheaply cloneable.
    #[must_use]
    pub fn freeze(mut self) -> Pixels {
        let buf = std::mem::take(&mut self.buf);
        let pool = self.pool.clone();
        Pixels(PixelBacking::Pooled(Arc::new(PoolSlot { buf, pool })))
    }
}

impl Drop for PixelsMut {
    fn drop(&mut self) {
        give_back(&self.pool, std::mem::take(&mut self.buf));
    }
}

struct PoolSlot {
    buf: Vec<u16>,
    pool: Weak<PoolInner>,
}

impl Drop for PoolSlot {
    fn drop(&mut self) {
        give_back(&self.pool, std::mem::take(&mut self.buf));
    }
}

/// Immutable shared pixel buffer. The last drop returns the buffer to its pool.
#[derive(Clone)]
pub struct Pixels(PixelBacking);

#[derive(Clone)]
enum PixelBacking {
    Pooled(Arc<PoolSlot>),
    Shared(Arc<[u16]>),
}

impl Pixels {
    /// Wrap an unpooled vector.
    #[must_use]
    pub fn from_vec(v: Vec<u16>) -> Self {
        Self(PixelBacking::Pooled(Arc::new(PoolSlot {
            buf: v,
            pool: Weak::new(),
        })))
    }
    /// Wrap a shared pixel slice without copying its samples.
    #[must_use]
    pub fn from_shared(pixels: Arc<[u16]>) -> Self {
        Self(PixelBacking::Shared(pixels))
    }
    /// Number of pixels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.deref().len()
    }
    /// True when there are no pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.deref().is_empty()
    }
}

impl Deref for Pixels {
    type Target = [u16];
    fn deref(&self) -> &[u16] {
        match &self.0 {
            PixelBacking::Pooled(slot) => &slot.buf,
            PixelBacking::Shared(pixels) => pixels,
        }
    }
}

impl fmt::Debug for Pixels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pixels(len={})", self.len())
    }
}

/// A captured sensor frame.
#[derive(Clone, Debug)]
pub struct RawFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Significant bits per pixel.
    pub bit_depth: u8,
    /// Pixel data, row-major, `width * height` values.
    pub pixels: Pixels,
    /// Sensor layout.
    pub sensor_type: SensorType,
    /// Bayer pattern offset (x, y).
    pub bayer_offset: (u8, u8),
    /// Exposure start time.
    pub exposure_start: jiff::Timestamp,
    /// Exposure duration.
    pub exposure_duration: std::time::Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_reuses_buffer_without_new_allocation() {
        let pool = FramePool::new(2);
        let mut a = pool.acquire(1000);
        a.as_mut_slice()[0] = 7;
        let frozen = a.freeze();
        let shared = frozen.clone();
        assert_eq!(pool.allocations(), 1);
        drop(frozen);
        assert_eq!(pool.idle_count(), 0, "still referenced");
        drop(shared);
        assert_eq!(pool.idle_count(), 1);
        let b = pool.acquire(900);
        assert_eq!(pool.allocations(), 1, "no new allocation");
        assert!(b.buf.capacity() >= 1000);
        assert_eq!(b.buf.len(), 900);
        drop(b);
        assert_eq!(pool.idle_count(), 1);
    }

    #[test]
    fn pool_caps_idle_and_trims() {
        let pool = FramePool::new(1);
        let a = pool.acquire(10);
        let b = pool.acquire(10);
        drop(a);
        drop(b);
        assert_eq!(pool.idle_count(), 1);
        pool.trim();
        assert_eq!(pool.idle_count(), 0);
    }

    #[test]
    fn from_vec_and_deref_and_drop_after_pool() {
        let p = Pixels::from_vec(vec![1, 2, 3]);
        assert_eq!(&*p, &[1, 2, 3]);
        assert_eq!(p.len(), 3);
        let pool = FramePool::new(1);
        let f = pool.acquire(4).freeze();
        drop(pool);
        drop(f); // pool gone: buffer is simply freed
    }

    #[test]
    fn sensor_ordinals_match_nina() {
        assert_eq!(SensorType::Monochrome.ordinal(), 0);
        assert_eq!(SensorType::Rggb.ordinal(), 2);
        assert_eq!(SensorType::Bgrg.ordinal(), 12);
    }
}
