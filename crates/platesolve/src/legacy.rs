// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.PlateSolving/Solvers/Platesolve2Solver.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.PlateSolving/Solvers/Platesolve3Solver.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.PlateSolving/Solvers/AllSkyPlateSolver.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Profile/PlateSolveSettings.cs

//! Windows solver command formats and bounded result files.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;

use crate::{Backend, Geometry, Optics, Parity, SolveError, SolveOptions, WcsError};

const PLATESOLVE_IMAGE: &str = "plate.fits";
const MAX_RESULT_BYTES: u64 = 64 * 1024;
const PS2_SEARCH_REGIONS: u32 = 5000;

pub(crate) fn stage_image(backend: Backend) -> Option<&'static str> {
    matches!(backend, Backend::PlateSolve2 | Backend::PlateSolve3).then_some(PLATESOLVE_IMAGE)
}

pub(crate) fn command(
    backend: Backend,
    image: &Path,
    workspace: &Path,
    options: &SolveOptions,
) -> Result<(Vec<OsString>, PathBuf), SolveError> {
    match backend {
        Backend::PlateSolve2 | Backend::PlateSolve3 => platesolve(backend, workspace, options),
        Backend::Asps => asps(image, workspace, options),
        _ => Err(SolveError::InvalidRequest("not a legacy solver backend")),
    }
}

fn platesolve(
    backend: Backend,
    workspace: &Path,
    options: &SolveOptions,
) -> Result<(Vec<OsString>, PathBuf), SolveError> {
    let pointing = options.hint.map(|hint| hint.center);
    let [width, height] =
        [options.field_width, options.field_height].map(|field| field.map(Angle::rad));
    let (Some(width), Some(height)) = (width, height) else {
        return Err(SolveError::Requires(
            "both estimated image field dimensions for PlateSolve",
        ));
    };
    if backend == Backend::PlateSolve2 {
        let center = pointing.ok_or(SolveError::Requires("J2000 pointing for PlateSolve2"))?;
        // One positional comma-delimited argument. The working directory holds a fixed
        // safe filename so commas in the source path cannot change the argument structure.
        let command = format!(
            "{},{},{width},{height},{PS2_SEARCH_REGIONS},{PLATESOLVE_IMAGE},0",
            center.ra.wrap_0_360().rad(),
            center.dec.rad()
        );
        return Ok((vec![command.into()], workspace.join("plate.apm")));
    }
    let (ra, dec) = pointing.map_or((0.0, 0.0), |center| {
        (center.ra.wrap_0_360().rad(), center.dec.rad())
    });
    let mut arguments = vec![workspace.join(PLATESOLVE_IMAGE).into_os_string()];
    arguments.extend([ra, dec, width, height].map(|value| value.to_string().into()));
    Ok((arguments, workspace.join("plate_PS3.txt")))
}

fn asps(
    image: &Path,
    workspace: &Path,
    options: &SolveOptions,
) -> Result<(Vec<OsString>, PathBuf), SolveError> {
    let Optics {
        focal_length_mm,
        pixel_size_um,
    } = options.optics.ok_or(SolveError::Requires(
        "effective focal length and pixel size for All Sky Plate Solver",
    ))?;
    let result = workspace.join("solution.txt");
    let path_argument = |path: &Path| {
        path.to_str()
            .map(|path| OsString::from(path.replace('\\', "/")))
            .ok_or(SolveError::InvalidRequest(
                "All Sky Plate Solver requires a Unicode path",
            ))
    };
    let (ra, dec, radius) = options.hint.map_or((0.0, 0.0, 180.0), |hint| {
        (
            hint.center.ra.wrap_0_360().deg(),
            hint.center.dec.deg(),
            hint.radius.deg(),
        )
    });
    let mut arguments = vec![
        "/solvefile".into(),
        path_argument(image)?,
        path_argument(&result)?,
    ];
    arguments.extend(
        [focal_length_mm, pixel_size_um, ra, dec, radius].map(|value| format!("{value:.6}").into()),
    );
    Ok((arguments, result))
}

pub(crate) fn read_result(backend: Backend, input: impl Read) -> Result<Geometry, SolveError> {
    let mut contents = String::new();
    input
        .take(MAX_RESULT_BYTES + 1)
        .read_to_string(&mut contents)
        .map_err(WcsError::Read)?;
    if contents.len() as u64 > MAX_RESULT_BYTES {
        return Err(WcsError::Invalid("legacy solver result size").into());
    }
    let mut rows = contents
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim);
    let first = rows
        .next()
        .ok_or(WcsError::Invalid("legacy solver result"))?;
    match backend {
        Backend::PlateSolve2 => parse_ps2(first, rows.next()),
        Backend::PlateSolve3 => {
            if !first.eq_ignore_ascii_case("true") {
                return Err(no_solution("PlateSolve3"));
            }
            let coordinates = rows
                .next()
                .and_then(pair)
                .ok_or(WcsError::Invalid("PS3 coordinates"))?;
            let [pixels_per_radian, rotation] = rows
                .next()
                .and_then(pair)
                .ok_or(WcsError::Invalid("PS3 field geometry"))?;
            summary(
                coordinates.map(f64::to_degrees),
                1.0_f64.to_degrees() * 3600.0 / pixels_per_radian,
                rotation,
                Parity::Unknown,
            )
        }
        Backend::Asps => {
            if first != "OK" {
                return Err(no_solution("All Sky Plate Solver"));
            }
            let mut values = [0.0; 7];
            for value in &mut values {
                *value = rows
                    .next()
                    .and_then(number)
                    .ok_or(WcsError::Invalid("All Sky Plate Solver field geometry"))?;
            }
            summary(
                [values[0], values[1]],
                values[4],
                values[5] - 180.0,
                Parity::Unknown,
            )
        }
        _ => Err(SolveError::InvalidRequest("not a legacy solver backend")),
    }
}

fn pair(line: &str) -> Option<[f64; 2]> {
    let mut fields = line.split(',');
    Some([number(fields.next()?)?, number(fields.next()?)?])
}

fn number(field: &str) -> Option<f64> {
    field
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn parse_ps2(first: &str, second: Option<&str>) -> Result<Geometry, SolveError> {
    let coordinates: Vec<_> = first.split(',').collect();
    let values: Vec<_> = second.unwrap_or_default().split(',').collect();
    let invalid = WcsError::Invalid("PS2 field geometry");
    let decimal_comma = |integral: &str, fractional: &str| {
        number(&format!("{}.{}", integral.trim(), fractional.trim()))
    };
    let (ra, dec, status) = match coordinates.as_slice() {
        [ra, ra_fraction, dec, dec_fraction, status] => (
            decimal_comma(ra, ra_fraction),
            decimal_comma(dec, dec_fraction),
            *status,
        ),
        [ra, dec, status] => (number(ra), number(dec), *status),
        _ => return Err(invalid.into()),
    };
    if status.trim() != "1" {
        return Err(no_solution("PlateSolve2"));
    }
    let (scale, rotation, flip) = match values.as_slice() {
        [
            scale,
            scale_fraction,
            rotation,
            rotation_fraction,
            flip,
            flip_fraction,
            ..,
        ] => (
            decimal_comma(scale, scale_fraction),
            decimal_comma(rotation, rotation_fraction),
            decimal_comma(flip, flip_fraction),
        ),
        [scale, rotation, flip, ..] => (number(scale), number(rotation), number(flip)),
        _ => return Err(invalid.into()),
    };
    let (Some(ra), Some(dec), Some(scale), Some(rotation), Some(flip)) =
        (ra, dec, scale, rotation, flip)
    else {
        return Err(invalid.into());
    };
    let flipped = flip >= 0.0;
    let parity = if flipped {
        Parity::Negative
    } else {
        Parity::Positive
    };
    let angle = if flipped { 180.0 - rotation } else { -rotation };
    summary([ra.to_degrees(), dec.to_degrees()], scale, angle, parity)
}

fn no_solution(solver: &str) -> SolveError {
    SolveError::NoSolution(format!("{solver} reported no solution"))
}

fn summary(
    [ra_deg, dec_deg]: [f64; 2],
    scale_arcsec: f64,
    rotation: f64,
    parity: Parity,
) -> Result<Geometry, SolveError> {
    if !ra_deg.is_finite()
        || !(-90.0..=90.0).contains(&dec_deg)
        || !scale_arcsec.is_finite()
        || scale_arcsec <= 0.0
        || !rotation.is_finite()
    {
        return Err(WcsError::Invalid("legacy plate solution").into());
    }
    Ok(Geometry {
        center: Equatorial {
            ra: Angle::from_deg(ra_deg).wrap_0_360(),
            dec: Angle::from_deg(dec_deg),
            epoch: Epoch::J2000,
        },
        scale_arcsec_per_px: [scale_arcsec; 2],
        position_angle: Angle::from_deg(rotation).wrap_0_360(),
        parity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SolveHint;

    #[test]
    fn legacy_commands_keep_vendor_sidecars_in_the_work_directory() {
        let root = std::env::temp_dir();
        let workspace = root.join("scratch folder");
        let image = root.join("observations, November").join("test.fits");
        let options = SolveOptions {
            field_width: Some(Angle::from_deg(2.0)),
            field_height: Some(Angle::from_deg(1.0)),
            optics: Some(Optics {
                focal_length_mm: 400.0,
                pixel_size_um: 3.76,
            }),
            hint: Some(SolveHint {
                center: Equatorial {
                    ra: Angle::from_deg(90.0),
                    dec: Angle::from_deg(-34.0),
                    epoch: Epoch::J2000,
                },
                radius: Angle::from_deg(7.0),
            }),
            ..SolveOptions::default()
        };
        let (ps2, path) = command(Backend::PlateSolve2, &image, &workspace, &options).unwrap();
        assert_eq!(path, workspace.join("plate.apm"));
        assert_eq!(ps2.len(), 1);
        assert!(ps2[0].to_string_lossy().ends_with(",5000,plate.fits,0"));
        let (ps3, path) = command(Backend::PlateSolve3, &image, &workspace, &options).unwrap();
        assert_eq!(path, workspace.join("plate_PS3.txt"));
        assert_eq!(ps3[0], workspace.join(PLATESOLVE_IMAGE).into_os_string());
        let (asps, path) = command(Backend::Asps, &image, &workspace, &options).unwrap();
        assert_eq!(path, workspace.join("solution.txt"));
        assert_eq!(asps[0], "/solvefile");
        assert_eq!(asps[7], "7.000000");
        assert_eq!(stage_image(Backend::Asps), None);
    }

    #[test]
    fn parses_legacy_solver_summaries_and_rejects_failed_solves() {
        let ps2 = read_result(
            Backend::PlateSolve2,
            "1.57,-0.4,1\n1.2,30,0.2,0,10\n".as_bytes(),
        )
        .unwrap();
        assert!((ps2.scale_arcsec_per_px[0] - 1.2).abs() < 1e-12);
        assert!((ps2.position_angle.deg() - 150.0).abs() < 1e-12);
        assert_eq!(ps2.parity, Parity::Negative);
        let ps3 = read_result(
            Backend::PlateSolve3,
            "True\n1.57,-0.4\n200000,60\n".as_bytes(),
        )
        .unwrap();
        assert!((ps3.scale_arcsec_per_px[0] - 1.031_324_031_235_481_7).abs() < 1e-12);
        assert_eq!(ps3.parity, Parity::Unknown);
        let asps =
            read_result(Backend::Asps, "OK\n90\n-4\n2\n3\n1.5\n20\n100\n".as_bytes()).unwrap();
        assert!((asps.position_angle.deg() - 200.0).abs() < 1e-12);
        assert!(matches!(
            read_result(Backend::PlateSolve3, "False\n".as_bytes()),
            Err(SolveError::NoSolution(_))
        ));
    }
}
