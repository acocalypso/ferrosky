// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2019-2023 Don Cross
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e vendor/astronomy-engine-2.1.19.esm.js

//! Geocentric lunar theory and conversion to the J2000 equator.

use std::f64::consts::TAU;

use super::coefficients::{LUNAR_NODE_TERMS, LUNAR_SOLAR_TERMS};
use super::{EARTH_EQUATORIAL_RADIUS_KM, KM_PER_AU, Vec3, earth_rotation};

const ARCSECONDS_PER_RADIAN: f64 = 1_296_000.0 / TAU;

pub(super) fn geocentric(tt: f64) -> Vec3 {
    let t = tt / 36_525.0;
    let t2 = t * t;
    let sine = |phase: f64| (TAU * phase).sin();
    let s1 = sine(0.19833 + 0.05611 * t);
    let s2 = sine(0.27869 + 0.04508 * t);
    let s3 = sine(0.16827 - 0.36903 * t);
    let s4 = sine(0.34734 - 5.37261 * t);
    let s5 = sine(0.10498 - 5.37899 * t);
    let s6 = sine(0.42681 - 0.41855 * t);
    let s7 = sine(0.14943 - 5.37511 * t);
    let dl0 = 0.84 * s1 + 0.31 * s2 + 14.27 * s3 + 7.26 * s4 + 0.28 * s5 + 0.24 * s6;
    let dl = 2.94 * s1 + 0.31 * s2 + 14.27 * s3 + 9.34 * s4 + 1.12 * s5 + 0.83 * s6;
    let dls = -6.40 * s1 - 1.89 * s6;
    let df = 0.21 * s1 + 0.31 * s2 + 14.27 * s3 - 88.70 * s4 - 15.30 * s5 + 0.24 * s6 - 1.86 * s7;
    let dd = dl0 - dls;
    let dgam = -3332e-9 * sine(0.59734 - 5.37261 * t)
        - 539e-9 * sine(0.35498 - 5.37899 * t)
        - 64e-9 * sine(0.39943 - 5.37511 * t);
    let angle = |turns: f64, delta| TAU * turns.rem_euclid(1.0) + delta / ARCSECONDS_PER_RADIAN;
    let l0 = angle(0.606_433_82 + 1_336.855_224_67 * t - 0.000_003_13 * t2, dl0);
    let arguments = [
        angle(0.374_897_01 + 1_325.552_409_82 * t + 0.000_025_65 * t2, dl),
        angle(0.993_126_19 + 99.997_359_56 * t - 0.000_000_44 * t2, dls),
        angle(0.259_091_18 + 1_342.227_829_80 * t - 0.000_008_92 * t2, df),
        angle(0.827_361_86 + 1_236.853_087_08 * t - 0.000_003_97 * t2, dd),
    ];
    let factors = [
        1.000_002_208,
        0.997_504_612 - 0.002_495_388 * t,
        1.000_002_708 + 139.978 * dgam,
        1.0,
    ];
    let term = |multipliers: [i8; 4]| {
        let phase = arguments
            .into_iter()
            .zip(multipliers)
            .map(|(arg, k)| arg * f64::from(k))
            .sum::<f64>();
        let scale = factors
            .into_iter()
            .zip(multipliers)
            .map(|(factor, k)| factor.powi(i32::from(k.abs())))
            .product::<f64>();
        let (sin, cos) = phase.sin_cos();
        (scale * sin, scale * cos)
    };
    let (mut dlam, mut ds, mut gam1c, mut sinpi) = (0.0, 0.0, 0.0, 3422.7);
    for ([lon, slope, gamma, parallax], multipliers) in LUNAR_SOLAR_TERMS {
        let (sin, cos) = term(multipliers);
        dlam += lon * sin;
        ds += slope * sin;
        gam1c += gamma * cos;
        sinpi += parallax * cos;
    }
    let node = LUNAR_NODE_TERMS
        .into_iter()
        .map(|(coeff, angles)| coeff * term(angles).0)
        .sum::<f64>();
    dlam += 0.82 * sine(0.7736 - 62.5512 * t)
        + 0.31 * sine(0.0466 - 125.1025 * t)
        + 0.35 * sine(0.5785 - 25.1042 * t)
        + 0.66 * sine(0.4591 + 1335.8075 * t)
        + 0.64 * sine(0.3130 - 91.5680 * t)
        + 1.14 * sine(0.1480 + 1331.2898 * t)
        + 0.21 * sine(0.5918 + 1056.5859 * t)
        + 0.44 * sine(0.5784 + 1322.8595 * t)
        + 0.24 * sine(0.2275 - 5.7374 * t)
        + 0.28 * sine(0.2965 + 2.6929 * t)
        + 0.33 * sine(0.3132 + 6.3368 * t);
    let s = arguments[2] + ds / ARCSECONDS_PER_RADIAN;
    let latitude = (factors[2] * (18_518.511 + 1.189 + gam1c) * s.sin() - 6.24 * (3.0 * s).sin()
        + node)
        / ARCSECONDS_PER_RADIAN;
    let longitude = (l0 + dlam / ARCSECONDS_PER_RADIAN).rem_euclid(TAU);
    let distance =
        ARCSECONDS_PER_RADIAN * (EARTH_EQUATORIAL_RADIUS_KM / KM_PER_AU) / (0.999_953_253 * sinpi);
    let ecliptic = Vec3::spherical(longitude, latitude, distance);
    earth_rotation::from_mean_of_date(ecliptic.rotate_x(earth_rotation::mean_obliquity(tt)), tt)
}
