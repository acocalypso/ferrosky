// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/TPAPAVM.cs (PolarErrorDetermination)

//! Three-point determination of the physical right ascension axis.

use ferrosky_astrometry::Atmosphere;
use ferrosky_core::{
    coords::{Horizontal, Site},
    units::Angle,
};

use super::{
    position::{Position, ReferenceFrame},
    refraction::RefractionParameters,
    vector3::Vector3,
};

/// Declination range between the points above which the mount did not move about one axis only.
pub const DECLINATION_SPREAD_LARGE_ARCSEC: f64 = 2.0;

/// Signed TPPA error components in the mount's adjustment axes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PolarError {
    /// Azimuth error as an angle about the vertical axis.
    pub azimuth: Angle,
    /// Altitude error, positive north of the ideal pole in either hemisphere.
    pub altitude: Angle,
}

impl PolarError {
    /// Quadrature sum of the altitude and azimuth error components.
    #[must_use]
    pub fn total(self) -> Angle {
        Angle::from_rad(self.altitude.rad().hypot(self.azimuth.rad()))
    }

    /// Whether the total exceeds two degrees and is at most ten degrees.
    #[must_use]
    pub fn is_large(self) -> bool {
        let total = self.total().deg();
        total > 2.0 && total <= 10.0
    }

    /// Whether the total exceeds ten degrees.
    #[must_use]
    pub fn is_huge(self) -> bool {
        self.total().deg() > 10.0
    }
}

/// Geometry cannot produce a usable axis from the input measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeterminationError {
    /// The three measured directions do not define a finite plane normal.
    #[error("the three measured directions do not define a plane")]
    Degenerate,
    /// The observing latitude is not finite or lies outside the geographic range.
    #[error("observing latitude must be in -90 to 90 degrees")]
    InvalidLatitude,
}

/// The initial three-point solve and its reference field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolarErrorDetermination {
    /// Site at which the three directions were observed.
    pub site: Site,
    /// The plate-solved reference field retained for live correction.
    pub reference_frame: ReferenceFrame,
    /// Original measurements, in acquisition order.
    pub positions: [Position; 3],
    /// Axis of the mount determined from the plane normal.
    pub axis: Position,
    /// Initial error measured from the true or refracted pole.
    pub initial: PolarError,
    /// Range in declination between the three positions, in arcseconds.
    pub declination_spread_arcsec: f64,
}

impl PolarErrorDetermination {
    /// Recover the axis from the plane through three measured directions.
    ///
    /// When `correct_for_refraction` is false, compare the axis to the refracted pole.
    pub fn new(
        reference_frame: ReferenceFrame,
        positions: [Position; 3],
        site: Site,
        refraction: RefractionParameters,
        correct_for_refraction: bool,
        declination_spread_arcsec: f64,
    ) -> Result<Self, DeterminationError> {
        let latitude = site.latitude.deg();
        if !(-90.0..=90.0).contains(&latitude) {
            return Err(DeterminationError::InvalidLatitude);
        }
        let [first, second, third] = positions;
        let mut normal = Vector3::plane_normal(first.vector, second.vector, third.vector)
            .ok_or(DeterminationError::Degenerate)?;
        let northern = latitude > 0.0;
        if (northern && normal.x < 0.0) || (!northern && normal.x > 0.0) {
            normal = normal * -1.0;
        }
        let axis = Position::from_vector(normal);
        let initial = axis_error(&axis, &site, refraction, correct_for_refraction);
        Ok(Self {
            site,
            reference_frame,
            positions,
            axis,
            initial,
            declination_spread_arcsec,
        })
    }

    /// Whether the pole is in the northern half of the local horizon.
    #[must_use]
    pub fn northern(self) -> bool {
        self.site.latitude.rad() > 0.0
    }

    /// Whether the measured declination spread exceeds two arcseconds.
    #[must_use]
    pub fn declination_spread_large(self) -> bool {
        self.declination_spread_arcsec > DECLINATION_SPREAD_LARGE_ARCSEC
    }

    /// Whether the initial total exceeds two degrees and is at most ten degrees.
    #[must_use]
    pub fn initial_error_large(self) -> bool {
        self.initial.is_large()
    }

    /// Whether the initial total exceeds ten degrees.
    #[must_use]
    pub fn initial_error_huge(self) -> bool {
        self.initial.is_huge()
    }

    /// Compute the current field's horizontal position and proximity to east or west.
    #[must_use]
    pub fn correction_field(
        self,
        current: ReferenceFrame,
        refraction: RefractionParameters,
    ) -> CorrectionField {
        let horizontal = current.to_horizontal(&self.site, refraction.atmosphere());
        let azimuth = horizontal.az;
        let east = (azimuth - Angle::from_deg(90.0)).wrap_pm180().deg().abs();
        let west = (azimuth - Angle::from_deg(270.0)).wrap_pm180().deg().abs();
        CorrectionField {
            horizontal,
            distance_to_east_west_deg: east.min(west),
        }
    }

    /// Apply azimuth then altitude rotations to the initial reference field.
    ///
    /// Use the current exposure time for the sky projection so tracking between solved
    /// exposures does not move the correction overlay.
    #[must_use]
    pub fn destination(
        self,
        current: ReferenceFrame,
        azimuth_rotation: Angle,
        altitude_rotation: Angle,
    ) -> Horizontal {
        let reference = ReferenceFrame {
            coordinates: self.reference_frame.coordinates,
            ..current
        };
        let direction =
            Vector3::from_horizontal(reference.to_horizontal(&self.site, Atmosphere::VACUUM));
        let vertical = Vector3::new(0.0, 0.0, 1.0);
        let altitude_axis = Vector3::new(0.0, 1.0, 0.0).rotate(vertical, azimuth_rotation);
        direction
            .rotate(vertical, azimuth_rotation)
            .rotate(altitude_axis, altitude_rotation)
            .to_horizontal()
    }
}

/// Current correction field relative to potentially ill-conditioned east/west geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CorrectionField {
    /// Observed altitude and azimuth.
    pub horizontal: Horizontal,
    /// Smallest azimuth distance to east or west, in degrees.
    pub distance_to_east_west_deg: f64,
}

impl CorrectionField {
    /// Whether the field lies within five degrees of due east or west.
    #[must_use]
    pub fn near_east_west(self) -> bool {
        self.distance_to_east_west_deg <= 5.0
    }
}

/// Offset of an axis from the celestial pole, or from the refracted one when
/// `correct_for_refraction` is false.
pub(super) fn axis_error(
    axis: &Position,
    site: &Site,
    refraction: RefractionParameters,
    correct_for_refraction: bool,
) -> PolarError {
    let latitude = site.latitude.deg();
    let mut pole = Angle::from_deg(latitude.abs());
    if !correct_for_refraction {
        pole = refraction.atmosphere().observed_altitude(pole);
    }
    let (altitude, azimuth) = if latitude > 0.0 {
        (axis.horizontal.alt - pole, axis.horizontal.az)
    } else {
        (
            pole - axis.horizontal.alt,
            axis.horizontal.az + Angle::from_deg(180.0),
        )
    };
    PolarError {
        azimuth: signed_angle(azimuth),
        altitude,
    }
}

fn signed_angle(angle: Angle) -> Angle {
    // TPPA preserves an exact positive 180 degrees rather than wrapping it to -180.
    let degrees = angle.deg().rem_euclid(360.0);
    Angle::from_deg(if degrees > 180.0 {
        degrees - 360.0
    } else {
        degrees
    })
}
