// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in annual and diurnal stellar aberration for catalogue directions.

use ferrosky_core::coords::{Epoch, Equatorial, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use crate::ephem::observer_velocity_in_c;

/// Apparent direction in J2000 axes as seen by the moving terrestrial observer.
///
/// The observer velocity combines the existing terrestrial rotation and heliocentric
/// Earth ephemeris. This corrects direction only. Apply the observing-frame rotation
/// and atmospheric refraction separately.
#[must_use]
pub fn catalog_to_apparent(coordinates: Equatorial, site: &Site, at: Timestamp) -> Equatorial {
    aberrate(
        crate::transform(coordinates, Epoch::J2000, at),
        observer_velocity_in_c(at, site),
    )
}

/// Remove stellar aberration from an apparent direction in J2000 axes.
#[must_use]
pub fn apparent_to_catalog(coordinates: Equatorial, site: &Site, at: Timestamp) -> Equatorial {
    aberrate(
        coordinates,
        observer_velocity_in_c(at, site).map(|component| -component),
    )
}

fn aberrate(coordinates: Equatorial, velocity: [f64; 3]) -> Equatorial {
    let (sin_ra, cos_ra) = coordinates.ra.rad().sin_cos();
    let (sin_dec, cos_dec) = coordinates.dec.rad().sin_cos();
    let direction = [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec];
    let speed_squared: f64 = velocity.iter().map(|component| component * component).sum();
    let inverse_lorentz = (1.0 - speed_squared).sqrt();
    let radial_velocity: f64 = direction.iter().zip(velocity).map(|(p, v)| p * v).sum();
    // The Lorentz transformation of a photon direction. Its common denominator
    // cancels when taking the angular coordinates of the resulting vector.
    let velocity_weight = 1.0 + radial_velocity / (1.0 + inverse_lorentz);
    let [x, y, z] = std::array::from_fn(|axis| {
        direction[axis] * inverse_lorentz + velocity[axis] * velocity_weight
    });
    Equatorial {
        ra: Angle::from_rad(y.atan2(x)).wrap_0_360(),
        dec: Angle::from_rad(z.atan2(x.hypot(y))),
        epoch: Epoch::J2000,
    }
}
