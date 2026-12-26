// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue search and pack-load benchmarks with every Celestia Atlas pack loaded.
//!
//! The benchmark builds the packs from a Celestia Atlas checkout on first use and does
//! nothing when none is available.

#[path = "../tests/common/perf.rs"]
mod perf;

use criterion::{Criterion, criterion_group, criterion_main};
use ferrosky_catalog::{Catalog, Filters};

fn catalog_benches(c: &mut Criterion) {
    let dir = perf::cached_pack_dir();
    if perf::build_all_packs(&dir).is_none() {
        eprintln!("no Celestia Atlas checkout; skipping catalogue benchmarks");
        return;
    }
    let catalog = Catalog::open_dir(&dir).expect("packs open");
    let filters = Filters::default();

    c.bench_function("catalog/open_dir_all_packs", |b| {
        b.iter(|| Catalog::open_dir(&dir).expect("packs open"));
    });
    c.bench_function("catalog/search_query_mix", |b| {
        b.iter(|| {
            for query in perf::query_mix() {
                std::hint::black_box(catalog.search(query, &filters, 50).expect("search"));
            }
        });
    });
    for (label, query) in [
        ("exact_designation", "NGC 7000"),
        ("common_name", "Andromeda"),
        ("short_prefix", "m"),
        ("substring_scan", "nebula"),
        ("miss", "xyzzy"),
    ] {
        c.bench_function(&format!("catalog/search/{label}"), |b| {
            b.iter(|| std::hint::black_box(catalog.search(query, &filters, 50).expect("search")));
        });
    }
}

criterion_group!(benches, catalog_benches);
criterion_main!(benches);
