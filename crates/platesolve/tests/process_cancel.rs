// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Process-level tests for the native solver adapter.
//!
//! This test binary has no libtest harness: when the adapter starts it with solver
//! arguments it acts as a fake ASTAP-compatible solver or Skyshot. The fake records a
//! heartbeat file next to the input image and can start a grandchild that does the same, so
//! the tests can prove that cancellation and timeouts stop the whole process tree.

#![allow(
    clippy::zombie_processes,
    reason = "the fake solver's grandchild must outlive it until the tree is killed"
)]

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_platesolve::{
    Backend, CliSolver, ScaleRange, SolveError, SolveHint, SolveOptions, Solver, SolverChain,
};
use tokio_util::sync::CancellationToken;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|arg| arg.to_str()) {
        Some("-f") => fake_astap(&args),
        Some("solve") => fake_skyshot(&args),
        Some("--grandchild") => heartbeat(Path::new(&args[1]), "grandchild"),
        _ => run_tests(),
    }
}

fn fake_skyshot(args: &[OsString]) {
    let image = Path::new(&args[1]);
    let index = Path::new(value(args, "--index").expect("index directory"));
    let output = Path::new(value(args, "--wcs").expect("WCS path"));
    assert!(image.is_file() && index.is_dir() && !output.exists());
    // Compare resolved paths: on macOS the temp dir is reached through the `/var` symlink.
    let directory = std::env::current_dir()
        .and_then(|dir| dir.canonicalize())
        .expect("working directory");
    let parent = output
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .expect("WCS directory");
    assert!(parent.starts_with(&directory));
    for (flag, expected) in [("--min-fov", 0.0025), ("--max-fov", 0.005)] {
        let field: f64 = value(args, flag)
            .expect("field bound")
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((field - expected).abs() < 1e-10);
    }
    match image.file_stem().and_then(|stem| stem.to_str()) {
        Some("solve") => write_skyshot_solution(output),
        Some("no-match") => std::process::exit(1),
        _ => std::process::exit(2),
    }
}

fn write_skyshot_solution(output: &Path) {
    let mut header = String::new();
    for card in [
        "SIMPLE  =                    T",
        "BITPIX  =                    8",
        "NAXIS   =                    0",
        "CTYPE1  = 'RA---TAN'",
        "CTYPE2  = 'DEC--TAN'",
        "CRVAL1  =                 83.8",
        "CRVAL2  =                 -5.4",
        "CRPIX1  =                  5.5",
        "CRPIX2  =                  4.5",
        "CD1_1   =              -0.0003",
        "CD1_2   =               0.0000",
        "CD2_1   =               0.0000",
        "CD2_2   =               0.0003",
        "END",
    ] {
        write!(header, "{card:<80}").expect("format header card");
    }
    std::fs::write(output, format!("{header:<2880}")).expect("write Skyshot WCS");
}

fn value<'a>(args: &'a [OsString], key: &str) -> Option<&'a OsString> {
    args.windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| &pair[1])
}

fn fake_astap(args: &[OsString]) {
    let image = PathBuf::from(value(args, "-f").expect("image"));
    let base = PathBuf::from(value(args, "-o").expect("output"));
    let hinted = value(args, "-ra").is_some();
    let directory = image.parent().expect("image directory").to_owned();
    let stem = image
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let ini = base.with_extension("ini");
    match stem {
        "sleep" => {
            let exe = std::env::current_exe().expect("current exe");
            let _grandchild = std::process::Command::new(exe)
                .arg("--grandchild")
                .arg(&directory)
                .spawn()
                .expect("grandchild");
            heartbeat(&directory, "child");
        }
        "solve" => write_solution(&ini),
        "hinted-fail" if !hinted => write_solution(&ini),
        _ => {
            std::fs::write(&ini, "PLTSOLVD=F\nERROR=No solution found!\n").expect("write ini");
            std::process::exit(1);
        }
    }
}

fn write_solution(ini: &Path) {
    std::fs::write(
        ini,
        "PLTSOLVD=T\nCRVAL1=83.8\nCRVAL2=-5.4\nCRPIX1=5.5\nCRPIX2=4.5\nCD1_1=-0.0003\nCD1_2=0\nCD2_1=0\nCD2_2=0.0003\n",
    )
    .expect("write ini");
}

fn heartbeat(directory: &Path, role: &str) -> ! {
    let path = directory.join(format!("heartbeat-{role}.txt"));
    let mut beat = 0_u64;
    loop {
        beat += 1;
        let _ = std::fs::write(&path, beat.to_string());
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn fits(path: &Path) {
    let mut header = String::new();
    for card in [
        "SIMPLE  =                    T",
        "BITPIX  =                   16",
        "NAXIS   =                    2",
        "NAXIS1  =                   10",
        "NAXIS2  =                    8",
        "END",
    ] {
        let _ = write!(header, "{card:<80}");
    }
    let mut bytes = format!("{header:<2880}").into_bytes();
    bytes.resize(2880 * 2, 0);
    std::fs::write(path, bytes).expect("write FITS");
}

struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(root.path().join("scratch")).expect("scratch");
        std::fs::create_dir(root.path().join("images")).expect("images");
        Self { root }
    }

    fn image(&self, stem: &str) -> PathBuf {
        let path = self.root.path().join("images").join(format!("{stem}.fits"));
        fits(&path);
        path
    }

    fn solver(&self, limit: Duration) -> Arc<CliSolver> {
        let exe = std::env::current_exe().expect("current exe");
        Arc::new(
            CliSolver::new(
                Backend::Astap,
                std::path::absolute(exe).expect("absolute exe"),
                self.root.path().join("scratch"),
                limit,
            )
            .expect("solver"),
        )
    }

    fn beats(&self) -> [Option<String>; 2] {
        ["child", "grandchild"].map(|role| {
            std::fs::read_to_string(
                self.root
                    .path()
                    .join("images")
                    .join(format!("heartbeat-{role}.txt")),
            )
            .ok()
        })
    }

    async fn wait_for_beats(&self) {
        let start = Instant::now();
        while self.beats().iter().any(Option::is_none) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "fake solver never started"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn assert_stopped_and_clean(&self) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let before = self.beats();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(before, self.beats(), "a solver process is still running");
        let scratch = self.root.path().join("scratch");
        let start = Instant::now();
        while std::fs::read_dir(&scratch)
            .expect("scratch")
            .next()
            .is_some()
        {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "workspace was not removed"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn hint() -> SolveOptions {
    SolveOptions {
        hint: Some(SolveHint {
            center: Equatorial {
                ra: Angle::from_deg(83.0),
                dec: Angle::from_deg(-5.0),
                epoch: Epoch::J2000,
            },
            radius: Angle::from_deg(5.0),
        }),
        ..SolveOptions::default()
    }
}

async fn cancellation_kills_the_solver_tree_and_removes_the_workspace() {
    let fixture = Fixture::new();
    let solver = fixture.solver(Duration::from_secs(120));
    let image = fixture.image("sleep");
    let token = CancellationToken::new();
    let task = {
        let token = token.clone();
        tokio::spawn(async move { solver.solve(&image, &SolveOptions::default(), &token).await })
    };
    fixture.wait_for_beats().await;
    token.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("cancel is prompt")
        .expect("task");
    assert!(matches!(result, Err(SolveError::Cancelled)), "{result:?}");
    fixture.assert_stopped_and_clean().await;
}

async fn timeout_kills_the_solver_tree_and_reports_a_timeout() {
    let fixture = Fixture::new();
    let solver = fixture.solver(Duration::from_secs(3));
    let image = fixture.image("sleep");
    let token = CancellationToken::new();
    let result = solver.solve(&image, &SolveOptions::default(), &token).await;
    assert!(matches!(result, Err(SolveError::Timeout)), "{result:?}");
    fixture.assert_stopped_and_clean().await;
}

async fn results_and_failures_are_reported_per_provider() {
    let fixture = Fixture::new();
    let solver = fixture.solver(Duration::from_secs(30));
    let token = CancellationToken::new();
    let solved = solver
        .solve(&fixture.image("solve"), &SolveOptions::default(), &token)
        .await
        .expect("solution");
    assert_eq!(solved.backend, Backend::Astap);
    assert!((solved.geometry.center.ra.deg() - 83.8).abs() < 1e-6);

    let failed = solver
        .solve(&fixture.image("fail"), &SolveOptions::default(), &token)
        .await;
    match failed {
        Err(SolveError::NoSolution(message)) => assert!(message.contains("No solution")),
        other => panic!("unexpected {other:?}"),
    }

    // A hinted failure falls back to a blind attempt, which drops the hint.
    let chain = SolverChain::new(solver.clone(), Some(solver.clone()));
    let recovered = chain
        .solve(&fixture.image("hinted-fail"), &hint(), &token)
        .await
        .expect("blind fallback");
    assert_eq!(recovered.backend, Backend::Astap);

    let both = chain.solve(&fixture.image("fail"), &hint(), &token).await;
    let error = both.expect_err("both attempts fail");
    assert!(matches!(error, SolveError::Fallback { .. }));
    let message = error.to_string();
    assert!(
        message.contains("ASTAP: plate solver found no match"),
        "{message}"
    );
    assert!(matches!(error.root(), SolveError::NoSolution(_)));

    // Without a hint, the same provider is not retried as its own blind fallback.
    let unhinted = chain
        .solve(&fixture.image("fail"), &SolveOptions::default(), &token)
        .await
        .expect_err("no retry");
    assert!(matches!(
        unhinted,
        SolveError::Provider {
            backend: Backend::Astap,
            ..
        }
    ));
    // Workspaces are removed on a blocking thread after each attempt returns.
    let scratch = fixture.root.path().join("scratch");
    let start = Instant::now();
    while std::fs::read_dir(&scratch)
        .expect("scratch")
        .next()
        .is_some()
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "workspace was not removed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn arcsec_and_skyshot_read_private_solutions_without_changing_the_image() {
    let fixture = Fixture::new();
    let executable = std::env::current_exe().expect("current exe");
    let scratch = fixture.root.path().join("scratch");
    let index = fixture.root.path().join("Skyshot index with spaces");
    std::fs::create_dir(&index).expect("index");
    let limit = Duration::from_secs(30);
    let arcsec =
        CliSolver::new_arcsec(executable.clone(), None, scratch.clone(), limit).expect("arcsec");
    let skyshot = CliSolver::new_skyshot(executable, index, scratch, limit).expect("Skyshot");
    let image = fixture.image("solve");
    let original = std::fs::read(&image).expect("original FITS");
    let options = SolveOptions {
        scale: Some(ScaleRange {
            minimum_arcsec: 0.9,
            maximum_arcsec: 1.8,
        }),
        ..SolveOptions::default()
    };
    let token = CancellationToken::new();
    for (backend, solver) in [(Backend::Arcsec, &arcsec), (Backend::Skyshot, &skyshot)] {
        let solution = solver
            .solve(&image, &options, &token)
            .await
            .expect("solution");
        assert_eq!(solution.backend, backend);
        assert!(solution.wcs.is_some());
        assert!((solution.geometry.center.ra.deg() - 83.8).abs() < 1e-6);
        assert!((solution.geometry.center.dec.deg() + 5.4).abs() < 1e-6);
        assert_eq!(std::fs::read(&image).expect("unchanged FITS"), original);
    }
    let no_match = skyshot
        .solve(&fixture.image("no-match"), &options, &token)
        .await;
    assert!(matches!(no_match, Err(SolveError::NoSolution(_))));
    let bad_input = skyshot
        .solve(&fixture.image("bad-input"), &options, &token)
        .await;
    assert!(matches!(bad_input, Err(SolveError::Process(status)) if status.code() == Some(2)));
    assert_eq!(
        std::fs::read_dir(image.parent().expect("image path"))
            .expect("image directory")
            .count(),
        3
    );
}

type Test = fn() -> futures::future::BoxFuture<'static, ()>;

fn run_tests() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let tests: [(&str, Test); 4] = [
        (
            "cancellation_kills_the_solver_tree_and_removes_the_workspace",
            || Box::pin(cancellation_kills_the_solver_tree_and_removes_the_workspace()),
        ),
        (
            "timeout_kills_the_solver_tree_and_reports_a_timeout",
            || Box::pin(timeout_kills_the_solver_tree_and_reports_a_timeout()),
        ),
        ("results_and_failures_are_reported_per_provider", || {
            Box::pin(results_and_failures_are_reported_per_provider())
        }),
        (
            "arcsec_and_skyshot_read_private_solutions_without_changing_the_image",
            || Box::pin(arcsec_and_skyshot_read_private_solutions_without_changing_the_image()),
        ),
    ];
    let filter: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    for (name, test) in tests {
        if !filter.is_empty() && !filter.iter().any(|pattern| name.contains(pattern.as_str())) {
            continue;
        }
        runtime.block_on(test());
        println!("test {name} ... ok");
    }
}
