// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in real solves with the native Skyshot engine and an installed index.
//!
//! ```sh
//! FERROSKY_SKYSHOT_INDEX=<data>/solvers/skyshot-full \
//!   cargo test --release -p ferrosky-platesolve --test skyshot_native -- --ignored --nocapture
//! ```
//!
//! The index is opened once; every reference field is solved after one warm-up pass, hinted
//! (pointing and scale, as from a mount) and blind, with three timed passes each.

#![cfg(feature = "skyshot")]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_platesolve::{IndexSource, SkyshotSolver, SolveOptions, Solver};
use tokio_util::sync::CancellationToken;

#[path = "common/solve_fields.rs"]
#[allow(dead_code, reason = "the renderer is shared with other harnesses")]
mod solve_fields;

use solve_fields::{fields, separation_arcsec};

const PASSES: usize = 3;

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = (percent * (sorted.len() - 1)).div_ceil(100);
    sorted[rank.min(sorted.len() - 1)]
}

#[test]
#[ignore = "requires FERROSKY_SKYSHOT_INDEX pointing at an installed Skyshot index"]
fn native_skyshot_solves_the_reference_set() {
    let Some(index) = std::env::var_os("FERROSKY_SKYSHOT_INDEX").map(PathBuf::from) else {
        eprintln!("FERROSKY_SKYSHOT_INDEX is not set");
        return;
    };
    let index = std::path::absolute(index).expect("absolute index path");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let solver = Arc::new(
        SkyshotSolver::new(IndexSource::Directory(index), Duration::from_secs(15)).expect("solver"),
    );
    let opened = Instant::now();
    runtime
        .block_on(solver.reload())
        .expect("open index")
        .expect("index present");
    println!(
        "index opened in {:.1} ms",
        opened.elapsed().as_secs_f64() * 1e3
    );

    let work = tempfile::tempdir().expect("tempdir");
    let fields = fields();
    let images: Vec<_> = fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let path = std::path::absolute(work.path().join(format!(
                "{:02}-{}.fits",
                index + 1,
                field.name
            )))
            .expect("absolute");
            field.render(&path);
            path
        })
        .collect();
    let cancel = CancellationToken::new();
    for (mode, blind) in [("hinted", false), ("blind", true)] {
        let mut times = Vec::new();
        let mut failures = Vec::new();
        let mut max_center = 0.0_f64;
        let mut max_angle = 0.0_f64;
        for pass in 0..=PASSES {
            for (field, image) in fields.iter().zip(&images) {
                let options = if blind {
                    SolveOptions::default()
                } else {
                    field.hinted_options()
                };
                let started = Instant::now();
                let result = runtime.block_on(solver.solve(image, &options, &cancel));
                let elapsed = started.elapsed().as_secs_f64() * 1e3;
                if pass == 0 {
                    continue;
                }
                times.push(elapsed);
                let truth = field.truth();
                match result {
                    Ok(solution) => {
                        let center = separation_arcsec(solution.geometry.center, truth.center);
                        let angle = (solution.geometry.position_angle - truth.position_angle)
                            .wrap_pm180()
                            .deg()
                            .abs();
                        max_center = max_center.max(center);
                        max_angle = max_angle.max(angle);
                        if center > 2.0 || angle > 0.05 || solution.geometry.parity != truth.parity
                        {
                            failures.push(format!(
                                "{}: center {center:.2}\" PA {angle:.4}",
                                field.name
                            ));
                        }
                    }
                    Err(error) => failures.push(format!("{}: {error}", field.name)),
                }
            }
        }
        times.sort_by(f64::total_cmp);
        println!(
            "native Skyshot {mode}: {}/{} correct, median {:.1} ms, p95 {:.1} ms, max {:.1} ms, max center error {max_center:.3}\", max angle error {max_angle:.4} deg",
            times.len() - failures.len(),
            times.len(),
            percentile(&times, 50),
            percentile(&times, 95),
            times.last().copied().unwrap_or_default(),
        );
        assert!(failures.is_empty(), "{mode}: {failures:#?}");
    }
}
