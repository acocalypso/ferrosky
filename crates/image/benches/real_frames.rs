// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image pipeline on real camera frames (for example IMX455 at 61 MP and IMX461 at 97 MP).
//!
//! Every `*.fit` / `*.fits` file in `$FERROSKY_BENCH_FRAMES` (default: `benchmark` in the
//! repository) becomes one Criterion group named after the file stem. The frames are large
//! and are not part of the repository; without any file the bench prints a note and exits.
//! FITS writes go to `$FERROSKY_BENCH_DIR` (a RAM disk if set), else the system temp directory.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ferrosky_core::frame::FramePool;
use ferrosky_core::meta::ImageMetadata;
use ferrosky_image::{RenderFormat, RenderRequest, StretchParams, render, statistics, stretch_lut};
use ferrosky_imageio::{FitsWriteOptions, read_fits, write_fits};
use std::hint::black_box;
use std::path::PathBuf;

fn frame_files() -> Vec<PathBuf> {
    let dir = std::env::var_os("FERROSKY_BENCH_FRAMES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benchmark"),
        PathBuf::from,
    );
    let Ok(entries) = std::fs::read_dir(&dir) else {
        eprintln!("real_frames: no directory {}", dir.display());
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("fit") || e.eq_ignore_ascii_case("fits"))
        })
        .collect();
    files.sort();
    if files.is_empty() {
        eprintln!("real_frames: no FITS files in {}", dir.display());
    }
    files
}

fn benches(c: &mut Criterion) {
    let out = match std::env::var_os("FERROSKY_BENCH_DIR") {
        Some(d) => tempfile::tempdir_in(d),
        None => tempfile::tempdir(),
    }
    .unwrap();
    for path in frame_files() {
        let stem = path
            .file_stem()
            .map_or_else(|| "frame".into(), |s| s.to_string_lossy().into_owned());
        let pool = FramePool::new(2);
        let (frame, _) = read_fits(&path, &pool).unwrap();
        let (w, h) = (frame.width, frame.height);
        let bytes = u64::from(w) * u64::from(h) * 2;
        eprintln!(
            "real_frames: {stem} {w} x {h} ({:.1} MP, {:?})",
            f64::from(w) * f64::from(h) / 1e6,
            frame.sensor_type
        );

        let mut g = c.benchmark_group(format!("real/{stem}"));
        g.sample_size(10);
        g.throughput(Throughput::Bytes(bytes));
        g.bench_function("fits_read", |b| {
            b.iter(|| read_fits(black_box(&path), &pool).unwrap());
        });
        let tmp = out.path().join(format!("{stem}.fits"));
        let meta = ImageMetadata::default();
        g.bench_function("fits_write", |b| {
            b.iter(|| {
                write_fits(
                    &tmp,
                    black_box(&frame),
                    &meta,
                    &FitsWriteOptions { sync: false },
                )
                .unwrap();
            });
        });
        g.bench_function("stats", |b| {
            b.iter(|| statistics(black_box(&frame.pixels), w, h, 16));
        });
        let st = statistics(&frame.pixels, w, h, 16);
        g.bench_function("stretch_lut", |b| {
            b.iter(|| stretch_lut(black_box(&st), StretchParams::default()));
        });
        let preview = RenderRequest {
            width: Some(1280),
            stretch: Some(StretchParams::default()),
            debayer: None,
            format: RenderFormat::Jpeg { quality: 85 },
        };
        g.bench_function("preview_1280_jpeg", |b| {
            b.iter(|| render(black_box(&frame), &st, &preview).unwrap());
        });
        g.bench_function("stars_hfr", |b| {
            b.iter(|| ferrosky_image::stars::detect_frame(black_box(&frame)).unwrap());
        });
        g.bench_function("stars_hocus_focus", |b| {
            b.iter(|| ferrosky_image::hocus_focus::detect_frame(black_box(&frame)).unwrap());
        });
        g.finish();

        for (detector, stars) in [
            ("Ferrosky", ferrosky_image::stars::detect_frame(&frame)),
            (
                "Hocus Focus",
                ferrosky_image::hocus_focus::detect_frame(&frame),
            ),
        ] {
            let stars = stars.unwrap();
            eprintln!(
                "real_frames: {stem} {detector}: {} stars, median HFR {:?} px",
                stars.stars.len(),
                stars.median_hfr_px()
            );
        }
    }
}

criterion_group!(group, benches);
criterion_main!(group);
