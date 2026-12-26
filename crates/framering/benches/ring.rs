// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What a frame costs the daemon (write) and a plugin (read).

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ferrosky_framering::{DEFAULT_SLOTS, FrameInfo, Layout, Reader, Writer, region_name};
use std::hint::black_box;

fn ring(c: &mut Criterion) {
    let mut group = c.benchmark_group("framering");
    for (label, width, height) in [("640x480", 640, 480), ("4096x2160", 4096, 2160)] {
        let pixels = vec![1234_u16; (width * height) as usize];
        let info = FrameInfo {
            width,
            height,
            bit_depth: 16,
            ..FrameInfo::default()
        };
        let name = region_name(&format!("bench-{}", std::process::id()), "bench", label);
        let layout = Layout::new(DEFAULT_SLOTS, pixels.len()).expect("layout");
        let mut writer = Writer::create(&name, layout).expect("region");
        let mut reader = Reader::open(&name).expect("reader");
        group.throughput(Throughput::Bytes(pixels.len() as u64 * 2));
        group.bench_function(format!("write_{label}"), |b| {
            b.iter(|| writer.write(&info, black_box(&pixels)).expect("fits"));
        });
        let mut copy = Vec::new();
        group.bench_function(format!("write_read_{label}"), |b| {
            b.iter(|| {
                writer.write(&info, black_box(&pixels)).expect("fits");
                reader.read_newest(&mut copy).expect("a frame")
            });
        });
    }
    group.finish();
}

criterion_group!(benches, ring);
criterion_main!(benches);
