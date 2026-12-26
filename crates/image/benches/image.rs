// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Synthetic-data generators: numeric casts and short math names are intentional here.
#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value
)]

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_image::{
    BayerPattern, RenderFormat, RenderRequest, StretchParams, render, statistics, stretch_lut,
};
use std::hint::black_box;

fn frame() -> RawFrame {
    let (w, h) = (6248u32, 4176u32);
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
        sensor_type: SensorType::Rggb,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: std::time::Duration::from_secs(1),
    }
}

/// The noise frame with about 1500 Gaussian stars (sigma 1.5-3 px) stamped on it, a
/// typical dense 26 MP light frame for the star-metric benchmark.
fn star_frame() -> RawFrame {
    let mut f = frame();
    let (w, h) = (f.width as usize, f.height as usize);
    let mut px = f.pixels.to_vec();
    let mut s = 7u64;
    let mut next = || {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (s >> 33) as f64 / f64::from(1u32 << 31)
    };
    for _ in 0..1500 {
        let (cx, cy) = (
            30.0 + next() * (w - 60) as f64,
            30.0 + next() * (h - 60) as f64,
        );
        let sigma = 1.5 + next() * 1.5;
        let peak = 800.0 + next() * 20_000.0;
        let r = (4.0 * sigma).ceil() as isize;
        for dy in -r..=r {
            for dx in -r..=r {
                let (x, y) = (cx as isize + dx, cy as isize + dy);
                let d2 = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
                let i = y as usize * w + x as usize;
                px[i] = px[i].saturating_add((peak * (-0.5 * d2 / (sigma * sigma)).exp()) as u16);
            }
        }
    }
    f.pixels = Pixels::from_vec(px);
    f
}

fn benches(c: &mut Criterion) {
    let f = frame();
    let mut g = c.benchmark_group("26mp");
    g.sample_size(10);
    g.bench_function("stats", |b| {
        b.iter(|| statistics(black_box(&f.pixels), f.width, f.height, 16));
    });
    let st = statistics(&f.pixels, f.width, f.height, 16);
    g.bench_function("stretch_lut", |b| {
        b.iter(|| stretch_lut(black_box(&st), StretchParams::default()));
    });
    let req = RenderRequest {
        width: Some(1280),
        stretch: Some(StretchParams::default()),
        debayer: Some(BayerPattern::Rggb),
        format: RenderFormat::Jpeg { quality: 85 },
    };
    g.bench_function("preview_1280_jpeg_osc", |b| {
        b.iter(|| render(black_box(&f), &st, &req).unwrap());
    });
    let mono = RenderRequest {
        debayer: None,
        ..req.clone()
    };
    g.bench_function("preview_1280_jpeg_mono", |b| {
        b.iter(|| render(black_box(&f), &st, &mono).unwrap());
    });
    // Full-size OSC render: dominated by the debayer + stretch of all 26 MP.
    let full = RenderRequest {
        width: None,
        ..req.clone()
    };
    g.bench_function("debayer_full_osc_jpeg", |b| {
        b.iter(|| render(black_box(&f), &st, &full).unwrap());
    });
    let stars = star_frame();
    g.bench_function("stars_hfr", |b| {
        b.iter(|| ferrosky_image::stars::detect_frame(black_box(&stars)).unwrap());
    });
    g.bench_function("stars_hocus_focus", |b| {
        b.iter(|| ferrosky_image::hocus_focus::detect_frame(black_box(&stars)).unwrap());
    });
    g.finish();
}

criterion_group!(group, benches);
criterion_main!(group);
