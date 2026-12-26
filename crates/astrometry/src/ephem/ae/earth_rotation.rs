// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2019-2023 Don Cross
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e vendor/astronomy-engine-2.1.19.esm.js

//! Astronomy Engine's internal rotations for its orbital and observer models.

use ferrosky_core::coords::Site;

use super::{EARTH_EQUATORIAL_RADIUS_KM, KM_PER_AU, Time, Vec3};

const ARCSEC_TO_RAD: f64 = std::f64::consts::PI / (180.0 * 3600.0);
const EARTH_FLATTENING: f64 = 0.996_647_180_302_104;

#[derive(Clone, Copy)]
struct Rotation([[f64; 3]; 3]);

impl Rotation {
    fn apply(self, vec: Vec3) -> Vec3 {
        Vec3(self.0.map(|row| Vec3(row).dot(vec)))
    }

    fn inverse(self) -> Self {
        Self(std::array::from_fn(|i| {
            std::array::from_fn(|j| self.0[j][i])
        }))
    }
}

pub(super) fn mean_obliquity(tt: f64) -> f64 {
    let t = tt / 36_525.0;
    (((((-4.34e-8 * t - 5.76e-7) * t + 0.002_003_40) * t - 0.000_183_1) * t - 46.836_769) * t
        + 84_381.406)
        * ARCSEC_TO_RAD
}

fn precession(tt: f64) -> Rotation {
    let t = tt / 36_525.0;
    let ep0 = 84_381.406 * ARCSEC_TO_RAD;
    let psi = ((((-9.51e-8 * t + 0.000_132_851) * t - 0.001_140_45) * t - 1.079_006_9) * t
        + 5_038.481_507)
        * t
        * ARCSEC_TO_RAD;
    let omega =
        (((((3.337e-7 * t - 4.67e-7) * t - 0.007_725_03) * t + 0.051_262_3) * t - 0.025_754) * t
            + 84_381.406)
            * ARCSEC_TO_RAD;
    let chi = ((((-5.6e-8 * t + 0.000_170_663) * t - 0.001_211_97) * t - 2.381_429_2) * t
        + 10.556_403)
        * t
        * ARCSEC_TO_RAD;
    let (sa, ca) = ep0.sin_cos();
    let (sb, cb) = (-psi).sin_cos();
    let (sc, cc) = (-omega).sin_cos();
    let (sd, cd) = chi.sin_cos();
    Rotation([
        [cd * cb - sb * sd * cc, -sd * cb - sb * cd * cc, sb * sc],
        [
            cd * sb * ca + sd * cc * cb * ca - sa * sd * sc,
            -sd * sb * ca + cd * cc * cb * ca - sa * cd * sc,
            -sc * cb * ca - sa * cc,
        ],
        [
            cd * sb * sa + sd * cc * cb * sa + ca * sd * sc,
            -sd * sb * sa + cd * cc * cb * sa + ca * cd * sc,
            -sc * cb * sa + cc * ca,
        ],
    ])
}

pub(super) fn from_mean_of_date(vec: Vec3, tt: f64) -> Vec3 {
    precession(tt).apply(vec)
}

fn nutation_angles(tt: f64) -> (f64, f64) {
    let t = tt / 36_525.0;
    let wrap = |arcsec: f64| (arcsec % 1_296_000.0) * ARCSEC_TO_RAD;
    let sun = wrap(1_287_104.793_05 + t * 129_596_581.048_1);
    let f = wrap(335_779.526_232 + t * 1_739_527_262.847_8);
    let d = wrap(1_072_260.703_69 + t * 1_602_961_601.209);
    let node = wrap(450_160.398_036 - t * 6_962_890.543_1);
    let terms = [
        (
            node,
            -172_064_161.0 - 174_666.0 * t,
            33_386.0,
            92_052_331.0 + 9086.0 * t,
            15_377.0,
        ),
        (
            2.0 * (f - d + node),
            -13_170_906.0 - 1675.0 * t,
            -13_696.0,
            5_730_336.0 - 3015.0 * t,
            -4587.0,
        ),
        (
            2.0 * (f + node),
            -2_276_413.0 - 234.0 * t,
            2796.0,
            978_459.0 - 485.0 * t,
            1374.0,
        ),
        (
            2.0 * node,
            2_074_554.0 + 207.0 * t,
            -698.0,
            -897_492.0 + 470.0 * t,
            -291.0,
        ),
        (
            sun,
            1_475_877.0 - 3633.0 * t,
            11_817.0,
            73_871.0 - 184.0 * t,
            -1924.0,
        ),
    ];
    let (dp, de) = terms
        .into_iter()
        .fold((0.0, 0.0), |(dp, de), (angle, a, b, c, d)| {
            let (sin, cos) = angle.sin_cos();
            (dp + a * sin + b * cos, de + c * cos + d * sin)
        });
    (
        (-0.000_135 + dp * 1e-7) * ARCSEC_TO_RAD,
        (0.000_388 + de * 1e-7) * ARCSEC_TO_RAD,
    )
}

fn nutation(mean: f64, true_obliquity: f64, psi: f64) -> Rotation {
    let (sm, cm) = mean.sin_cos();
    let (st, ct) = true_obliquity.sin_cos();
    let (sp, cp) = psi.sin_cos();
    Rotation([
        [cp, -sp * cm, -sp * sm],
        [sp * ct, cp * cm * ct + sm * st, cp * sm * ct - cm * st],
        [sp * st, cp * cm * st - sm * ct, cp * sm * st + cm * ct],
    ])
}

pub(super) fn true_ecliptic(equatorial: Vec3, tt: f64) -> Vec3 {
    let (psi, deps) = nutation_angles(tt);
    let mean_obl = mean_obliquity(tt);
    let true_obl = mean_obl + deps;
    let mean = precession(tt).inverse().apply(equatorial);
    nutation(mean_obl, true_obl, psi)
        .apply(mean)
        .rotate_x(-true_obl)
}

pub(super) fn observer(time: Time, site: &Site) -> Vec3 {
    let (psi, deps) = nutation_angles(time.tt);
    let mean = mean_obliquity(time.tt);
    let t = time.tt / 36_525.0;
    let era = ((0.779_057_273_264 + 0.002_737_811_911_354_48 * time.ut + time.ut % 1.0)
        .rem_euclid(1.0))
        * std::f64::consts::TAU;
    let equinox = ((((-3.68e-8 * t - 0.000_029_956) * t - 0.000_000_44) * t + 1.391_581_7) * t
        + 4_612.156_534)
        * t
        + 0.014_506;
    let sidereal = era + equinox * ARCSEC_TO_RAD + psi * mean.cos() + site.longitude.rad();
    let (sin_st, cos_st) = sidereal.sin_cos();
    let (sin_lat, cos_lat) = site.latitude.rad().sin_cos();
    let c = 1.0 / cos_lat.hypot(EARTH_FLATTENING * sin_lat);
    let s = EARTH_FLATTENING * EARTH_FLATTENING * c;
    let height_km = site.elevation_m / 1000.0;
    let equatorial_radius = (EARTH_EQUATORIAL_RADIUS_KM * c + height_km) / KM_PER_AU;
    let polar_radius = (EARTH_EQUATORIAL_RADIUS_KM * s + height_km) / KM_PER_AU;
    let vec = Vec3([
        equatorial_radius * cos_lat * cos_st,
        equatorial_radius * cos_lat * sin_st,
        polar_radius * sin_lat,
    ]);
    precession(time.tt).apply(nutation(mean, mean + deps, psi).inverse().apply(vec))
}

/// Row-major matrix taking a J2000 equatorial vector to the geometric local horizon frame
/// (x = north, y = west, z = zenith), i.e. Astronomy Engine's `Rotation_EQJ_HOR`.
///
/// Uses the same precession, nutation and apparent sidereal time as [`observer`] and applies no
/// refraction or aberration.
pub(super) fn eqj_to_hor(time: Time, site: &Site) -> [[f64; 3]; 3] {
    let (psi, deps) = nutation_angles(time.tt);
    let mean = mean_obliquity(time.tt);
    let t = time.tt / 36_525.0;
    let era = ((0.779_057_273_264 + 0.002_737_811_911_354_48 * time.ut + time.ut % 1.0)
        .rem_euclid(1.0))
        * std::f64::consts::TAU;
    let equinox = ((((-3.68e-8 * t - 0.000_029_956) * t - 0.000_000_44) * t + 1.391_581_7) * t
        + 4_612.156_534)
        * t
        + 0.014_506;
    let local_sidereal = era + equinox * ARCSEC_TO_RAD + psi * mean.cos() + site.longitude.rad();
    let (sin_st, cos_st) = local_sidereal.sin_cos();
    let (sin_lat, cos_lat) = site.latitude.rad().sin_cos();
    let to_date = precession(time.tt).inverse();
    let nut = nutation(mean, mean + deps, psi);
    let transform = |v: Vec3| {
        let Vec3([x, y, z]) = nut.apply(to_date.apply(v));
        let meridian = x * cos_st + y * sin_st;
        let west = x * sin_st - y * cos_st;
        [
            -sin_lat * meridian + cos_lat * z,
            west,
            cos_lat * meridian + sin_lat * z,
        ]
    };
    let cols = [
        transform(Vec3([1.0, 0.0, 0.0])),
        transform(Vec3([0.0, 1.0, 0.0])),
        transform(Vec3([0.0, 0.0, 1.0])),
    ];
    std::array::from_fn(|i| std::array::from_fn(|j| cols[j][i]))
}
