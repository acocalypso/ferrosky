// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/TPAPAVM.cs (BuildErrorDetailComputation, ErrorDetail)

//! Pixel-space visualization of the altitude and azimuth corrections.

use ferrosky_astrometry::Atmosphere;
use ferrosky_core::{coords::Equatorial, units::Angle};

use super::{
    determination::{PolarError, PolarErrorDetermination},
    position::{ReferenceFrame, equatorial_from_horizontal},
};

/// Correction parallelogram in image pixels with origin at the reference star.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ErrorDetail {
    /// Origin of the correction.
    pub origin: [f64; 2],
    /// Altitude-only corner.
    pub altitude: [f64; 2],
    /// Azimuth-only corner.
    pub azimuth: [f64; 2],
    /// Combined destination.
    pub total: [f64; 2],
}

impl ErrorDetail {
    /// Return the four corners in drawing order.
    #[must_use]
    pub fn rectangle(self) -> [[f64; 2]; 4] {
        [self.origin, self.altitude, self.total, self.azimuth]
    }

    /// Translate every corner by a pixel offset.
    pub fn shift(&mut self, delta: [f64; 2]) {
        self.origin = add(self.origin, delta);
        self.altitude = add(self.altitude, delta);
        self.azimuth = add(self.azimuth, delta);
        self.total = add(self.total, delta);
    }
}

/// Original and current TPPA legacy correction overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ErrorDetails {
    /// Overlay projected at the initial alignment error.
    pub initial: ErrorDetail,
    /// Remaining correction anchored at the latest reference-star position.
    pub current: ErrorDetail,
    /// Legacy estimate from ratios of the original and remaining correction lengths.
    pub estimate: PolarError,
}

/// Project the TPPA legacy correction for the current frame into image pixels.
///
/// The projection callback maps equatorial J2000 directions to the current image. Parallel
/// or invalid projected axes yield no overlay.
pub fn legacy_error_details(
    determination: &PolarErrorDetermination,
    current: ReferenceFrame,
    reference_star: [f64; 2],
    center: [f64; 2],
    mut project: impl FnMut(Equatorial) -> Option<[f64; 2]>,
) -> Option<ErrorDetails> {
    let projection = project(determination.reference_frame.coordinates)?;
    let offset = scale(sub(center, projection), 2.0);
    let origin = add(projection, offset);
    let azimuth = Angle::from_rad(-determination.initial.azimuth.rad());
    let altitude = Angle::from_rad(-determination.initial.altitude.rad());

    let mut destination = |azimuth_rotation, altitude_rotation| {
        let horizontal = determination.destination(current, azimuth_rotation, altitude_rotation);
        let coordinates = equatorial_from_horizontal(
            horizontal,
            &determination.site,
            current.at,
            current.dut1_s,
            Atmosphere::VACUUM,
        );
        project(coordinates).map(|pixel| add(pixel, offset))
    };
    let total = destination(azimuth, altitude)?;
    let azimuth = destination(azimuth, Angle::ZERO)?;
    let altitude = destination(Angle::ZERO, altitude)?;
    let current_azimuth = intersect(center, sub(azimuth, origin), azimuth, sub(total, azimuth))?;
    let current_altitude = intersect(
        center,
        sub(altitude, origin),
        altitude,
        sub(total, altitude),
    )?;
    let estimate = PolarError {
        azimuth: correction_ratio(
            determination.initial.azimuth,
            sub(azimuth, origin),
            sub(current_azimuth, center),
            sub(total, altitude),
            sub(total, current_altitude),
        ),
        altitude: correction_ratio(
            determination.initial.altitude,
            sub(altitude, origin),
            sub(current_altitude, center),
            sub(total, azimuth),
            sub(total, current_azimuth),
        ),
    };

    let mut initial = ErrorDetail {
        origin,
        altitude,
        azimuth,
        total,
    };
    let mut current = ErrorDetail {
        origin: center,
        altitude: current_altitude,
        azimuth: current_azimuth,
        total,
    };
    let shift = sub(reference_star, center);
    initial.shift(shift);
    current.shift(shift);
    Some(ErrorDetails {
        initial,
        current,
        estimate,
    })
}

fn correction_ratio(
    original_error: Angle,
    original_segment: [f64; 2],
    current_segment: [f64; 2],
    original_direction: [f64; 2],
    remaining_direction: [f64; 2],
) -> Angle {
    let sign = if original_direction[0] * remaining_direction[0]
        + original_direction[1] * remaining_direction[1]
        > 0.0
    {
        1.0
    } else {
        -1.0
    };
    let original_length = original_segment[0].hypot(original_segment[1]);
    let current_length = current_segment[0].hypot(current_segment[1]);
    Angle::from_rad(original_error.rad() * sign * current_length / original_length)
}

fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn scale(a: [f64; 2], factor: f64) -> [f64; 2] {
    [a[0] * factor, a[1] * factor]
}

fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn intersect(
    first: [f64; 2],
    first_direction: [f64; 2],
    second: [f64; 2],
    second_direction: [f64; 2],
) -> Option<[f64; 2]> {
    let determinant = cross(first_direction, second_direction);
    if !determinant.is_finite() || determinant.abs() < 1e-12 {
        return None;
    }
    let t = cross(sub(second, first), second_direction) / determinant;
    let pixel = add(first, scale(first_direction, t));
    pixel.iter().all(|value| value.is_finite()).then_some(pixel)
}
