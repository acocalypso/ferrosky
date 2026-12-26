// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/TPAPAVM.cs (Position)

//! Timestamped plate-solve coordinates and horizontal geometry.

use ferrosky_astrometry::{
    Atmosphere,
    aberration::{apparent_to_catalog, catalog_to_apparent},
    sidereal::Astrometry,
    to_observed_horizontal,
};
use ferrosky_core::{
    coords::{Epoch, Equatorial, Horizontal, Site},
    units::Angle,
};
use jiff::Timestamp;

use super::vector3::Vector3;

/// Plate-solved field center and its observing instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReferenceFrame {
    /// Right ascension and declination, with their coordinate epoch.
    pub coordinates: Equatorial,
    /// Exposure instant used for the field center.
    pub at: Timestamp,
    /// Earth orientation correction UT1 minus UTC, in seconds.
    pub dut1_s: f64,
}

impl ReferenceFrame {
    /// Convert the solved center to observed horizontal coordinates.
    #[must_use]
    pub fn to_horizontal(self, site: &Site, atmosphere: Atmosphere) -> Horizontal {
        let apparent = catalog_to_apparent(self.coordinates, site, self.at);
        to_observed_horizontal(apparent, site, self.at, self.dut1_s, atmosphere)
    }
}

/// The same direction in horizontal and Cartesian form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    /// Altitude and azimuth.
    pub horizontal: Horizontal,
    /// Vector in the north-west-up frame.
    pub vector: Vector3,
}

impl Position {
    /// Construct from observed horizontal coordinates.
    #[must_use]
    pub fn from_horizontal(horizontal: Horizontal) -> Self {
        Self {
            horizontal,
            vector: Vector3::from_horizontal(horizontal),
        }
    }

    /// Construct from a Cartesian vector.
    #[must_use]
    pub fn from_vector(vector: Vector3) -> Self {
        Self {
            horizontal: vector.to_horizontal(),
            vector,
        }
    }

    /// Construct from an equatorial plate-solve center at the given instant.
    #[must_use]
    pub fn from_equatorial(
        coordinates: Equatorial,
        site: &Site,
        at: Timestamp,
        dut1_s: f64,
        atmosphere: Atmosphere,
    ) -> Self {
        let frame = ReferenceFrame {
            coordinates,
            at,
            dut1_s,
        };
        Self::from_horizontal(frame.to_horizontal(site, atmosphere))
    }
}

/// Convert observed horizontal coordinates back into J2000 coordinates for projection.
///
/// This inverts the same site rotation and refraction used by `ReferenceFrame::to_horizontal`.
#[must_use]
pub fn equatorial_from_horizontal(
    horizontal: Horizontal,
    site: &Site,
    at: Timestamp,
    dut1_s: f64,
    atmosphere: Atmosphere,
) -> Equatorial {
    let geometric = Horizontal {
        alt: geometric_altitude(horizontal.alt, atmosphere),
        az: horizontal.az,
    };
    let north_west_up = Vector3::from_horizontal(geometric);
    let (sin_lat, cos_lat) = site.latitude.rad().sin_cos();
    let dec = Angle::from_rad(
        (sin_lat * north_west_up.z + cos_lat * north_west_up.x)
            .clamp(-1.0, 1.0)
            .asin(),
    );
    let hour_angle = Angle::from_rad(
        north_west_up
            .y
            .atan2(cos_lat * north_west_up.z - sin_lat * north_west_up.x),
    );
    let astrometry = Astrometry::new(at, dut1_s);
    let ra = (astrometry.local_sidereal_time(site.longitude) - hour_angle).wrap_0_360();
    let apparent = astrometry.transform(
        Equatorial {
            ra,
            dec,
            epoch: Epoch::JNow,
        },
        Epoch::J2000,
    );
    apparent_to_catalog(apparent, site, at)
}

fn geometric_altitude(observed: Angle, atmosphere: Atmosphere) -> Angle {
    if atmosphere == Atmosphere::VACUUM || observed.rad() <= 0.0 {
        return observed;
    }
    // ERFA bends altitude toward the zenith. Above the geometric horizon, solve for the
    // input altitude that gives the supplied observed altitude using a bounded search.
    let (mut lower, mut upper) = (0.0_f64, observed.rad());
    for _ in 0..44 {
        let mid = lower.midpoint(upper);
        if atmosphere.observed_altitude(Angle::from_rad(mid)).rad() < observed.rad() {
            lower = mid;
        } else {
            upper = mid;
        }
    }
    Angle::from_rad(lower.midpoint(upper))
}
