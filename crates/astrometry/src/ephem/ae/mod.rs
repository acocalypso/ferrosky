// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2019-2023 Don Cross
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e vendor/astronomy-engine-2.1.19.esm.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/solar-system.js

//! Astronomy Engine's VSOP planets, lunar theory and apparent position calculation.

mod coefficients;
mod earth_rotation;
mod moon;
mod pluto;

use std::f64::consts::TAU;

use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use self::coefficients::{EARTH, JOVIAN, Model, Series};

const C_AU_PER_DAY: f64 = 173.144_632_684_669_3;
const KM_PER_AU: f64 = 149_597_870.690_989_32;
const EARTH_EQUATORIAL_RADIUS_KM: f64 = 6378.1366;
const DAYS_PER_TROPICAL_YEAR: f64 = 365.242_17;

/// Solar-system objects supported by the shared ephemeris.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Body {
    /// The Sun.
    Sun,
    /// Earth's Moon.
    Moon,
    /// Mercury.
    Mercury,
    /// Venus.
    Venus,
    /// Mars.
    Mars,
    /// Jupiter.
    Jupiter,
    /// Saturn.
    Saturn,
    /// Uranus.
    Uranus,
    /// Neptune.
    Neptune,
    /// Pluto.
    Pluto,
    /// Jupiter's moon Io.
    Io,
    /// Jupiter's moon Europa.
    Europa,
    /// Jupiter's moon Ganymede.
    Ganymede,
    /// Jupiter's moon Callisto.
    Callisto,
}

impl Body {
    /// The complete list in display order.
    pub const ALL: [Self; 14] = [
        Self::Sun,
        Self::Moon,
        Self::Mercury,
        Self::Venus,
        Self::Mars,
        Self::Jupiter,
        Self::Saturn,
        Self::Uranus,
        Self::Neptune,
        Self::Pluto,
        Self::Io,
        Self::Europa,
        Self::Ganymede,
        Self::Callisto,
    ];

    /// Conventional English object name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sun => "Sun",
            Self::Moon => "Moon",
            Self::Mercury => "Mercury",
            Self::Venus => "Venus",
            Self::Mars => "Mars",
            Self::Jupiter => "Jupiter",
            Self::Saturn => "Saturn",
            Self::Uranus => "Uranus",
            Self::Neptune => "Neptune",
            Self::Pluto => "Pluto",
            Self::Io => "Io",
            Self::Europa => "Europa",
            Self::Ganymede => "Ganymede",
            Self::Callisto => "Callisto",
        }
    }

    const fn planet_model(self) -> Option<Model> {
        match self {
            Self::Mercury => Some(coefficients::MERCURY),
            Self::Venus => Some(coefficients::VENUS),
            Self::Mars => Some(coefficients::MARS),
            Self::Jupiter => Some(coefficients::JUPITER),
            Self::Saturn => Some(coefficients::SATURN),
            Self::Uranus => Some(coefficients::URANUS),
            Self::Neptune => Some(coefficients::NEPTUNE),
            _ => None,
        }
    }

    const fn galilean(self) -> Option<(usize, f64)> {
        match self {
            Self::Io => Some((0, -1.68)),
            Self::Europa => Some((1, -1.41)),
            Self::Ganymede => Some((2, -2.09)),
            Self::Callisto => Some((3, -1.05)),
            _ => None,
        }
    }
}

/// Apparent body coordinates and illumination.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyPosition {
    /// Apparent equatorial coordinates referred to J2000.
    pub equatorial: Equatorial,
    /// Observer-to-body distance in astronomical units.
    pub distance_au: f64,
    /// Visual magnitude.
    pub magnitude: Option<f64>,
    /// Illuminated fraction, from zero to one. Galilean moon phases are unavailable.
    pub phase_fraction: Option<f64>,
}

/// Compute apparent J2000 coordinates, geocentric when no observing site is supplied.
///
/// Follows Astronomy Engine's ephemeris convention, which treats UTC as UT1 and uses
/// modeled Delta-T. The site contributes parallax, while refraction is left to the client.
#[must_use]
pub fn position(body: Body, at: Timestamp, site: Option<&Site>) -> Option<BodyPosition> {
    if site.is_some_and(|site| !valid_site(site)) {
        return None;
    }
    let time = Time::at(at);
    let observer = site.map_or(Vec3::ZERO, |site| observer(time, site));
    if let Some((moon, absolute_magnitude)) = body.galilean() {
        let jupiter = geocentric(Body::Jupiter, time)?;
        let distance = (jupiter - observer).norm();
        let emission = time.add_days(-distance * 499.004_783_836 / 86_400.0);
        let relative = jupiter + jupiter_moon(moon, emission.tt) - observer;
        let radius = planet(coefficients::JUPITER, time.tt).norm();
        return Some(BodyPosition {
            equatorial: relative.equatorial()?,
            distance_au: relative.norm(),
            magnitude: Some(absolute_magnitude + 5.0 * (relative.norm() * radius).log10()),
            phase_fraction: None,
        });
    }
    let relative = geocentric(body, time)? - observer;
    let (magnitude, phase_fraction) = illumination(body, time)?;
    Some(BodyPosition {
        equatorial: relative.equatorial()?,
        distance_au: relative.norm(),
        magnitude: Some(magnitude),
        phase_fraction: Some(phase_fraction),
    })
}

/// Row-major rotation from J2000 equatorial vectors to the geometric horizon frame
/// (x = north, y = west, z = zenith) at the given time and site; no refraction or aberration.
///
/// This is Astronomy Engine's `Rotation_EQJ_HOR`. Time is treated as UT1 as in [`position`].
#[must_use]
pub fn equator_j2000_to_horizon(at: Timestamp, site: &Site) -> Option<[[f64; 3]; 3]> {
    valid_site(site).then(|| earth_rotation::eqj_to_hor(Time::at(at), site))
}

pub(super) fn valid_site(site: &Site) -> bool {
    (-90.0..=90.0).contains(&site.latitude.deg())
        && site.longitude.rad().is_finite()
        && site.elevation_m.is_finite()
}

#[derive(Clone, Copy)]
pub(super) struct Vec3(pub [f64; 3]);

impl Vec3 {
    pub const ZERO: Self = Self([0.0; 3]);

    pub fn squared(self) -> f64 {
        self.0.into_iter().map(|v| v * v).sum()
    }

    pub fn norm(self) -> f64 {
        self.squared().sqrt()
    }

    fn dot(self, rhs: Self) -> f64 {
        self.0.into_iter().zip(rhs.0).map(|(a, b)| a * b).sum()
    }

    pub fn equatorial(self) -> Option<Equatorial> {
        let dist = self.norm();
        if dist <= 0.0 || !dist.is_finite() {
            return None;
        }
        let [x, y, z] = self.0;
        Some(Equatorial {
            ra: Angle::from_rad(y.atan2(x).rem_euclid(TAU)),
            dec: Angle::from_rad(z.atan2(x.hypot(y))),
            epoch: Epoch::J2000,
        })
    }

    fn spherical(longitude: f64, latitude: f64, radius: f64) -> Self {
        let (sin_lon, cos_lon) = longitude.sin_cos();
        let (sin_lat, cos_lat) = latitude.sin_cos();
        Self([
            radius * cos_lat * cos_lon,
            radius * cos_lat * sin_lon,
            radius * sin_lat,
        ])
    }

    fn rotate_x(self, angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        let [x, y, z] = self.0;
        Self([x, y * cos - z * sin, y * sin + z * cos])
    }
}

impl std::ops::Add for Vec3 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] + rhs.0[i]))
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] - rhs.0[i]))
    }
}

impl std::ops::Mul<f64> for Vec3 {
    type Output = Self;

    fn mul(self, rhs: f64) -> Self {
        Self(self.0.map(|component| component * rhs))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Time {
    ut: f64,
    pub tt: f64,
}

impl Time {
    pub fn at(at: Timestamp) -> Self {
        Self::new(crate::time::ut1_days_since_j2000(at, 0.0))
    }

    fn new(ut: f64) -> Self {
        Self {
            ut,
            tt: ut + delta_t(ut) / 86_400.0,
        }
    }

    fn add_days(self, days: f64) -> Self {
        Self::new(self.ut + days)
    }
}

fn delta_t(ut: f64) -> f64 {
    let year = 2000.0 + (ut - 14.0) / DAYS_PER_TROPICAL_YEAR;
    let est = -20.0 + 32.0 * ((year - 1820.0) / 100.0).powi(2);
    let (u, terms): (f64, &[f64]) = if year < -500.0 {
        return est;
    } else if year < 500.0 {
        (
            year / 100.0,
            &[
                10_583.6,
                -1014.41,
                33.783_11,
                -5.952_053,
                -0.179_845_2,
                0.022_174_192,
                0.009_031_652_1,
            ],
        )
    } else if year < 1600.0 {
        (
            (year - 1000.0) / 100.0,
            &[
                1574.2,
                -556.01,
                71.234_72,
                0.319_781,
                -0.850_346_3,
                -0.005_050_998,
                0.008_357_207_3,
            ],
        )
    } else if year < 1700.0 {
        (year - 1600.0, &[120.0, -0.9808, -0.01532, 1.0 / 7129.0])
    } else if year < 1800.0 {
        (
            year - 1700.0,
            &[8.83, 0.1603, -0.005_928_5, 0.000_133_36, -1.0 / 1_174_000.0],
        )
    } else if year < 1860.0 {
        (
            year - 1800.0,
            &[
                13.72,
                -0.332_447,
                0.006_861_2,
                0.004_111_6,
                -0.000_374_36,
                0.000_012_127_2,
                -0.000_000_169_9,
                0.000_000_000_875,
            ],
        )
    } else if year < 1900.0 {
        (
            year - 1860.0,
            &[
                7.62,
                0.5737,
                -0.251_754,
                0.016_806_68,
                -0.000_447_362_4,
                1.0 / 233_174.0,
            ],
        )
    } else if year < 1920.0 {
        (
            year - 1900.0,
            &[-2.79, 1.494_119, -0.059_893_9, 0.006_196_6, -0.000_197],
        )
    } else if year < 1941.0 {
        (year - 1920.0, &[21.20, 0.84493, -0.076_100, 0.002_093_6])
    } else if year < 1961.0 {
        (year - 1950.0, &[29.07, 0.407, -1.0 / 233.0, 1.0 / 2547.0])
    } else if year < 1986.0 {
        (year - 1975.0, &[45.45, 1.067, -1.0 / 260.0, -1.0 / 718.0])
    } else if year < 2005.0 {
        (
            year - 2000.0,
            &[
                63.86,
                0.3345,
                -0.060_374,
                0.001_727_5,
                0.000_651_814,
                0.000_023_735_99,
            ],
        )
    } else if year < 2050.0 {
        (year - 2000.0, &[62.92, 0.32217, 0.005_589])
    } else if year < 2150.0 {
        return est - 0.5628 * (2150.0 - year);
    } else {
        return est;
    };
    terms
        .iter()
        .rev()
        .fold(0.0, |sum, coefficient| sum * u + coefficient)
}

fn series(formula: &[Series], t: f64, longitude: bool) -> f64 {
    let mut scale = 1.0;
    let mut coord = 0.0;
    for terms in formula {
        let component = scale
            * terms
                .iter()
                .map(|[amp, phase, frequency]| amp * (phase + t * frequency).cos())
                .sum::<f64>();
        coord += if longitude {
            component % TAU
        } else {
            component
        };
        scale *= t;
    }
    coord
}

fn planet(model: Model, tt: f64) -> Vec3 {
    let t = tt / 365_250.0;
    let Vec3([x, y, z]) = Vec3::spherical(
        series(model[0], t, true),
        series(model[1], t, false),
        series(model[2], t, false),
    );
    Vec3([
        x + 0.000_000_440_360 * y - 0.000_000_190_919 * z,
        -0.000_000_479_966 * x + 0.917_482_137_087 * y - 0.397_776_982_902 * z,
        0.397_776_982_902 * y + 0.917_482_137_087 * z,
    ])
}

pub(super) fn earth(tt: f64) -> Vec3 {
    planet(EARTH, tt)
}

pub(super) fn observer(time: Time, site: &Site) -> Vec3 {
    earth_rotation::observer(time, site)
}

/// Velocity of the terrestrial observer in the J2000 frame, in units of light speed.
pub(crate) fn observer_velocity_in_c(at: Timestamp, site: &Site) -> [f64; 3] {
    // A two-sided derivative of the existing analytic ephemeris avoids another solar model.
    const HALF_INTERVAL_DAYS: f64 = 1.0 / 1440.0;
    const LIGHT_DAYS_PER_AU: f64 = 499.004_783_836 / 86_400.0;
    let time = Time::at(at);
    let before = time.add_days(-HALF_INTERVAL_DAYS);
    let after = time.add_days(HALF_INTERVAL_DAYS);
    let position = |instant: Time| earth(instant.tt) + observer(instant, site);
    let Vec3(delta) = position(after) - position(before);
    delta.map(|au| au * (LIGHT_DAYS_PER_AU / (2.0 * HALF_INTERVAL_DAYS)))
}

fn heliocentric(body: Body, tt: f64) -> Option<Vec3> {
    match body {
        Body::Sun => Some(Vec3::ZERO),
        Body::Pluto => pluto::heliocentric(tt),
        _ => Some(planet(body.planet_model()?, tt)),
    }
}

fn geocentric(body: Body, time: Time) -> Option<Vec3> {
    if body == Body::Moon {
        return Some(moon::geocentric(time.tt));
    }
    let mut emission = time;
    for _ in 0..10 {
        // Backdate Earth as well as the target to match the upstream aberration model.
        let offset = heliocentric(body, emission.tt)? - earth(emission.tt);
        let next = time.add_days(-offset.norm() / C_AU_PER_DAY);
        if (next.tt - emission.tt).abs() < 1.0e-9 {
            return Some(offset);
        }
        emission = next;
    }
    None
}

fn illumination(body: Body, time: Time) -> Option<(f64, f64)> {
    let earth = earth(time.tt);
    if body == Body::Sun {
        let au_per_parsec = 206_264.806_247_096_36_f64;
        return Some((-0.17 + 5.0 * (earth.norm() / au_per_parsec).log10(), 1.0));
    }
    let (hc, gc) = if body == Body::Moon {
        let geo = moon::geocentric(time.tt);
        (earth + geo, geo)
    } else {
        let helio = heliocentric(body, time.tt)?;
        (helio, helio - earth)
    };
    let distance_term = hc.norm() * gc.norm();
    let cosine = (gc.dot(hc) / distance_term).clamp(-1.0, 1.0);
    let phase = cosine.acos();
    let phase_deg = phase.to_degrees();
    let mag = match body {
        Body::Moon => {
            -12.717
                + 1.49 * phase
                + 0.0431 * phase.powi(4)
                + 5.0 * (distance_term / (385_000.6 / KM_PER_AU)).log10()
        }
        Body::Saturn => {
            let Vec3([x, y, z]) = earth_rotation::true_ecliptic(gc, time.tt);
            let lat = z.atan2(x.hypot(y));
            let lon = y.atan2(x);
            let (sin_i, cos_i) = 28.06_f64.to_radians().sin_cos();
            let node = (169.51 + 3.82e-5 * time.tt).to_radians();
            let tilt = (lat.sin() * cos_i - lat.cos() * sin_i * (lon - node).sin()).abs();
            -9.0 + 0.044 * phase_deg + tilt * (-2.6 + 1.2 * tilt) + 5.0 * distance_term.log10()
        }
        _ => {
            let [constant, linear, quadratic, cubic] = match body {
                Body::Mercury => [-0.60, 4.98, -4.88, 3.02],
                Body::Venus if phase_deg < 163.6 => [-4.47, 1.03, 0.57, 0.13],
                Body::Venus => [0.98, -1.02, 0.0, 0.0],
                Body::Mars => [-1.52, 1.60, 0.0, 0.0],
                Body::Jupiter => [-9.40, 0.50, 0.0, 0.0],
                Body::Uranus => [-7.19, 0.25, 0.0, 0.0],
                Body::Neptune => [-6.87, 0.0, 0.0, 0.0],
                Body::Pluto => [-1.0, 4.0, 0.0, 0.0],
                _ => return None,
            };
            let fraction = phase_deg / 100.0;
            constant
                + fraction * (linear + fraction * (quadratic + fraction * cubic))
                + 5.0 * distance_term.log10()
        }
    };
    Some((mag, 1.0_f64.midpoint(cosine)))
}

#[allow(clippy::many_single_char_names)] // Match the conventional L1.2 elements from ELEM2PV.
fn jupiter_moon(index: usize, tt: f64) -> Vec3 {
    let model = &JOVIAN[index];
    let t = tt + 18_262.5;
    let sum = |terms: Series, trig: fn(f64) -> f64| -> f64 {
        terms
            .iter()
            .map(|[amp, phase, f]| amp * trig(phase + t * f))
            .sum()
    };
    let axis = sum(model.axis, f64::cos);
    let lon = (model.longitude[0] + t * model.longitude[1] + sum(model.longitude_terms, f64::sin))
        .rem_euclid(TAU);
    let k = sum(model.eccentricity, f64::cos);
    let h = sum(model.eccentricity, f64::sin);
    let q = sum(model.inclination, f64::cos);
    let p = sum(model.inclination, f64::sin);
    let mut anomaly = lon + k * lon.sin() - h * lon.cos();
    for _ in 0..16 {
        let (sin, cos) = anomaly.sin_cos();
        let correction = (lon - anomaly + k * sin - h * cos) / (1.0 - k * cos - h * sin);
        anomaly += correction;
        if correction.abs() < 1.0e-12 {
            break;
        }
    }
    let (sin, cos) = anomaly.sin_cos();
    let dle = h * cos - k * sin;
    let psi = 1.0 / (1.0 + (1.0 - k * k - h * h).sqrt());
    let x1 = axis * (cos - k - psi * h * dle);
    let y1 = axis * (sin - h + psi * k * dle);
    let pq = 2.0 * p * q;
    let x = x1 * (1.0 - 2.0 * p * p) + y1 * pq;
    let y = x1 * pq + y1 * (1.0 - 2.0 * q * q);
    let z = (q * y1 - x1 * p) * 2.0 * (1.0 - q * q - p * p).sqrt();
    Vec3([
        0.999_432_765_338_654 * x + 0.030_395_942_890_628_5 * y - 0.014_499_455_966_335_3 * z,
        -0.033_677_107_469_764_1 * x + 0.902_057_912_352_809 * y - 0.430_299_169_409_101 * z,
        0.430_543_388_542_295 * y + 0.902_569_881_273_754 * z,
    ])
}
