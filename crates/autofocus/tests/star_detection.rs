// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Star detection judged by what autofocus needs: the error of the best position on synthetic
//! focus runs. For the full tables run
//! `cargo test --release -p ferrosky-autofocus --test star_detection -- --ignored --nocapture`.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "sizes and positions of a simulation"
)]

mod focus_run;

use ferrosky_autofocus::fit::{FitMethod, Goal, fit};
use ferrosky_autofocus::run::RunOptions;
use ferrosky_core::frame::{RawFrame, SensorType};
use ferrosky_image::stars::StarAnalysis;
use ferrosky_image::{hocus_focus, stars};
use focus_run::{
    CASSEGRAIN, CROWDED, FAINT, Field, NEWTONIAN, NORMAL, REFRACTOR, Rng, Scene, Telescope,
};
use std::ops::Range;
use std::time::{Duration, Instant};

type Detect = fn(&RawFrame) -> StarAnalysis;

const FERROSKY: Detect = |frame| stars::detect_frame(frame).unwrap();
const HOCUS_FOCUS: Detect = |frame| hocus_focus::detect_frame(frame).unwrap();
const DETECTORS: [(&str, Detect); 2] = [("Ferrosky", FERROSKY), ("Hocus Focus", HOCUS_FOCUS)];
const FITS: [FitMethod; 2] = [FitMethod::TrendHyperbolic, FitMethod::Hyperbolic];

#[derive(Clone, Copy)]
struct Case {
    telescope: Telescope,
    field: Field,
    sensor: SensorType,
    size: (usize, usize),
    samples: u8,
    /// Size of a star at the end of the sweep over its size in focus.
    growth: f64,
}

/// What one run of one detector gave.
struct Outcome {
    /// Distance from the true focus in critical focus zones, per fit method.
    errors: [Option<f64>; 2],
    /// Stars next to the focus and in the outermost planned step.
    stars: [usize; 2],
    /// Measured size over the true size, as half-flux radius and as mean radius.
    sizes: [[f64; 2]; 2],
}

fn run(case: &Case, seed: u64, detect: Detect) -> Outcome {
    let scene = Scene::new(case.telescope, case.field, case.sensor, case.size, seed);
    let options = RunOptions {
        step_size: case.telescope.step_size(case.samples, case.growth),
        samples: case.samples,
        ..RunOptions::default()
    };
    let offset = (Rng::new(seed + 77).uniform() * 3.0 - 1.5) * f64::from(options.step_size);
    let sweep = scene.sweep(&options, (scene.focus + offset) as i32, &detect);
    let errors = FITS.map(|method| {
        fit(&sweep.points, method, Goal::Minimize)
            .ok()
            .filter(|fit| fit.r_squared >= options.min_r_squared)
            .map(|fit| (fit.position - scene.focus).abs() / case.telescope.focus_zone())
    });
    let distance = |index: usize| (f64::from(sweep.steps[index].position) - scene.focus).abs();
    let order = |a: &usize, b: &usize| distance(*a).total_cmp(&distance(*b));
    let ends = [
        (0..sweep.steps.len()).min_by(order).unwrap(),
        (0..usize::from(case.samples)).max_by(order).unwrap(),
    ];
    Outcome {
        errors,
        stars: ends.map(|index| sweep.analyses[index].stars.len()),
        sizes: ends.map(|index| {
            let truth = scene.profile(sweep.steps[index].position);
            let value = sweep.steps[index].hfr_px.unwrap_or(f64::NAN);
            [value / truth.half_flux, value / truth.mean_radius]
        }),
    }
}

/// Mirrors are the hard case: far from focus the stars are rings.
#[test]
fn a_newtonian_is_focused_within_a_fifth_of_the_focus_zone() {
    let case = Case {
        telescope: NEWTONIAN,
        field: NORMAL,
        sensor: SensorType::Monochrome,
        size: (800, 600),
        samples: 9,
        growth: 4.0,
    };
    for seed in 1..=2 {
        let outcome = run(&case, seed, HOCUS_FOCUS);
        for error in outcome.errors {
            assert!(error.is_some_and(|error| error < 0.2), "{error:?}");
        }
        for [_, mean_radius] in outcome.sizes {
            assert!((0.75..1.15).contains(&mean_radius), "{mean_radius}");
        }
    }
}

fn quantile(mut values: Vec<f64>, share: f64) -> f64 {
    values.retain(|value| value.is_finite());
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return f64::NAN;
    }
    values[((values.len() - 1) as f64 * share).round() as usize]
}

fn sensor_name(sensor: SensorType) -> &'static str {
    if sensor == SensorType::Monochrome {
        "mono"
    } else {
        "colour"
    }
}

#[test]
#[ignore = "long comparison, run it in release mode"]
fn comparison_table() {
    let number = |name: &str, default: u64| {
        std::env::var(name).map_or(default, |value| value.parse().unwrap())
    };
    let first = number("FOCUS_SEED", 1);
    let seeds = first..first + number("FOCUS_RUNS", 12);
    println!(
        "| Telescope | Field | Sensor | Sweep | Detector | Trend hyperbola | Hyperbola | Stars | Size (half flux) | Size (mean radius) |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for (samples, growth) in [(9, 4.0), (13, 8.0)] {
        for telescope in [REFRACTOR, NEWTONIAN, CASSEGRAIN] {
            for (field, sensor) in [
                (NORMAL, SensorType::Monochrome),
                (FAINT, SensorType::Monochrome),
                (CROWDED, SensorType::Monochrome),
                (NORMAL, SensorType::Rggb),
            ] {
                let case = Case {
                    telescope,
                    field,
                    sensor,
                    size: (1200, 900),
                    samples,
                    growth,
                };
                for (name, detect) in DETECTORS {
                    print_row(&case, name, detect, seeds.clone());
                }
            }
        }
    }
}

fn print_row(case: &Case, name: &str, detect: Detect, seeds: Range<u64>) {
    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let workers: Vec<_> = seeds
            .map(|seed| scope.spawn(move || run(case, seed, detect)))
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let fits = [0, 1].map(|index| {
        let errors: Vec<f64> = outcomes.iter().filter_map(|o| o.errors[index]).collect();
        let outside = errors.iter().filter(|error| **error > 0.5).count();
        let failed = outcomes.len() - errors.len();
        if errors.is_empty() {
            return format!("all {failed} failed");
        }
        format!(
            "{:.3} / {:.3}, failed {failed}, outside {outside}",
            quantile(errors.clone(), 0.5),
            quantile(errors, 0.9),
        )
    });
    let pair = |digits: usize, value: &dyn Fn(&Outcome, usize) -> f64| {
        let [near, far] =
            [0, 1].map(|end| quantile(outcomes.iter().map(|o| value(o, end)).collect(), 0.5));
        format!("{near:.digits$} / {far:.digits$}")
    };
    println!(
        "| {} | {} | {} | {}, x{} | {name} | {} | {} | {} | {} | {} |",
        case.telescope.name,
        case.field.name,
        sensor_name(case.sensor),
        case.samples,
        case.growth,
        fits[0],
        fits[1],
        pair(0, &|o, end| o.stars[end] as f64),
        pair(2, &|o, end| o.sizes[end][0]),
        pair(2, &|o, end| o.sizes[end][1]),
    );
}

#[test]
#[ignore = "measures time, run it alone and in release mode"]
fn time_per_frame() {
    println!("| Picture | Ferrosky | Hocus Focus |\n|---|---|---|");
    for (size, sensor, field) in [
        ((6248, 4176), SensorType::Monochrome, NORMAL),
        ((6248, 4176), SensorType::Rggb, NORMAL),
        ((6248, 4176), SensorType::Monochrome, CROWDED),
        ((4000, 4000), SensorType::Monochrome, NORMAL),
    ] {
        let scene = Scene::new(NEWTONIAN, field, sensor, size, 1);
        let far = 2 * i32::try_from(NEWTONIAN.step_size(9, 4.0)).unwrap();
        for (place, offset) in [("in focus", 0), ("far from focus", far)] {
            let frame = scene.frame(scene.focus as i32 + offset);
            let times = DETECTORS.map(|(_, detect)| {
                let best = (0..7)
                    .map(|_| {
                        let start = Instant::now();
                        std::hint::black_box(detect(&frame));
                        start.elapsed()
                    })
                    .min();
                best.unwrap_or(Duration::MAX).as_secs_f64() * 1e3
            });
            println!(
                "| {:.0} Mpx {}, {}, {place} | {:.0} ms | {:.0} ms |",
                (size.0 * size.1) as f64 / 1e6,
                sensor_name(sensor),
                field.name,
                times[0],
                times[1],
            );
        }
    }
}
