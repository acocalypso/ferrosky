// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A 26 MP write must not allocate a second full-frame buffer.
#![allow(unsafe_code)]

use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{FitsWriteOptions, write_fits, write_fits_to};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delegates to the system allocator, only adding counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn no_second_full_frame_buffer() {
    let (w, h) = (6248u32, 4176u32); // 26 MP
    let frame = RawFrame {
        width: w,
        height: h,
        bit_depth: 16,
        pixels: Pixels::from_vec(vec![1234u16; (w * h) as usize]),
        sensor_type: SensorType::Monochrome,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: std::time::Duration::ZERO,
    };
    let meta = ImageMetadata::default();
    let dir = tempfile::tempdir().unwrap();
    let frame_bytes = (w * h) as usize * 2;

    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let base = LIVE.load(Relaxed);
    write_fits(
        &dir.path().join("a.fits"),
        &frame,
        &meta,
        &FitsWriteOptions::default(),
    )
    .unwrap();
    let extra = PEAK.load(Relaxed) - base;
    assert!(
        extra < 4 << 20,
        "write_fits peaked at {extra} extra bytes (frame = {frame_bytes})"
    );

    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let base = LIVE.load(Relaxed);
    write_fits_to(&mut std::io::sink(), &frame, &meta).unwrap();
    let extra = PEAK.load(Relaxed) - base;
    assert!(
        extra < 4 << 20,
        "write_fits_to peaked at {extra} extra bytes"
    );
}
