// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Measurement of the T44 / M4 catalogue targets with every pack loaded.
//!
//! Run with `cargo test -p ferrosky-catalog --release --test perf -- --ignored --nocapture`.
//! Targets on a Raspberry Pi 4: search p99 below 20 ms, pack loading below 200 ms and a
//! resident-memory increase below 30 MB. The numbers printed here are for the machine that
//! runs the test; the Pi figures need the same run on a Pi.

mod common;

use std::time::Instant;

use common::perf::{build_all_packs, cached_pack_dir, percentile, query_mix};
use ferrosky_catalog::{Catalog, Filters};

fn resident_mb() -> f64 {
    #[allow(clippy::cast_precision_loss)]
    memory_stats::memory_stats().map_or(0.0, |usage| usage.physical_mem as f64 / 1_048_576.0)
}

#[test]
#[ignore = "needs a Celestia Atlas checkout and an idle machine; reports numbers"]
fn search_latency_load_time_and_memory_with_all_packs() {
    let dir = cached_pack_dir();
    let Some(count) = build_all_packs(&dir) else {
        eprintln!("SKIP: no Celestia Atlas checkout (set FERROSKY_ATLAS_DIR)");
        return;
    };

    let rss_before = resident_mb();
    let started = Instant::now();
    let catalog = Catalog::open_dir(&dir).unwrap();
    let first_load_ms = started.elapsed().as_secs_f64() * 1e3;
    assert_eq!(catalog.packs().count(), count);
    let objects: u64 = catalog
        .packs()
        .map(|pack| u64::from(pack.object_count))
        .sum();
    let rss_loaded = resident_mb();

    let mut reloads = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        let again = Catalog::open_dir(&dir).unwrap();
        reloads.push(started.elapsed().as_secs_f64() * 1e3);
        drop(again);
    }
    reloads.sort_by(f64::total_cmp);

    let filters = Filters::default();
    let typed = Filters {
        object_type: Some("Galaxy".into()),
        max_magnitude: Some(12.0),
        ..Filters::default()
    };
    let mut samples = Vec::new();
    let mut worst: (f64, &str) = (0.0, "");
    for round in 0..40 {
        for query in query_mix() {
            let filter = if round % 4 == 3 { &typed } else { &filters };
            let started = Instant::now();
            let found = catalog.search(query, filter, 50).unwrap();
            let elapsed = started.elapsed().as_secs_f64() * 1e3;
            std::hint::black_box(found);
            if elapsed > worst.0 {
                worst = (elapsed, query);
            }
            samples.push(elapsed);
        }
    }
    samples.sort_by(f64::total_cmp);
    let rss_after = resident_mb();

    println!("packs: {count}, objects: {objects}");
    println!("open_dir first (cold-ish): {first_load_ms:.2} ms");
    println!(
        "open_dir repeat median {:.2} ms, max {:.2} ms",
        percentile(&reloads, 0.5),
        reloads.last().copied().unwrap_or_default()
    );
    println!(
        "search ({} samples): p50 {:.3} ms, p99 {:.3} ms, max {:.3} ms ({:?})",
        samples.len(),
        percentile(&samples, 0.5),
        percentile(&samples, 0.99),
        worst.0,
        worst.1
    );
    println!(
        "RSS before {rss_before:.1} MB, after open {rss_loaded:.1} MB (+{:.1}), after queries {rss_after:.1} MB (+{:.1})",
        rss_loaded - rss_before,
        rss_after - rss_before
    );
    if !cfg!(debug_assertions) {
        assert!(percentile(&samples, 0.99) < 20.0, "search p99 target");
        assert!(percentile(&reloads, 0.5) < 200.0, "load target");
        assert!(rss_after - rss_before < 30.0, "RSS target");
    }
}
