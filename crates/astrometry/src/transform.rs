// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Epoch transforms.

#![allow(clippy::many_single_char_names)]

use crate::iau2006;
use crate::precession::{IDENTITY, Mat, Vec3, apply, transpose};
use crate::time::tt_centuries;
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

/// Julian centuries from J2000.0 to J2050.0.
const T_J2050: f64 = 0.5;

/// FK4 (B1950) to FK5 (J2000) position matrix (position block of the standard 6x6 matrix).
const FK4_TO_FK5: Mat = [
    [
        0.999_925_679_495_687_7,
        -0.011_181_483_220_466_2,
        -0.004_859_003_815_359_2,
    ],
    [
        0.011_181_483_239_171_7,
        0.999_937_484_893_313_5,
        -0.000_027_162_594_714_2,
    ],
    [
        0.004_859_003_772_314_3,
        -0.000_027_170_293_744_0,
        0.999_988_194_604_374_2,
    ],
];
/// FK4 E-terms of aberration.
const E_TERMS: Vec3 = [-1.625_57e-6, -0.319_19e-6, -0.138_43e-6];

fn to_vec(c: Equatorial) -> Vec3 {
    let (sa, ca) = c.ra.rad().sin_cos();
    let (sd, cd) = c.dec.rad().sin_cos();
    [cd * ca, cd * sa, sd]
}

fn from_vec(v: Vec3, epoch: Epoch) -> Equatorial {
    let ra = v[1].atan2(v[0]);
    let dec = v[2].atan2(v[0].hypot(v[1]));
    Equatorial {
        ra: Angle::from_rad(ra).wrap_0_360(),
        dec: Angle::from_rad(dec),
        epoch,
    }
}

fn dot(a: &Vec3, b: &Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn invert(m: &Mat) -> Mat {
    let c = |i: usize, j: usize| {
        let (i1, i2, j1, j2) = ((i + 1) % 3, (i + 2) % 3, (j + 1) % 3, (j + 2) % 3);
        m[i1][j1] * m[i2][j2] - m[i1][j2] * m[i2][j1]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    let mut o = [[0.0; 3]; 3];
    for (i, row) in o.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = c(j, i) / det;
        }
    }
    o
}

/// Unit vector in `epoch` coordinates to J2000.
fn to_j2000_vec(v: Vec3, epoch: Epoch, of_date: &Mat) -> Vec3 {
    match epoch {
        Epoch::J2000 => v,
        Epoch::JNow => apply(&transpose(of_date), &v),
        Epoch::J2050 => apply(&transpose(&iau2006::precession(T_J2050)), &v),
        Epoch::B1950 => {
            let k = dot(&v, &E_TERMS);
            let p = [
                v[0] - E_TERMS[0] + k * v[0],
                v[1] - E_TERMS[1] + k * v[1],
                v[2] - E_TERMS[2] + k * v[2],
            ];
            apply(&FK4_TO_FK5, &p)
        }
    }
}

/// J2000 unit vector to `epoch` coordinates.
fn from_j2000_vec(v: Vec3, epoch: Epoch, of_date: &Mat) -> Vec3 {
    match epoch {
        Epoch::J2000 => v,
        Epoch::JNow => apply(of_date, &v),
        Epoch::J2050 => apply(&iau2006::precession(T_J2050), &v),
        Epoch::B1950 => {
            let p = apply(&invert(&FK4_TO_FK5), &v);
            let k = dot(&p, &E_TERMS);
            let r = [
                p[0] + E_TERMS[0] - k * p[0],
                p[1] + E_TERMS[1] - k * p[1],
                p[2] + E_TERMS[2] - k * p[2],
            ];
            let n = dot(&r, &r).sqrt();
            [r[0] / n, r[1] / n, r[2] / n]
        }
    }
}

/// J2000 (ICRS) to the true equator and equinox of date, using IAU 2006/2000A.
#[must_use]
pub fn j2000_to_jnow(c: Equatorial, t: Timestamp) -> Equatorial {
    from_vec(
        apply(&iau2006::matrix(tt_centuries(t)), &to_vec(c)),
        Epoch::JNow,
    )
}

/// Inverse of [`j2000_to_jnow`].
#[must_use]
pub fn jnow_to_j2000(c: Equatorial, t: Timestamp) -> Equatorial {
    from_vec(
        apply(&transpose(&iau2006::matrix(tt_centuries(t))), &to_vec(c)),
        Epoch::J2000,
    )
}

/// Transform to another epoch; `t` fixes what "of date" means. The input epoch is `c.epoch`.
///
/// B1950 uses the position-only FK4/FK5 matrix with E-terms (no proper motion): good to a few arcseconds.
#[must_use]
pub fn transform(c: Equatorial, to: Epoch, t: Timestamp) -> Equatorial {
    if c.epoch == to {
        return c;
    }
    let of_date = if c.epoch == Epoch::JNow || to == Epoch::JNow {
        iau2006::matrix(tt_centuries(t))
    } else {
        IDENTITY
    };
    transform_with_matrix(c, to, &of_date)
}

pub(crate) fn transform_with_matrix(c: Equatorial, to: Epoch, of_date: &Mat) -> Equatorial {
    if c.epoch == to {
        return c;
    }
    let j = to_j2000_vec(to_vec(c), c.epoch, of_date);
    from_vec(from_j2000_vec(j, to, of_date), to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq(ra: f64, dec: f64, epoch: Epoch) -> Equatorial {
        Equatorial {
            ra: Angle::from_deg(ra),
            dec: Angle::from_deg(dec),
            epoch,
        }
    }

    #[test]
    fn round_trips() {
        let t: Timestamp = "2026-06-01T03:00:00Z".parse().unwrap();
        for e in [Epoch::JNow, Epoch::J2050, Epoch::B1950] {
            let c = eq(83.8, -5.4, Epoch::J2000);
            let back = transform(transform(c, e, t), Epoch::J2000, t);
            assert!((back.ra - c.ra).wrap_pm180().arcsec().abs() < 1e-3, "{e:?}");
            assert!((back.dec - c.dec).arcsec().abs() < 1e-3, "{e:?}");
        }
    }

    #[test]
    fn jnow_matches_precession_scale() {
        let t: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let n = j2000_to_jnow(eq(0.0, 0.0, Epoch::J2000), t);
        let dra = n.ra.wrap_pm180().deg();
        // about 26 years x 46"/yr in RA
        assert!((0.2..0.5).contains(&dra), "{dra}");
        let j = jnow_to_j2000(n, t);
        assert!(j.ra.wrap_pm180().arcsec().abs() < 1e-3);
    }

    #[test]
    fn b1950_to_j2000_known_star() {
        // Betelgeuse: B1950 05h52m27.8s +07d23m58s -> J2000 05h55m10.3s +07d24m25s
        let c = eq(88.1158, 7.3994, Epoch::B1950);
        let j = transform(c, Epoch::J2000, "2000-01-01T12:00:00Z".parse().unwrap());
        assert!((j.ra.hours() - (5.0 + 55.0 / 60.0 + 10.3 / 3600.0)).abs() < 5e-4);
        assert!((j.dec.deg() - (7.0 + 24.0 / 60.0 + 25.0 / 3600.0)).abs() < 5e-3);
    }
}
