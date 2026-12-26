// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Synthetic-data generators: numeric casts are intentional here.
#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]

//! Live stacking benches: one 26 MP frame (6248 x 4176) at binning 2, mono and colour, and the
//! registration of two dense star lists.

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_livestack::stacker::synthetic::{Lcg, catalogue};
use ferrosky_livestack::{
    Combine, RegisterParams, Similarity, Stacker, StackerConfig, reduce, register, thread_pool,
};
use std::hint::black_box;

const W: u32 = 6248;
const H: u32 = 4176;

/// A 26 MP frame with about 1200 Gaussian stars on a noisy sky; `shift` moves the field.
fn frame(sensor: SensorType, shift: (f64, f64), seed: u64) -> RawFrame {
    let (w, h) = (W as usize, H as usize);
    let mut rng = Lcg(seed);
    let mut px: Vec<u16> = (0..w * h)
        .map(|_| (1200.0 + 18.0 * rng.gauss()).clamp(0.0, 65535.0) as u16)
        .collect();
    for (x, y, peak) in catalogue(W, H, 1200, 77) {
        let (cx, cy) = (x + shift.0, y + shift.1);
        let sigma = 2.2;
        for yy in (cy as isize - 9).max(0)..=(cy as isize + 9).min(h as isize - 1) {
            for xx in (cx as isize - 9).max(0)..=(cx as isize + 9).min(w as isize - 1) {
                let d2 = (xx as f64 - cx).powi(2) + (yy as f64 - cy).powi(2);
                let add = peak * (-d2 / (2.0 * sigma * sigma)).exp();
                let i = yy as usize * w + xx as usize;
                px[i] = (f64::from(px[i]) + add).min(60_000.0) as u16;
            }
        }
    }
    RawFrame {
        width: W,
        height: H,
        bit_depth: 16,
        pixels: Pixels::from_vec(px),
        sensor_type: sensor,
        bayer_offset: (0, 0),
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: std::time::Duration::from_secs(1),
    }
}

fn stack_frame(c: &mut Criterion, name: &str, sensor: SensorType, combine: Combine) {
    let first = frame(sensor, (0.0, 0.0), 1);
    let second = frame(sensor, (9.0, -6.0), 2);
    let config = StackerConfig {
        binning: 2,
        combine,
        ..StackerConfig::default()
    };
    let pool = thread_pool(4).unwrap();
    let mut stacker = Stacker::new(config, &first).unwrap();
    pool.install(|| stacker.add_frame(&first));
    let mut group = c.benchmark_group("livestack");
    group.sample_size(10);
    group.bench_function(name, |b| {
        b.iter(|| black_box(pool.install(|| stacker.add_frame(&second))));
    });
    group.finish();
}

fn benches(c: &mut Criterion) {
    stack_frame(
        c,
        "add_frame_26mp_bin2_mono_mean",
        SensorType::Monochrome,
        Combine::Mean,
    );
    stack_frame(
        c,
        "add_frame_26mp_bin2_mono_sigma",
        SensorType::Monochrome,
        Combine::KappaSigma { kappa: 3.0 },
    );
    stack_frame(
        c,
        "add_frame_26mp_bin2_rggb_mean",
        SensorType::Rggb,
        Combine::Mean,
    );

    let mono = frame(SensorType::Monochrome, (0.0, 0.0), 3);
    let mut group = c.benchmark_group("livestack");
    group.sample_size(10);
    group.bench_function("reduce_26mp_bin2_mono", |b| {
        b.iter(|| black_box(reduce(&mono, 2).unwrap()));
    });
    group.finish();

    let reference: Vec<[f64; 2]> = catalogue(W, H, 400, 5)
        .iter()
        .map(|&(x, y, _)| [x, y])
        .collect();
    let truth = Similarity {
        a: 0.9999,
        b: 0.01,
        tx: 31.0,
        ty: -17.0,
    };
    let inverse = truth.inverse();
    let moved: Vec<[f64; 2]> = reference.iter().map(|&p| inverse.apply(p)).collect();
    c.bench_function("livestack/register_400_stars", |b| {
        b.iter(|| black_box(register(&reference, &moved, &RegisterParams::default()).unwrap()));
    });
}

criterion_group!(livestack, benches);
criterion_main!(livestack);
