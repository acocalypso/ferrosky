// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/comets.js

//! Universal-variable propagation of Minor Planet Center comet elements.

use ferrosky_core::coords::{Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use super::ae::{Time, Vec3, earth, observer, valid_site};

const SQRT_SOLAR_MU: f64 = 0.017_202_098_95;
const SOLAR_MU: f64 = SQRT_SOLAR_MU * SQRT_SOLAR_MU;
const LIGHT_DAYS_PER_AU: f64 = 499.004_783_836 / 86_400.0;

/// Orbit and photometric parameters for one comet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CometElements {
    /// Perihelion time in days since J2000 TT.
    pub perihelion_tt: f64,
    /// Perihelion distance in astronomical units.
    pub q_au: f64,
    /// Orbital eccentricity, including elliptical, parabolic and hyperbolic solutions.
    pub eccentricity: f64,
    /// Argument of perihelion measured in the orbital plane.
    pub argument_perihelion: Angle,
    /// Longitude of ascending node in the J2000 ecliptic.
    pub ascending_node: Angle,
    /// Inclination to the J2000 ecliptic.
    pub inclination: Angle,
    /// Absolute visual magnitude.
    pub absolute_magnitude: Option<f64>,
    /// Photometric slope.
    pub slope: Option<f64>,
}

impl CometElements {
    /// Whether the elements can be propagated: finite values, positive perihelion distance and
    /// non-negative eccentricity (the Atlas `validateCometElements` rules).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [
            self.perihelion_tt,
            self.q_au,
            self.eccentricity,
            self.argument_perihelion.rad(),
            self.ascending_node.rad(),
            self.inclination.rad(),
        ]
        .iter()
        .all(|value| value.is_finite())
            && self.q_au > 0.0
            && self.eccentricity >= 0.0
    }
}

/// Coordinates in the comet's orbital plane, relative to the Sun.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitalPosition {
    /// Axis toward perihelion.
    pub x_au: f64,
    /// Transverse axis, positive in the direction of travel at perihelion.
    pub y_au: f64,
    /// Heliocentric distance.
    pub distance_au: f64,
}

/// Apparent comet coordinates and brightness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CometPosition {
    /// Apparent J2000 equatorial coordinates.
    pub equatorial: Equatorial,
    /// Observer-to-comet distance in astronomical units.
    pub distance_au: f64,
    /// Sun-to-comet distance in astronomical units.
    pub heliocentric_distance_au: f64,
    /// Visual magnitude, when both photometric parameters are available.
    pub magnitude: Option<f64>,
}

fn stumpff(z: f64) -> (f64, f64) {
    if z > 1e-8 {
        let root = z.sqrt();
        ((1.0 - root.cos()) / z, (root - root.sin()) / root.powi(3))
    } else if z < -1e-8 {
        let root = (-z).sqrt();
        (
            (root.cosh() - 1.0) / -z,
            (root.sinh() - root) / root.powi(3),
        )
    } else {
        (
            0.5 - z / 24.0 + z * z / 720.0,
            1.0 / 6.0 - z / 120.0 + z * z / 5040.0,
        )
    }
}

/// Propagate elliptical, parabolic or hyperbolic perihelion elements to the given TT day.
///
/// Returns `None` for invalid elements or an orbit outside the solver's numerical range.
#[must_use]
pub fn propagate_comet(elements: &CometElements, tt: f64) -> Option<OrbitalPosition> {
    let q = elements.q_au;
    let eccentricity = elements.eccentricity;
    let delta = tt - elements.perihelion_tt;
    if !q.is_finite()
        || q <= 0.0
        || !eccentricity.is_finite()
        || eccentricity < 0.0
        || !delta.is_finite()
    {
        return None;
    }
    if delta == 0.0 {
        return Some(OrbitalPosition {
            x_au: q,
            y_au: 0.0,
            distance_au: q,
        });
    }
    let target = SQRT_SOLAR_MU * delta.abs();
    let alpha = (1.0 - eccentricity) / q;
    let equation = |chi: f64| {
        let (c, s) = stumpff(alpha * chi * chi);
        (
            eccentricity * chi.powi(3) * s + q * chi - target,
            eccentricity * chi * chi * c + q,
        )
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..128 {
        if equation(high).0 >= 0.0 {
            break;
        }
        high *= 2.0;
    }
    if equation(high).0.is_nan() || equation(high).0 < 0.0 {
        return None;
    }
    let mut chi = f64::midpoint(low, high);
    for _ in 0..80 {
        let (residual, derivative) = equation(chi);
        if residual.abs() < 1e-13 {
            break;
        }
        if residual > 0.0 {
            high = chi;
        } else {
            low = chi;
        }
        let newton = chi - residual / derivative;
        chi = if newton > low && newton < high {
            newton
        } else {
            f64::midpoint(low, high)
        };
    }
    if !equation(chi).0.is_finite() {
        return None;
    }
    chi *= delta.signum();
    let (stumpff_c, stumpff_s) = stumpff(alpha * chi * chi);
    let radial = 1.0 - chi * chi / q * stumpff_c;
    let transverse = delta - chi.powi(3) / SQRT_SOLAR_MU * stumpff_s;
    let x_au = q * radial;
    let y_au = transverse * (SOLAR_MU * (1.0 + eccentricity) / q).sqrt();
    let distance_au = x_au.hypot(y_au);
    distance_au.is_finite().then_some(OrbitalPosition {
        x_au,
        y_au,
        distance_au,
    })
}

fn heliocentric(elements: &CometElements, position: OrbitalPosition) -> Vec3 {
    let (sin_arg, cos_arg) = elements.argument_perihelion.rad().sin_cos();
    let (sin_node, cos_node) = elements.ascending_node.rad().sin_cos();
    let (sin_inc, cos_inc) = elements.inclination.rad().sin_cos();
    let along = cos_arg * position.x_au - sin_arg * position.y_au;
    let across = sin_arg * position.x_au + cos_arg * position.y_au;
    let ecliptic = Vec3([
        cos_node * along - sin_node * cos_inc * across,
        sin_node * along + cos_node * cos_inc * across,
        sin_inc * across,
    ]);
    let (sin_obl, cos_obl) = 23.439_291_111_f64.to_radians().sin_cos();
    let Vec3([x, y, z]) = ecliptic;
    Vec3([x, y * cos_obl - z * sin_obl, y * sin_obl + z * cos_obl])
}

/// Compute apparent comet coordinates, geocentric when no observing site is supplied.
#[must_use]
pub fn comet_position(
    elements: &CometElements,
    at: Timestamp,
    site: Option<&Site>,
) -> Option<CometPosition> {
    if site.is_some_and(|value| !valid_site(value)) {
        return None;
    }
    let now = Time::at(at);
    let location = earth(now.tt) + site.map_or(Vec3::ZERO, |site| observer(now, site));
    let mut emission = now.tt;
    let mut relative = Vec3::ZERO;
    let mut heliocentric_distance_au = 0.0;
    for _ in 0..3 {
        let orbit = propagate_comet(elements, emission)?;
        relative = heliocentric(elements, orbit) - location;
        heliocentric_distance_au = orbit.distance_au;
        emission = now.tt - relative.norm() * LIGHT_DAYS_PER_AU;
    }
    let distance_au = relative.norm();
    let magnitude = elements
        .absolute_magnitude
        .zip(elements.slope)
        .map(|(h, g)| h + 5.0 * distance_au.log10() + 2.5 * g * heliocentric_distance_au.log10())
        .filter(|value| value.is_finite());
    Some(CometPosition {
        equatorial: relative.equatorial()?,
        distance_au,
        heliocentric_distance_au,
        magnitude,
    })
}
