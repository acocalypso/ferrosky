// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Directions and small steps on the celestial sphere, exact also next to the pole.

use ferrosky_core::coords::Equatorial;
use ferrosky_core::units::Angle;

/// The point `distance` along the great circle that leaves `origin` at `bearing` (east of north).
#[must_use]
pub fn along(origin: Equatorial, bearing: Angle, distance: Angle) -> Equatorial {
    let (sin_dec, cos_dec) = origin.dec.rad().sin_cos();
    let (sin_bearing, cos_bearing) = bearing.rad().sin_cos();
    let (sin, cos) = distance.rad().sin_cos();
    // Components towards the meridian of the origin on the equator, east of it and the pole.
    let x = cos_dec * cos - sin_dec * sin * cos_bearing;
    let y = sin * sin_bearing;
    let z = sin_dec * cos + cos_dec * sin * cos_bearing;
    Equatorial {
        ra: (origin.ra + Angle::from_rad(y.atan2(x))).wrap_0_360(),
        dec: Angle::from_rad(z.atan2(x.hypot(y))),
        epoch: origin.epoch,
    }
}

/// Direction from `from` to `to`, east of north. Both need the same epoch.
#[must_use]
pub fn bearing(from: Equatorial, to: Equatorial) -> Angle {
    let (sin_ra, cos_ra) = (to.ra - from.ra).rad().sin_cos();
    let (sin_from, cos_from) = from.dec.rad().sin_cos();
    let (sin_to, cos_to) = to.dec.rad().sin_cos();
    let east = sin_ra * cos_to;
    let north = cos_from * sin_to - sin_from * cos_to * cos_ra;
    Angle::from_rad(east.atan2(north)).wrap_0_360()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::coords::Epoch;

    #[test]
    fn a_step_arrives_at_its_bearing_also_across_the_pole() {
        for dec in [-89.95, -30.0, 0.0, 60.0, 89.95] {
            for degrees in [0.0, 35.0, 170.0, 300.0] {
                let origin = Equatorial {
                    ra: Angle::from_deg(350.0),
                    dec: Angle::from_deg(dec),
                    epoch: Epoch::J2000,
                };
                let there = along(origin, Angle::from_deg(degrees), Angle::from_deg(0.2));
                let back = (bearing(origin, there) - Angle::from_deg(degrees)).wrap_pm180();
                assert!(back.arcsec().abs() < 1e-4, "{dec} {degrees}: {back:?}");
            }
        }
        let pole = along(
            Equatorial {
                ra: Angle::from_deg(10.0),
                dec: Angle::from_deg(89.9),
                epoch: Epoch::J2000,
            },
            Angle::ZERO,
            Angle::from_deg(0.2),
        );
        assert!((pole.ra.deg() - 190.0).abs() < 1e-6 && (pole.dec.deg() - 89.9).abs() < 1e-9);
    }
}
