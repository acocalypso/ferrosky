// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Synthetic-data generator: numeric casts are intentional here.
#![allow(clippy::cast_possible_truncation)]

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_autofocus::preview::render_step_preview;
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use std::hint::black_box;

/// A 20 MP mono frame with sensor noise, the size of a common astro camera.
fn frame() -> RawFrame {
    let (w, h) = (5496u32, 3672u32);
    let mut s = 1u64;
    let px: Vec<u16> = (0..w * h)
        .map(|_| {
            s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            1000 + ((s >> 40) % 400) as u16
        })
        .collect();
    RawFrame {
        width: w,
        height: h,
        bit_depth: 16,
        pixels: Pixels::from_vec(px),
        sensor_type: SensorType::Monochrome,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: std::time::Duration::from_secs(1),
    }
}

fn benches(c: &mut Criterion) {
    let f = frame();
    let mut g = c.benchmark_group("autofocus");
    g.sample_size(10);
    // Target: at most 8 ms on a desktop and 40 ms on a Raspberry Pi 5 (the redesign plan,
    // section 4.2). Statistics, stretch, resampling and the JPEG encode of one step.
    g.bench_function("autofocus_step_preview", |b| {
        b.iter(|| render_step_preview(black_box(&f), &[]).unwrap());
    });
    g.finish();
}

criterion_group!(group, benches);
criterion_main!(group);
