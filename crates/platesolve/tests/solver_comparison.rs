// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in, end-to-end comparison of installed native plate solvers.
//!
//! Set the executable paths `FERROSKY_ASTAP`, `FERROSKY_ARCSEC` and/or
//! `FERROSKY_SKYSHOT`. Set `FERROSKY_SKYSHOT_INDEX` when running Skyshot.
//! `FERROSKY_ARCSEC_CATALOG` optionally selects an Arcsec star database directory.
//!
//! ```sh
//! cargo test --release --offline -p ferrosky-platesolve --test solver_comparison \
//!   compare_local_plate_solvers -- --ignored --exact --nocapture
//! ```
//!
//! Configuration:
//!
//! - `FERROSKY_SOLVER_BENCH_OUTPUT`: optional JSON report file; its parent must exist.
//! - `FERROSKY_SOLVER_BENCH_WARMUP`: untimed attempts per solver and mode, default 1.
//! - `FERROSKY_SOLVER_BENCH_REPEATS`: timed passes over all 20 fields, default 3.
//! - `FERROSKY_SOLVER_BENCH_TIMEOUT_SECS`: timeout per native invocation, default 120.
//! - `FERROSKY_SOLVER_BENCH_BLIND=1`: also run a separate mode with no pointing or scale.
//! - `FERROSKY_SOLVER_BENCH_INPUT`: optional directory of previously rendered corpus FITS.
//! - `FERROSKY_SOLVER_BENCH_MACHINE`: optional hardware/OS description for the report.
//! - `FERROSKY_SOLVER_BENCH_INSTALLATIONS`: optional solver/index version descriptions.
//!
//! To reproduce the exact FITS bytes across hosts, set `FERROSKY_SOLVE_KEEP` to an output
//! directory, run the ignored `export_solver_comparison_inputs` test once, and use that
//! directory on each host with `FERROSKY_SOLVER_BENCH_INPUT`.

use std::env;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrosky_platesolve::{Backend, CliSolver, Geometry, SolveError, SolveOptions, Solver};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

#[path = "common/solve_fields.rs"]
mod solve_fields;

use solve_fields::{Field, fields, separation_arcsec};

const FIELD_COUNT: usize = 20;
const MAX_CENTER_ARCSEC: f64 = 2.0;
const MAX_ANGLE_DEG: f64 = 0.05;

fn path(variable: &str) -> Option<PathBuf> {
    env::var_os(variable).map(|value| std::path::absolute(value).expect(variable))
}

fn number(variable: &str, default: usize) -> usize {
    match env::var(variable) {
        Ok(value) => value.parse().expect(variable),
        Err(env::VarError::NotPresent) => default,
        Err(error) => panic!("{variable}: {error}"),
    }
}

struct NativeSolver {
    name: &'static str,
    backend: Backend,
    executable: PathBuf,
    catalog: Option<PathBuf>,
    solver: CliSolver,
}

impl NativeSolver {
    fn configured(scratch: &Path, timeout: Duration) -> Vec<Self> {
        [
            (Backend::Astap, "FERROSKY_ASTAP", None),
            (
                Backend::Arcsec,
                "FERROSKY_ARCSEC",
                Some("FERROSKY_ARCSEC_CATALOG"),
            ),
            (
                Backend::Skyshot,
                "FERROSKY_SKYSHOT",
                Some("FERROSKY_SKYSHOT_INDEX"),
            ),
        ]
        .into_iter()
        .filter_map(|(backend, variable, catalog_variable)| {
            let executable = path(variable)?;
            assert!(executable.is_file(), "{variable}: {}", executable.display());
            let catalog = catalog_variable.and_then(path);
            if let Some(directory) = &catalog {
                assert!(
                    directory.exists(),
                    "missing catalogue/index: {}",
                    directory.display()
                );
            }
            let solver = match backend {
                Backend::Arcsec => CliSolver::new_arcsec(
                    executable.clone(),
                    catalog.clone(),
                    scratch.to_owned(),
                    timeout,
                ),
                Backend::Skyshot => CliSolver::new_skyshot(
                    executable.clone(),
                    catalog.clone().expect("set FERROSKY_SKYSHOT_INDEX"),
                    scratch.to_owned(),
                    timeout,
                ),
                _ => CliSolver::new(backend, executable.clone(), scratch.to_owned(), timeout),
            }
            .expect(variable);
            Some(Self {
                name: backend.name(),
                backend,
                executable,
                catalog,
                solver,
            })
        })
        .collect()
    }
}

struct Input {
    file: PathBuf,
    name: String,
    fingerprint: String,
    truth: Geometry,
    hinted: SolveOptions,
}

fn corpus_path(root: &Path, index: usize, field: &Field) -> PathBuf {
    root.join(format!("{:02}-{}.fits", index + 1, field.name))
}

fn render_corpus(root: &Path) {
    std::fs::create_dir_all(root).expect("create FITS corpus directory");
    let fields = fields();
    assert_eq!(fields.len(), FIELD_COUNT);
    for (index, field) in fields.iter().enumerate() {
        field.render(&corpus_path(root, index, field));
    }
}

impl Input {
    fn corpus(root: &Path) -> Vec<Self> {
        let fields = fields();
        assert_eq!(fields.len(), FIELD_COUNT);
        fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let file = corpus_path(root, index, field);
                let bytes = std::fs::read(&file)
                    .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
                let fingerprint = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                    (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
                });
                Self {
                    file,
                    name: field.name.clone(),
                    fingerprint: format!("{fingerprint:016x}"),
                    truth: field.truth(),
                    hinted: field.hinted_options(),
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Hinted,
    Blind,
}

#[derive(Serialize)]
struct GeometryError {
    center_arcsec: f64,
    position_angle_deg: f64,
    scale_pct: [f64; 2],
    parity_matches: bool,
}

impl GeometryError {
    fn compare(geometry: &Geometry, truth: &Geometry) -> Self {
        Self {
            center_arcsec: separation_arcsec(geometry.center, truth.center),
            position_angle_deg: (geometry.position_angle - truth.position_angle)
                .wrap_pm180()
                .deg()
                .abs(),
            scale_pct: std::array::from_fn(|axis| {
                100.0 * (geometry.scale_arcsec_per_px[axis] / truth.scale_arcsec_per_px[axis] - 1.0)
            }),
            parity_matches: geometry.parity == truth.parity,
        }
    }

    fn within_reference_tolerance(&self) -> bool {
        self.center_arcsec <= MAX_CENTER_ARCSEC
            && self.position_angle_deg <= MAX_ANGLE_DEG
            && self.parity_matches
    }
}

#[derive(Serialize)]
struct Attempt<'a> {
    solver: &'static str,
    mode: Mode,
    field: &'a str,
    pass: usize,
    warmup: bool,
    elapsed_ms: f64,
    outcome: Outcome,
    geometry_error: Option<GeometryError>,
    error: Option<String>,
    timed_out: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    WithinTolerance,
    FalseSolution,
    Failed,
}

fn measure<'a>(
    runtime: &tokio::runtime::Runtime,
    solver: &NativeSolver,
    mode: Mode,
    input: &'a Input,
    pass: usize,
    warmup: bool,
) -> Attempt<'a> {
    let blind_options = SolveOptions::default();
    let options = match mode {
        Mode::Hinted => &input.hinted,
        Mode::Blind => &blind_options,
    };
    let cancellation = CancellationToken::new();
    let start = Instant::now();
    let result = runtime.block_on(solver.solver.solve(&input.file, options, &cancellation));
    let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
    let timed_out = result
        .as_ref()
        .is_err_and(|error| matches!(error.root(), SolveError::Timeout));
    let (geometry_error, error) = match result {
        Ok(solution) => (
            Some(GeometryError::compare(&solution.geometry, &input.truth)),
            None,
        ),
        Err(error) => (None, Some(error.to_string())),
    };
    let outcome = match &geometry_error {
        Some(error) if error.within_reference_tolerance() => Outcome::WithinTolerance,
        Some(_) => Outcome::FalseSolution,
        None => Outcome::Failed,
    };
    Attempt {
        solver: solver.name,
        mode,
        field: &input.name,
        pass,
        warmup,
        elapsed_ms,
        outcome,
        geometry_error,
        error,
        timed_out,
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct Distribution {
    median: f64,
    p95: f64,
    max: f64,
}

impl Distribution {
    /// Median averages the middle pair for even n; p95 uses the nearest rank.
    fn from(values: impl IntoIterator<Item = f64>) -> Option<Self> {
        let mut values: Vec<_> = values.into_iter().collect();
        values.sort_unstable_by(f64::total_cmp);
        let n = values.len();
        Some(Self {
            max: *values.last()?,
            median: values[(n - 1) / 2].midpoint(values[n / 2]),
            p95: values[(95 * n).div_ceil(100) - 1],
        })
    }
}

#[derive(Serialize)]
struct Summary {
    solver: &'static str,
    mode: Mode,
    attempts: usize,
    solved: usize,
    within_reference_tolerance: usize,
    false_solutions: usize,
    failures: usize,
    timeouts: usize,
    parity_mismatches: usize,
    elapsed_all_ms: Option<Distribution>,
    elapsed_solved_ms: Option<Distribution>,
    elapsed_correct_ms: Option<Distribution>,
    center_arcsec: Option<Distribution>,
    position_angle_deg: Option<Distribution>,
    max_axis_absolute_scale_pct: Option<Distribution>,
}

impl Summary {
    fn new(solver: &'static str, mode: Mode, attempts: &[Attempt<'_>]) -> Self {
        let timed = attempts
            .iter()
            .filter(|attempt| attempt.mode == mode && attempt.solver == solver && !attempt.warmup);
        let solved = timed
            .clone()
            .filter(|attempt| attempt.geometry_error.is_some());
        let correct = timed
            .clone()
            .filter(|attempt| attempt.outcome == Outcome::WithinTolerance);
        let geometry = solved
            .clone()
            .filter_map(|attempt| attempt.geometry_error.as_ref());
        Self {
            solver,
            mode,
            attempts: timed.clone().count(),
            solved: solved.clone().count(),
            within_reference_tolerance: correct.clone().count(),
            false_solutions: timed
                .clone()
                .filter(|attempt| attempt.outcome == Outcome::FalseSolution)
                .count(),
            failures: timed
                .clone()
                .filter(|attempt| attempt.outcome == Outcome::Failed)
                .count(),
            timeouts: timed.clone().filter(|attempt| attempt.timed_out).count(),
            parity_mismatches: geometry
                .clone()
                .filter(|error| !error.parity_matches)
                .count(),
            elapsed_all_ms: Distribution::from(timed.map(|attempt| attempt.elapsed_ms)),
            elapsed_solved_ms: Distribution::from(solved.map(|attempt| attempt.elapsed_ms)),
            elapsed_correct_ms: Distribution::from(correct.map(|attempt| attempt.elapsed_ms)),
            center_arcsec: Distribution::from(geometry.clone().map(|error| error.center_arcsec)),
            position_angle_deg: Distribution::from(
                geometry.clone().map(|error| error.position_angle_deg),
            ),
            max_axis_absolute_scale_pct: Distribution::from(
                geometry.map(|error| error.scale_pct[0].abs().max(error.scale_pct[1].abs())),
            ),
        }
    }

    fn print(&self) {
        let latency = self.elapsed_all_ms.as_ref().map_or_else(
            || "n/a".to_owned(),
            |stats| format!("{:.1} / {:.1} ms", stats.median, stats.p95),
        );
        println!(
            "{} {:?}: {}/{} correct, {} false solutions, {} failed ({} timed out), median/p95 {}",
            self.solver,
            self.mode,
            self.within_reference_tolerance,
            self.attempts,
            self.false_solutions,
            self.failures,
            self.timeouts,
            latency,
        );
    }
}

fn run_mode<'a>(
    runtime: &tokio::runtime::Runtime,
    solvers: &[NativeSolver],
    mode: Mode,
    inputs: &'a [Input],
    warmup: usize,
    repeats: usize,
) -> Vec<Attempt<'a>> {
    let mut measurements = Vec::new();
    for pass in 0..warmup {
        for solver in solvers {
            measurements.push(measure(
                runtime,
                solver,
                mode,
                &inputs[pass % inputs.len()],
                pass + 1,
                true,
            ));
        }
    }
    for pass in 0..repeats {
        for (index, input) in inputs.iter().enumerate() {
            // Rotate the sequential invocation order across fields and passes.
            for offset in 0..solvers.len() {
                let solver = &solvers[(offset + pass + index) % solvers.len()];
                let attempt = measure(runtime, solver, mode, input, pass + 1, false);
                if let Some(error) = &attempt.error {
                    println!(
                        "{} {mode:?} {} pass {}: {error}",
                        solver.name,
                        input.name,
                        pass + 1
                    );
                } else if attempt.outcome == Outcome::FalseSolution
                    && let Some(error) = &attempt.geometry_error
                {
                    println!(
                        "{} {mode:?} {} pass {}: outside tolerance ({:.3} arcsec, {:.3} deg, parity match {})",
                        solver.name,
                        input.name,
                        pass + 1,
                        error.center_arcsec,
                        error.position_angle_deg,
                        error.parity_matches,
                    );
                }
                measurements.push(attempt);
            }
        }
    }
    measurements
}

#[test]
#[ignore = "renders the cross-host comparison corpus on request"]
fn export_solver_comparison_inputs() {
    render_corpus(&path("FERROSKY_SOLVE_KEEP").expect("set FERROSKY_SOLVE_KEEP"));
}

#[test]
#[ignore = "requires installed native solvers and their catalogues"]
fn compare_local_plate_solvers() {
    let work = tempfile::tempdir().expect("benchmark workspace");
    let scratch = work.path().join("scratch");
    std::fs::create_dir(&scratch).expect("benchmark scratch");
    let timeout_seconds = number("FERROSKY_SOLVER_BENCH_TIMEOUT_SECS", 120);
    let solvers = NativeSolver::configured(&scratch, Duration::from_secs(timeout_seconds as u64));
    assert!(
        !solvers.is_empty(),
        "configure FERROSKY_ASTAP, FERROSKY_ARCSEC and/or FERROSKY_SKYSHOT"
    );

    let corpus = path("FERROSKY_SOLVER_BENCH_INPUT").unwrap_or_else(|| {
        let generated = work.path().join("fits");
        render_corpus(&generated);
        generated
    });
    let inputs = Input::corpus(&corpus);
    let warmup = number("FERROSKY_SOLVER_BENCH_WARMUP", 1);
    let repeats = number("FERROSKY_SOLVER_BENCH_REPEATS", 3);
    assert!(
        repeats > 0,
        "FERROSKY_SOLVER_BENCH_REPEATS must be positive"
    );
    let runtime = tokio::runtime::Runtime::new().expect("benchmark runtime");
    let modes = if env::var("FERROSKY_SOLVER_BENCH_BLIND").as_deref() == Ok("1") {
        &[Mode::Hinted, Mode::Blind][..]
    } else {
        &[Mode::Hinted][..]
    };
    let mut attempts = Vec::new();
    let mut summaries = Vec::new();
    for &mode in modes {
        let measurements = run_mode(&runtime, &solvers, mode, &inputs, warmup, repeats);
        for solver in &solvers {
            let summary = Summary::new(solver.name, mode, &measurements);
            summary.print();
            summaries.push(summary);
        }
        attempts.extend(measurements);
    }

    if let Some(output) = path("FERROSKY_SOLVER_BENCH_OUTPUT") {
        let report = serde_json::json!({
            "schema_version": 1,
            "os": env::consts::OS,
            "arch": env::consts::ARCH,
            "machine": env::var("FERROSKY_SOLVER_BENCH_MACHINE").ok(),
            "installations": env::var("FERROSKY_SOLVER_BENCH_INSTALLATIONS").ok(),
            "debug_assertions": cfg!(debug_assertions),
            "warmup_per_solver_and_mode": warmup,
            "timed_passes_per_mode": repeats,
            "timeout_seconds": timeout_seconds,
            "solvers": solvers.iter().map(|solver| serde_json::json!({
                "name": solver.name,
                "executable": solver.executable.display().to_string(),
                "catalog_or_index": solver.catalog.as_ref().map(|path| path.display().to_string()),
                "hinted_position_supported": solver.backend != Backend::Skyshot,
            })).collect::<Vec<_>>(),
            "fields": inputs.iter().map(|input| serde_json::json!({
                "name": input.name,
                "fits_fnv1a64": input.fingerprint,
                "truth_scale_arcsec_per_px": input.truth.scale_arcsec_per_px,
                "hinted": {
                    "pointing": input.hinted.hint.map(|hint| serde_json::json!({
                        "ra_j2000_deg": hint.center.ra.deg(),
                        "dec_j2000_deg": hint.center.dec.deg(),
                        "radius_deg": hint.radius.deg(),
                    })),
                    "field_height_deg": input.hinted.field_height.map(ferrosky_core::units::Angle::deg),
                    "scale_arcsec_per_px": input.hinted.scale.map(|scale| [scale.minimum_arcsec, scale.maximum_arcsec]),
                },
            })).collect::<Vec<_>>(),
            "reference_tolerance": {
                "center_arcsec": MAX_CENTER_ARCSEC,
                "position_angle_deg": MAX_ANGLE_DEG,
                "parity_matches": true,
            },
            "summaries": summaries,
            "attempts": attempts,
        });
        let file = std::fs::File::create(&output).expect("create JSON report file");
        serde_json::to_writer_pretty(file, &report).expect("write JSON report");
        println!("Report: {}", output.display());
    }
}

#[test]
fn timing_percentiles_use_midpoint_median_and_nearest_rank_p95() {
    assert_eq!(Distribution::from([]), None);
    assert_eq!(
        Distribution::from((1..=20).rev().map(f64::from)),
        Some(Distribution {
            median: 10.5,
            p95: 19.0,
            max: 20.0
        }),
    );
}

#[test]
fn summary_excludes_warmup_and_keeps_failures_in_attempt_latency() {
    let attempts = [
        (Outcome::Failed, true, 999.0),
        (Outcome::WithinTolerance, false, 10.0),
        (Outcome::FalseSolution, false, 20.0),
        (Outcome::Failed, false, 100.0),
    ]
    .map(|(outcome, warmup, elapsed_ms)| Attempt {
        solver: "fixture",
        mode: Mode::Hinted,
        field: "reference field",
        pass: 1,
        warmup,
        elapsed_ms,
        outcome,
        geometry_error: (outcome != Outcome::Failed).then_some(GeometryError {
            center_arcsec: if outcome == Outcome::WithinTolerance {
                1.0
            } else {
                100.0
            },
            position_angle_deg: 0.01,
            scale_pct: [0.0, 0.0],
            parity_matches: true,
        }),
        error: (outcome == Outcome::Failed).then(|| "timeout".to_owned()),
        timed_out: outcome == Outcome::Failed,
    });
    let summary = Summary::new("fixture", Mode::Hinted, &attempts);
    assert_eq!(summary.attempts, 3);
    assert_eq!(summary.within_reference_tolerance, 1);
    assert_eq!(summary.false_solutions, 1);
    assert_eq!(summary.failures, 1);
    assert_eq!(summary.timeouts, 1);
    assert_eq!(
        summary.elapsed_all_ms.expect("all attempts").p95.to_bits(),
        100.0_f64.to_bits()
    );
    assert_eq!(
        summary
            .elapsed_solved_ms
            .expect("returned solutions")
            .p95
            .to_bits(),
        20.0_f64.to_bits()
    );
    assert_eq!(
        summary
            .elapsed_correct_ms
            .expect("correct solutions")
            .p95
            .to_bits(),
        10.0_f64.to_bits()
    );
    assert_eq!(Summary::new("fixture", Mode::Blind, &attempts).attempts, 0);
}
