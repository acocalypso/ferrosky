// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS write/read at 26 MP, 16-bit. Directory: `$FERROSKY_BENCH_DIR` (a RAM disk if set),
//! else the system temp directory.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{FitsWriteOptions, read_fits, write_fits};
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
        sensor_type: SensorType::Monochrome,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: std::time::Duration::from_secs(1),
    }
}

fn benches(c: &mut Criterion) {
    let dir = match std::env::var_os("FERROSKY_BENCH_DIR") {
        Some(d) => tempfile::tempdir_in(d),
        None => tempfile::tempdir(),
    }
    .unwrap();
    let f = frame();
    let meta = ImageMetadata::default();
    let path = dir.path().join("bench.fits");
    let bytes = u64::from(f.width) * u64::from(f.height) * 2;
    let mut g = c.benchmark_group("fits_26mp");
    g.sample_size(10);
    g.throughput(Throughput::Bytes(bytes));
    g.bench_function("write", |b| {
        b.iter(|| {
            write_fits(
                &path,
                black_box(&f),
                &meta,
                &FitsWriteOptions { sync: false },
            )
            .unwrap()
        });
    });
    write_fits(&path, &f, &meta, &FitsWriteOptions::default()).unwrap();
    let pool = FramePool::new(2);
    g.bench_function("read", |b| {
        b.iter(|| read_fits(black_box(&path), &pool).unwrap());
    });
    g.finish();
}

criterion_group!(group, benches);
criterion_main!(group);
