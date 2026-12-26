// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A ring of camera frames in shared memory: one [`Writer`] (the daemon) and any number of
//! [`Reader`]s in other processes (plugins).
//!
//! The writer never waits. A reader that is too slow loses frames and sees how many
//! ([`Reader::dropped`]).
//!
//! # Layout
//!
//! All numbers are in the byte order of the computer. The region starts with a header of 4096
//! bytes:
//!
//! | Offset | Type | Content |
//! | --- | --- | --- |
//! | 0 | `u64` | magic, the bytes `FSKYRING` |
//! | 8 | `u32` | layout version, 1 |
//! | 12 | `u32` | number of slots |
//! | 16 | `u64` | size of a slot in bytes, a multiple of 64 |
//! | 64 | `u64` | number of the newest frame; the first frame has number 1, 0 means none |
//! | 128 | `u64` | heartbeat of the writer, milliseconds since 1970 |
//! | 136 | `u64` | 1 while the stream is open, 2 after its end |
//! | 144 | `u64` | frames the writer left out so far |
//!
//! The slots follow. Frame `n` is in slot `(n - 1) % slots`. A slot has a header of 64 bytes and
//! the pixels, `u16` row by row:
//!
//! | Offset | Type | Content |
//! | --- | --- | --- |
//! | 0 | `u64` | `2n - 1` while frame `n` is written, `2n` when it is complete |
//! | 8 | `u64` | start of the exposure, nanoseconds since 1970 |
//! | 16 | `u64` | exposure time in nanoseconds |
//! | 24 | `u32`, `u32` | width and height |
//! | 32 | `u32`, `u32` | left and top of the frame on the sensor, in binned pixels |
//! | 40 | `u32` | number of pixels |
//! | 44 | `u8` x 4 | bit depth, sensor type, Bayer offset x and y |
//! | 48 | `u64` | frames the writer left out before this one |
//!
//! A reader in another language copies the slot between two readings of its first field and
//! discards the copy when they differ or are not `2n`.
//!
//! Every access to the region is atomic, so a torn frame is noticed and is no undefined behaviour.

// The only place with unsafe code for shared memory: mapping the region and the atomics in it.
#![allow(
    unsafe_code,
    reason = "maps shared memory and accesses it through atomics"
)]
#![allow(
    clippy::many_single_char_names,
    reason = "the eight bytes of a word have no better names"
)]

mod map;

use map::Region;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering, fence};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Version of the layout.
pub const LAYOUT_VERSION: u32 = 1;
/// Slots of a stream unless configured otherwise.
pub const DEFAULT_SLOTS: u32 = 8;
/// Fewest slots: one that is written, one that is read and one between them.
pub const MIN_SLOTS: u32 = 3;
/// Most slots.
pub const MAX_SLOTS: u32 = 256;

const MAGIC: u64 = u64::from_ne_bytes(*b"FSKYRING");
const HEADER: usize = 4096;
const SLOT_HEADER: usize = 64;
/// Positions in the region header, in words of eight bytes.
const AT_COUNTS: usize = 1;
const AT_SLOT_SIZE: usize = 2;
const AT_NEWEST: usize = 8;
const AT_HEARTBEAT: usize = 16;
const AT_STATE: usize = 17;
/// Later additions use bytes that were zero, so the layout version stays.
const AT_SKIPPED: usize = 18;
const OPEN: u64 = 1;
const CLOSED: u64 = 2;

/// What belongs to the pixels of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInfo {
    /// Number of the frame in its stream, from 1. The writer sets it.
    pub seq: u64,
    /// Start of the exposure, nanoseconds since 1970.
    pub timestamp_ns: u64,
    /// Exposure time in nanoseconds.
    pub exposure_ns: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Left edge on the sensor in binned pixels.
    pub roi_x: u32,
    /// Top edge on the sensor in binned pixels.
    pub roi_y: u32,
    /// Significant bits per pixel.
    pub bit_depth: u8,
    /// Sensor layout: 0 monochrome, 1 colour, 2 RGGB, 3 CMYG, 4 CMYG2, 5 LRGB, 6 BGGR, 7 GBRG,
    /// 8 GRBG, 9 GRGB, 10 GBGR, 11 RGBG, 12 BGRG.
    pub sensor_type: u8,
    /// Offset of the Bayer pattern (x, y).
    pub bayer_offset: (u8, u8),
}

/// The size of a ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    slots: u32,
    slot_size: usize,
}

impl Layout {
    /// A ring of `slots` frames with at most `max_pixels` pixels each. `None` when a number is
    /// out of range.
    #[must_use]
    pub fn new(slots: u32, max_pixels: usize) -> Option<Self> {
        Self::with_slots(slots, max_pixels).filter(|_| slots >= MIN_SLOTS)
    }

    /// Room for one frame, for a writer and a reader that take turns by other means. The reader
    /// uses [`Reader::read_newest_with`].
    #[must_use]
    pub fn single(max_pixels: usize) -> Option<Self> {
        Self::with_slots(1, max_pixels)
    }

    fn with_slots(slots: u32, max_pixels: usize) -> Option<Self> {
        let slot_size = max_pixels
            .checked_mul(2)?
            .checked_add(SLOT_HEADER)?
            .checked_next_multiple_of(64)?;
        Self::of(slots, slot_size).filter(|_| max_pixels > 0)
    }

    fn of(slots: u32, slot_size: usize) -> Option<Self> {
        let layout = Self { slots, slot_size };
        let valid = (1..=MAX_SLOTS).contains(&slots)
            && slot_size > SLOT_HEADER
            && slot_size.is_multiple_of(64)
            && isize::try_from(layout.checked_size()?).is_ok();
        valid.then_some(layout)
    }

    fn checked_size(self) -> Option<usize> {
        self.slot_size
            .checked_mul(self.slots as usize)?
            .checked_add(HEADER)
    }

    /// Number of slots.
    #[must_use]
    pub fn slots(self) -> u32 {
        self.slots
    }

    /// Size of one slot in bytes, with its header.
    #[must_use]
    pub fn slot_size(self) -> usize {
        self.slot_size
    }

    /// Size of the whole region in bytes.
    #[must_use]
    pub fn size(self) -> usize {
        HEADER + self.slot_size * self.slots as usize
    }

    /// Most pixels of a frame.
    #[must_use]
    pub fn max_pixels(self) -> usize {
        (self.slot_size - SLOT_HEADER) / 2
    }

    /// First word of the slot of frame `seq`.
    fn slot(self, seq: u64) -> usize {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "smaller than the slot count"
        )]
        let index = ((seq - 1) % u64::from(self.slots)) as usize;
        (HEADER + index * self.slot_size) / 8
    }
}

/// Name of the region for a stream of a plugin.
///
/// macOS allows 31 characters, so the name is a hash there.
#[must_use]
pub fn region_name(instance: &str, plugin: &str, stream: &str) -> String {
    let name = format!("{}{plugin}-{stream}", instance_prefix(instance));
    if cfg!(target_os = "macos") {
        format!("ferrosky-{:016x}", hash(&name))
    } else {
        name
    }
}

/// Start of all region names of an instance.
fn instance_prefix(instance: &str) -> String {
    let safe: String = instance
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(32)
        .collect();
    // Two instances must never share a name, also when their names differ in other characters.
    format!("ferrosky-{safe}.{:08x}-", hash(instance) & 0xffff_ffff)
}

/// FNV-1a.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Remove the regions that a crashed daemon of this instance left behind. Call it before the
/// first stream. Only Linux keeps them where they can be listed; Windows removes them itself, and
/// on macOS a new stream replaces the old one of the same name.
pub fn remove_stale(instance: &str) {
    map::remove_with_prefix(&instance_prefix(instance));
}

/// Remove the name of a region that the caller has open; it lives until both sides close it.
/// Then a writer that crashes leaves nothing behind. Windows needs no such care.
pub fn unlink(name: &str) {
    map::remove(name);
}

/// Why a frame was not written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// Width times height is not the number of pixels.
    Shape,
    /// The frame has more pixels than a slot.
    TooLarge,
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Shape => "the frame size does not match its pixels",
            Self::TooLarge => "the frame is larger than a slot of the ring",
        })
    }
}

impl std::error::Error for WriteError {}

/// The producer of a stream. Dropping it ends the stream and removes the region; readers that
/// have it open can still read what is in it.
pub struct Writer {
    region: Region,
    name: String,
    layout: Layout,
    /// Number of the newest frame. Never read back from the region, which others can open.
    newest: u64,
    /// Numbers left out by [`Writer::skip`].
    skipped: u64,
}

impl fmt::Debug for Writer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer")
            .field("name", &self.name)
            .field("layout", &self.layout)
            .field("newest", &self.newest)
            .finish_non_exhaustive()
    }
}

impl Writer {
    /// Create the region `name` (see [`region_name`]), readable for this user only.
    ///
    /// # Errors
    /// When the system refuses the region, for example because there is too little memory.
    pub fn create(name: &str, layout: Layout) -> io::Result<Self> {
        let region = Region::create(name, layout.size())?;
        let writer = Self {
            region,
            name: name.to_owned(),
            layout,
            newest: 0,
            skipped: 0,
        };
        let words = writer.region.words();
        words[AT_COUNTS].store(pack_u32(LAYOUT_VERSION, layout.slots), Ordering::Relaxed);
        words[AT_SLOT_SIZE].store(layout.slot_size as u64, Ordering::Relaxed);
        words[AT_STATE].store(OPEN, Ordering::Relaxed);
        writer.heartbeat();
        // The magic comes last: a reader that sees it sees the rest.
        words[0].store(MAGIC, Ordering::Release);
        Ok(writer)
    }

    /// Name of the region.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Size of the ring.
    #[must_use]
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Say that the writer is alive. Writing a frame does it too.
    pub fn heartbeat(&self) {
        self.region.words()[AT_HEARTBEAT].store(now_ms(), Ordering::Relaxed);
    }

    /// Leave out the numbers of frames that were lost before they reached the ring, so that readers
    /// count them.
    pub fn skip(&mut self, frames: u64) {
        self.newest += frames;
        self.skipped += frames;
    }

    /// Publish a frame and return its number. `info.seq` is ignored.
    ///
    /// # Errors
    /// When the size of the frame does not fit; the ring stays as it was.
    pub fn write(&mut self, info: &FrameInfo, pixels: &[u16]) -> Result<u64, WriteError> {
        if u64::from(info.width) * u64::from(info.height) != pixels.len() as u64 {
            return Err(WriteError::Shape);
        }
        if pixels.len() > self.layout.max_pixels() {
            return Err(WriteError::TooLarge);
        }
        let len = u32::try_from(pixels.len()).map_err(|_| WriteError::TooLarge)?;
        let seq = self.newest + 1;
        let words = self.region.words();
        let start = self.layout.slot(seq);
        let slot = &words[start..start + self.layout.slot_size / 8];

        // A sequence lock: whoever sees new data also sees that the slot is being written.
        slot[0].store(2 * seq - 1, Ordering::Relaxed);
        fence(Ordering::Release);
        slot[1].store(info.timestamp_ns, Ordering::Relaxed);
        slot[2].store(info.exposure_ns, Ordering::Relaxed);
        slot[3].store(pack_u32(info.width, info.height), Ordering::Relaxed);
        slot[4].store(pack_u32(info.roi_x, info.roi_y), Ordering::Relaxed);
        let (x, y) = info.bayer_offset;
        let small = u32::from_ne_bytes([info.bit_depth, info.sensor_type, x, y]);
        slot[5].store(pack_u32(len, small), Ordering::Relaxed);
        slot[6].store(self.skipped, Ordering::Relaxed);
        let (whole, rest) = pixels.as_chunks::<4>();
        let data = &slot[SLOT_HEADER / 8..];
        for (word, four) in data.iter().zip(whole) {
            word.store(pack(*four), Ordering::Relaxed);
        }
        if !rest.is_empty() {
            let mut four = [0; 4];
            four[..rest.len()].copy_from_slice(rest);
            data[whole.len()].store(pack(four), Ordering::Relaxed);
        }
        slot[0].store(2 * seq, Ordering::Release);

        words[AT_SKIPPED].store(self.skipped, Ordering::Relaxed);
        words[AT_NEWEST].store(seq, Ordering::Release);
        self.newest = seq;
        self.heartbeat();
        Ok(seq)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.region.words()[AT_STATE].store(CLOSED, Ordering::Release);
        map::remove(&self.name);
    }
}

/// A consumer of a stream.
pub struct Reader {
    region: Region,
    layout: Layout,
    /// Number of the last frame that was read or skipped.
    seen: u64,
    dropped: u64,
    /// Frames the writer had left out when reading began, and since then.
    skipped_at_open: u64,
    lost: u64,
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("layout", &self.layout)
            .field("seen", &self.seen)
            .field("dropped", &self.dropped)
            .finish_non_exhaustive()
    }
}

impl Reader {
    /// Open the region of a stream. Reading starts with the next frame.
    ///
    /// # Errors
    /// [`io::ErrorKind::NotFound`] when the stream ended, [`io::ErrorKind::InvalidData`] when the
    /// region is no ring or has another layout version.
    pub fn open(name: &str) -> io::Result<Self> {
        let invalid = |text: &str| io::Error::new(io::ErrorKind::InvalidData, text.to_owned());
        let region = Region::open(name)?;
        let words = region.words();
        if words.len() * 8 < HEADER || words[0].load(Ordering::Acquire) != MAGIC {
            return Err(invalid("not a frame ring"));
        }
        let (version, slots) = unpack_u32(words[AT_COUNTS].load(Ordering::Relaxed));
        if version != LAYOUT_VERSION {
            return Err(invalid("the frame ring has another layout version"));
        }
        let layout = usize::try_from(words[AT_SLOT_SIZE].load(Ordering::Relaxed))
            .ok()
            .and_then(|size| Layout::of(slots, size))
            .filter(|layout| layout.size() <= words.len() * 8)
            .ok_or_else(|| invalid("the frame ring has an impossible size"))?;
        let seen = words[AT_NEWEST].load(Ordering::Acquire);
        let skipped_at_open = words[AT_SKIPPED].load(Ordering::Relaxed);
        Ok(Self {
            region,
            layout,
            seen,
            dropped: 0,
            skipped_at_open,
            lost: 0,
        })
    }

    /// Begin with the frame that was there when the reader opened the region, if there was one.
    #[must_use]
    pub fn from_newest(mut self) -> Self {
        self.seen = self.seen.saturating_sub(1);
        self
    }

    /// Size of the ring.
    #[must_use]
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Frames that were overwritten before this reader got to them or that the writer had to leave
    /// out ([`Writer::skip`]). Frames that [`Self::read_newest`] skips count too.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The part of [`Self::dropped`] that the writer left out. A writer of an older version does
    /// not say, so it counts as overwritten.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// The part of [`Self::dropped`] that this reader was too slow for.
    #[must_use]
    pub fn overwritten(&self) -> u64 {
        self.dropped - self.lost
    }

    /// Whether the writer ended the stream. Frames that are left can still be read.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.region.words()[AT_STATE].load(Ordering::Acquire) != OPEN
    }

    /// Time since the last sign of life of the writer.
    #[must_use]
    pub fn silence(&self) -> Duration {
        let last = self.region.words()[AT_HEARTBEAT].load(Ordering::Relaxed);
        Duration::from_millis(now_ms().saturating_sub(last))
    }

    /// Copy the next frame into `pixels`, whose memory is used again. `None` when there is no new
    /// frame yet.
    pub fn read_next(&mut self, pixels: &mut Vec<u16>) -> Option<FrameInfo> {
        self.read(pixels, u64::from(self.layout.slots) - 1)
    }

    /// Copy the newest frame into `pixels` and skip the ones before it. `None` when there is no
    /// new frame yet.
    pub fn read_newest(&mut self, pixels: &mut Vec<u16>) -> Option<FrameInfo> {
        self.read(pixels, 1)
    }

    /// Like [`Self::read_newest`], into a buffer that `buffer` gives for the number of pixels.
    pub fn read_newest_with<B: AsMut<[u16]>>(
        &mut self,
        mut buffer: impl FnMut(usize) -> B,
    ) -> Option<(FrameInfo, B)> {
        let mut filled = None;
        let info = self.read_with(
            &mut filled,
            |filled, len| filled.insert(buffer(len)).as_mut(),
            1,
        )?;
        filled.map(|pixels| (info, pixels))
    }

    /// Read the oldest unread one of the last `window` frames.
    fn read(&mut self, pixels: &mut Vec<u16>, window: u64) -> Option<FrameInfo> {
        self.read_with(
            pixels,
            |pixels, len| {
                pixels.resize(len, 0);
                pixels
            },
            window,
        )
    }

    /// `sized` makes the memory for a number of pixels in `buffer`.
    fn read_with<B>(
        &mut self,
        buffer: &mut B,
        mut sized: impl FnMut(&mut B, usize) -> &mut [u16],
        window: u64,
    ) -> Option<FrameInfo> {
        loop {
            let newest = self.region.words()[AT_NEWEST].load(Ordering::Acquire);
            if newest <= self.seen {
                return None;
            }
            // The writer is about to overwrite the oldest slot, so it is not tried.
            let seq = (self.seen + 1).max((newest + 1).saturating_sub(window));
            self.dropped += seq - self.seen - 1;
            self.seen = seq;
            if let Some((info, skipped)) = self.copy(seq, |len| sized(buffer, len)) {
                self.lost = skipped
                    .saturating_sub(self.skipped_at_open)
                    .min(self.dropped);
                return Some(info);
            }
            self.dropped += 1;
        }
    }

    /// Copy frame `seq`, or `None` when the writer overtook the copy.
    fn copy<'a>(
        &self,
        seq: u64,
        sized: impl FnOnce(usize) -> &'a mut [u16],
    ) -> Option<(FrameInfo, u64)> {
        let words = self.region.words();
        let start = self.layout.slot(seq);
        let slot = &words[start..start + self.layout.slot_size / 8];
        if slot[0].load(Ordering::Acquire) != 2 * seq {
            return None;
        }
        let (width, height) = unpack_u32(slot[3].load(Ordering::Relaxed));
        let (roi_x, roi_y) = unpack_u32(slot[4].load(Ordering::Relaxed));
        let (len, small) = unpack_u32(slot[5].load(Ordering::Relaxed));
        let [bit_depth, sensor_type, x, y] = small.to_ne_bytes();
        let skipped = slot[6].load(Ordering::Relaxed);
        let info = FrameInfo {
            seq,
            timestamp_ns: slot[1].load(Ordering::Relaxed),
            exposure_ns: slot[2].load(Ordering::Relaxed),
            width,
            height,
            roi_x,
            roi_y,
            bit_depth,
            sensor_type,
            bayer_offset: (x, y),
        };
        let len = len as usize;
        if len > self.layout.max_pixels() {
            return None;
        }
        let pixels = sized(len);
        if pixels.len() != len {
            return None;
        }
        let data = &slot[SLOT_HEADER / 8..];
        let (whole, rest) = pixels.as_chunks_mut::<4>();
        for (four, word) in whole.iter_mut().zip(data) {
            *four = unpack(word.load(Ordering::Relaxed));
        }
        if !rest.is_empty() {
            let four = unpack(data[whole.len()].load(Ordering::Relaxed));
            rest.copy_from_slice(&four[..rest.len()]);
        }
        fence(Ordering::Acquire);
        (slot[0].load(Ordering::Relaxed) == 2 * seq).then_some((info, skipped))
    }
}

fn pack(pixels: [u16; 4]) -> u64 {
    let [[a, b], [c, d], [e, f], [g, h]] = pixels.map(u16::to_ne_bytes);
    u64::from_ne_bytes([a, b, c, d, e, f, g, h])
}

fn unpack(word: u64) -> [u16; 4] {
    let [a, b, c, d, e, f, g, h] = word.to_ne_bytes();
    [[a, b], [c, d], [e, f], [g, h]].map(u16::from_ne_bytes)
}

/// Two `u32` that lie one after the other in memory.
fn pack_u32(first: u32, second: u32) -> u64 {
    let ([a, b, c, d], [e, f, g, h]) = (first.to_ne_bytes(), second.to_ne_bytes());
    u64::from_ne_bytes([a, b, c, d, e, f, g, h])
}

fn unpack_u32(word: u64) -> (u32, u32) {
    let [a, b, c, d, e, f, g, h] = word.to_ne_bytes();
    (
        u32::from_ne_bytes([a, b, c, d]),
        u32::from_ne_bytes([e, f, g, h]),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| {
            u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The region as atomic words. Shared memory is only ever touched through these.
fn as_words<'a>(start: *const u8, len: usize) -> &'a [AtomicU64] {
    debug_assert!(start.addr().is_multiple_of(align_of::<AtomicU64>()));
    // SAFETY: `map` passes the start and length of a live mapping, which is page aligned, and
    // binds the lifetime to it. Atomics have interior mutability, so writes of other processes are
    // allowed. A mapping that can only be read is only loaded from.
    unsafe { std::slice::from_raw_parts(start.cast(), len / 8) }
}
