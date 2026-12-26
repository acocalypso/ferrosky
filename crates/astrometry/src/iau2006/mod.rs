// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (C) 2013-2023, NumFOCUS Foundation (ERFA, derived from IAU SOFA)
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/nut00a.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/nut06a.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/pfw06.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/obl06.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fw2m.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/pnm06a.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/gst06.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/eors.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/s06.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fal03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/falp03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/faf03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fad03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/faom03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fame03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fave03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fae03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fama03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/faju03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fasa03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/faur03.c
// Ported-From: erfa@9915ba38c9365f8b0738269b8c2ac1fdd5f8dee3 src/fapa03.c

//! Full IAU 2006 precession and IAU 2000A nutation, using TT centuries since J2000.

mod terms;

use std::f64::consts::TAU;

use crate::precession::{DAS2R, IDENTITY, Mat, apply, rx, rz};
use terms::{LOCATOR, LUNI_SOLAR, PLANETARY};

const ARCSECONDS_PER_TURN: f64 = 1_296_000.0;
const TENTH_MICROARCSECOND: f64 = DAS2R / 1e7;

fn polynomial<const N: usize>(t: f64, terms: [f64; N]) -> f64 {
    terms
        .into_iter()
        .rev()
        .reduce(|value, term| term + t * value)
        .unwrap_or_default()
}

fn delaunay(t: f64) -> [f64; 5] {
    [
        [
            485_868.249_036,
            1_717_915_923.217_8,
            31.8792,
            0.051_635,
            -0.000_244_70,
        ],
        [
            1_287_104.793_048,
            129_596_581.048_1,
            -0.5532,
            0.000_136,
            -0.000_011_49,
        ],
        [
            335_779.526_232,
            1_739_527_262.847_8,
            -12.7512,
            -0.001_037,
            0.000_004_17,
        ],
        [
            1_072_260.703_692,
            1_602_961_601.209,
            -6.3706,
            0.006_593,
            -0.000_031_69,
        ],
        [
            450_160.398_036,
            -6_962_890.543_1,
            7.4722,
            0.007_702,
            -0.000_059_39,
        ],
    ]
    .map(|coefficients| polynomial(t, coefficients) % ARCSECONDS_PER_TURN * DAS2R)
}

fn planetary_arguments(t: f64) -> [f64; 13] {
    [
        (2.355_555_98 + 8_328.691_426_955_4 * t) % TAU,
        (1.627_905_234 + 8_433.466_158_131 * t) % TAU,
        (5.198_466_741 + 7_771.377_146_812_1 * t) % TAU,
        (2.182_439_2 - 33.757_045 * t) % TAU,
        (4.402_608_842 + 2_608.790_314_157_4 * t) % TAU,
        (3.176_146_697 + 1_021.328_554_621_1 * t) % TAU,
        (1.753_470_314 + 628.307_584_999_1 * t) % TAU,
        (6.203_480_913 + 334.061_242_67 * t) % TAU,
        (0.599_546_497 + 52.969_096_264_1 * t) % TAU,
        (0.874_016_757 + 21.329_910_496 * t) % TAU,
        (5.481_293_872 + 7.478_159_856_7 * t) % TAU,
        (5.321_159 + 3.812_777_4 * t) % TAU,
        (0.024_381_75 + 0.000_005_386_91 * t) * t,
    ]
}

fn harmonic<const N: usize>(multipliers: &[i8; N], args: &[f64; N]) -> f64 {
    multipliers
        .iter()
        .zip(args)
        .map(|(&multiple, &arg)| f64::from(multiple) * arg)
        .sum()
}

fn nutation(t: f64) -> (f64, f64) {
    let mut lunar_args = delaunay(t);
    // Use the MHB2000 constants for the Sun and elongation in the nutation series.
    lunar_args[1] = polynomial(
        t,
        [
            1_287_104.793_05,
            129_596_581.048_1,
            -0.5532,
            0.000_136,
            -0.000_011_49,
        ],
    ) % ARCSECONDS_PER_TURN
        * DAS2R;
    lunar_args[3] = polynomial(
        t,
        [
            1_072_260.703_69,
            1_602_961_601.209,
            -6.3706,
            0.006_593,
            -0.000_031_69,
        ],
    ) % ARCSECONDS_PER_TURN
        * DAS2R;
    let (mut lunar_longitude, mut lunar_obliquity) = (0.0, 0.0);
    for (multipliers, coefficients) in LUNI_SOLAR.iter().rev() {
        let (sine, cosine) = (harmonic(multipliers, &lunar_args) % TAU).sin_cos();
        let [lon, lon_rate, lon_cos, obl, obl_rate, obl_sin] = coefficients.map(f64::from);
        lunar_longitude += (lon + lon_rate * t) * sine + lon_cos * cosine;
        lunar_obliquity += (obl + obl_rate * t) * cosine + obl_sin * sine;
    }
    let planet_args = planetary_arguments(t);
    let (mut planet_longitude, mut planet_obliquity) = (0.0, 0.0);
    for (multipliers, coefficients) in PLANETARY.iter().rev() {
        let (sine, cosine) = (harmonic(multipliers, &planet_args) % TAU).sin_cos();
        let [lon_sin, lon_cos, obl_sin, obl_cos] = coefficients.map(f64::from);
        planet_longitude += lon_sin * sine + lon_cos * cosine;
        planet_obliquity += obl_sin * sine + obl_cos * cosine;
    }
    let j2 = -2.7774e-6 * t;
    let longitude = (lunar_longitude + planet_longitude) * TENTH_MICROARCSECOND;
    let obliquity = (lunar_obliquity + planet_obliquity) * TENTH_MICROARCSECOND;
    (
        longitude + longitude * (0.4697e-6 + j2),
        obliquity + obliquity * j2,
    )
}

/// GCRS to true equator and equinox of date.
pub(crate) fn matrix(t: f64) -> Mat {
    orientation(t, nutation(t))
}

/// GCRS to the mean equator and equinox at the requested TT epoch.
pub(crate) fn precession(t: f64) -> Mat {
    orientation(t, (0.0, 0.0))
}

fn orientation(t: f64, (dpsi, deps): (f64, f64)) -> Mat {
    let [gamma, phi, psi, epsilon] = [
        [
            -0.052_928,
            10.556_378,
            0.493_204_4,
            -0.000_312_38,
            -0.000_002_788,
            0.000_000_026,
        ],
        [
            84_381.412_819,
            -46.811_016,
            0.051_126_8,
            0.000_532_89,
            -0.000_000_44,
            -0.000_000_017_6,
        ],
        [
            -0.041_775,
            5_038.481_484,
            1.558_417_5,
            -0.000_185_22,
            -0.000_026_452,
            -0.000_000_014_8,
        ],
        [
            84_381.406,
            -46.836_769,
            -0.000_183_1,
            0.002_003_4,
            -0.000_000_576,
            -0.000_000_043_4,
        ],
    ]
    .map(|coefficients| polynomial(t, coefficients) * DAS2R);
    let mut result = IDENTITY;
    rz(gamma, &mut result);
    rx(phi, &mut result);
    rz(-(psi + dpsi), &mut result);
    rx(-(epsilon + deps), &mut result);
    result
}

/// Equation of the origins, ERA minus Greenwich apparent sidereal time, in radians.
pub(crate) fn equation_of_origins(centuries: f64, matrix: &Mat) -> f64 {
    let [pole_x, pole_y, pole_z] = matrix[2];
    let [moon_anomaly, sun_anomaly, latitude, elongation, omega] = delaunay(centuries);
    let planet_args = planetary_arguments(centuries);
    let args = [
        moon_anomaly,
        sun_anomaly,
        latitude,
        elongation,
        omega,
        planet_args[5],
        planet_args[6],
        planet_args[12],
    ];
    let mut series = [
        94.00e-6,
        3808.65e-6,
        -122.68e-6,
        -72_574.11e-6,
        27.98e-6,
        15.62e-6,
    ];
    for (order, table) in series.iter_mut().zip(LOCATOR) {
        for (multipliers, [s, c]) in table.iter().rev() {
            let (sine, cosine) = harmonic(multipliers, &args).sin_cos();
            *order += s * sine + c * cosine;
        }
    }
    let locator = polynomial(centuries, series) * DAS2R - pole_x * pole_y / 2.0;
    let axis = pole_x / (1.0 + pole_z);
    let [p, q, _] = apply(matrix, &[1.0 - axis * pole_x, -axis * pole_y, -pole_x]);
    if p == 0.0 && q == 0.0 {
        locator
    } else {
        locator - q.atan2(p)
    }
}
