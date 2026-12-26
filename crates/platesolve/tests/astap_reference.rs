// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Milestone acceptance: native ASTAP solves the 20-frame `testdata/solve` reference set.
//!
//! Each frame is rendered at test time from Gaia DR3 stars and an exact TAN WCS (see
//! `testdata/solve/README.md`), written as a 16-bit FITS file and solved through
//! [`CliSolver`]. The test is ignored by default because it needs an ASTAP installation with
//! a star database. Set `FERROSKY_ASTAP` to the `astap_cli` executable, or install ASTAP in
//! its default location, then run:
//!
//! ```sh
//! cargo test -p ferrosky-platesolve --test astap_reference -- --ignored --nocapture
//! ```

#![allow(clippy::too_many_lines, reason = "one sequential acceptance report")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_platesolve::{Backend, CliSolver, Solver};
use tokio_util::sync::CancellationToken;

#[path = "common/solve_fields.rs"]
mod solve_fields;

use solve_fields::{fields, separation_arcsec};

const MAX_CENTER_ARCSEC: f64 = 2.0;
const MAX_ANGLE_DEG: f64 = 0.05;

fn astap() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FERROSKY_ASTAP") {
        return Some(PathBuf::from(path));
    }
    [
        r"C:\Program Files\astap\astap_cli.exe",
        r"C:\Program Files\astap\astap.exe",
        "/opt/astap/astap_cli",
        "/usr/bin/astap_cli",
        "/usr/local/bin/astap_cli",
        "/Applications/ASTAP.app/Contents/MacOS/astap",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

#[test]
fn reference_set_is_complete_and_rendered_inside_the_frame() {
    let fields = fields();
    assert_eq!(fields.len(), 20);
    for field in &fields {
        let inside = field
            .stars
            .iter()
            .filter_map(|&[ra, dec, _]| field.pixel(ra, dec))
            .filter(|[x, y]| {
                (0.5..=f64::from(field.width) + 0.5).contains(x)
                    && (0.5..=f64::from(field.height) + 0.5).contains(y)
            })
            .count();
        assert!(
            inside >= 60,
            "{}: only {inside} stars in the frame",
            field.name
        );
        let truth = field.truth();
        let center = Equatorial {
            ra: Angle::from_deg(field.crval[0]),
            dec: Angle::from_deg(field.crval[1]),
            epoch: Epoch::J2000,
        };
        assert!(separation_arcsec(truth.center, center) < 1e-6);
        assert!((truth.scale_arcsec_per_px[0] - field.scale).abs() < 1e-9);
    }
}

#[test]
#[ignore = "needs a native ASTAP installation and star database"]
fn astap_solves_the_reference_set_within_tolerance() {
    let Some(executable) = astap() else {
        eprintln!("ASTAP not found; set FERROSKY_ASTAP");
        return;
    };
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let work = tempfile::tempdir().expect("tempdir");
    let scratch = work.path().join("scratch");
    std::fs::create_dir(&scratch).expect("scratch");
    let solver = CliSolver::new(
        Backend::Astap,
        std::path::absolute(executable).expect("absolute"),
        std::path::absolute(&scratch).expect("absolute"),
        Duration::from_secs(120),
    )
    .expect("solver");
    let mut report = Vec::new();
    let mut failures = Vec::new();
    for (index, field) in fields().iter().enumerate() {
        let image = std::path::absolute(work.path().join(format!(
            "{:02}-{}.fits",
            index + 1,
            field.name
        )))
        .expect("absolute");
        field.render(&image);
        let truth = field.truth();
        let options = field.hinted_options();
        let started = Instant::now();
        let result = runtime.block_on(solver.solve(&image, &options, &CancellationToken::new()));
        let elapsed = started.elapsed().as_secs_f64();
        match result {
            Ok(solution) => {
                let geometry = solution.geometry;
                let center = separation_arcsec(geometry.center, truth.center);
                let angle = (geometry.position_angle - truth.position_angle)
                    .wrap_pm180()
                    .deg()
                    .abs();
                let scale = geometry.scale_arcsec_per_px[0] / truth.scale_arcsec_per_px[0] - 1.0;
                println!(
                    "{:>2} {:<14} center {center:6.3}\"  PA {angle:7.4} deg  scale {:+.2e}  parity {:?}/{:?}  {elapsed:5.1}s",
                    index + 1,
                    field.name,
                    scale,
                    geometry.parity,
                    truth.parity,
                );
                if center > MAX_CENTER_ARCSEC
                    || angle > MAX_ANGLE_DEG
                    || geometry.parity != truth.parity
                {
                    failures.push(format!("{}: {center:.3}\" {angle:.4} deg", field.name));
                }
                report.push((center, angle));
            }
            Err(error) => {
                println!("{:>2} {:<14} FAILED {error}", index + 1, field.name);
                failures.push(format!("{}: {error}", field.name));
            }
        }
        // Set FERROSKY_SOLVE_KEEP to a directory to keep the rendered frames for inspection.
        if let Some(keep) = std::env::var_os("FERROSKY_SOLVE_KEEP") {
            let _ = std::fs::copy(
                &image,
                Path::new(&keep).join(image.file_name().expect("name")),
            );
        }
        let _ = std::fs::remove_file(&image);
    }
    let mut centers: Vec<f64> = report.iter().map(|(center, _)| *center).collect();
    let mut angles: Vec<f64> = report.iter().map(|(_, angle)| *angle).collect();
    centers.sort_by(f64::total_cmp);
    angles.sort_by(f64::total_cmp);
    if !centers.is_empty() {
        println!(
            "solved {}/20; center max {:.3}\" median {:.3}\"; PA max {:.4} deg median {:.4} deg",
            centers.len(),
            centers[centers.len() - 1],
            centers[centers.len() / 2],
            angles[angles.len() - 1],
            angles[angles.len() / 2],
        );
    }
    assert!(failures.is_empty(), "failed fields: {failures:#?}");
    let started = Instant::now();
    while std::fs::read_dir(&scratch)
        .expect("scratch")
        .next()
        .is_some()
    {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "solver workspaces were left behind"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
