// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/coordinates.js

//! Geometric sky-view coordinate helpers shared with the Celestia Atlas viewer: ICRS/J2000
//! frames, equatorial/horizontal conversion without refraction, hour angle geometry, panning,
//! pinch zoom and custom horizon profiles.
//!
//! Horizontal coordinates are north-zero, east-positive azimuth and geometric altitude. They
//! follow Astronomy Engine's `EQJ_HOR` rotation (UTC is treated as UT1). For observed
//! (refracted, DUT1-aware) positions use [`crate::to_observed_horizontal`] instead.

use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use crate::ephem::equator_j2000_to_horizon;

/// Transpose of the IAU SOFA 2023-10-11 `iauFk5hip` matrix: ICRS axes into FK5 J2000 axes.
const ICRS_TO_J2000: [[f64; 3]; 3] = [
    [
        0.999_999_999_999_992_9,
        -0.000_000_111_022_330_845_874_64,
        -0.000_000_044_118_050_336_569_62,
    ],
    [
        0.000_000_111_022_335_102_291_97,
        0.999_999_999_999_989_2,
        0.000_000_096_477_920_091_751_74,
    ],
    [
        0.000_000_044_118_039_625_365_58,
        -0.000_000_096_477_924_989_841_42,
        0.999_999_999_999_994_3,
    ],
];

/// Invalid input to a coordinate helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CoordinateError {
    /// A value was NaN or infinite.
    #[error("{0} must be finite")]
    NotFinite(&'static str),
    /// A value was outside its legal range.
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    /// A positive value was required.
    #[error("{0} must be positive")]
    NotPositive(&'static str),
    /// The ephemeris could not provide a rotation for the site.
    #[error("invalid observing site")]
    InvalidSite,
}

/// Equatorial reference frame accepted by command-producing coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EquatorialFrame {
    /// International Celestial Reference System.
    Icrs,
    /// FK5 mean equator and equinox of J2000.0.
    J2000,
}

/// Equatorial coordinates tagged with an explicit frame, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EquatorialCoordinates {
    /// Right ascension, degrees.
    pub ra_deg: f64,
    /// Declination, degrees.
    pub dec_deg: f64,
    /// Reference frame.
    pub frame: EquatorialFrame,
}

/// Geometric horizontal coordinates in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalCoordinates {
    /// Azimuth, north zero and east positive.
    pub azimuth_deg: f64,
    /// Altitude above the geometric horizon.
    pub altitude_deg: f64,
}

/// West-positive hour angle and declination, degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HourAngleDeclination {
    /// Hour angle in `[-180, 180]`.
    pub hour_angle_deg: f64,
    /// Declination.
    pub declination_deg: f64,
}

/// One sample of a custom horizon profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizonPoint {
    /// Azimuth, degrees; samples must be sorted ascending.
    pub azimuth_deg: f64,
    /// Horizon altitude at that azimuth, degrees.
    pub altitude_deg: f64,
}

/// Wrap an angle into `[0, 360)` degrees.
#[must_use]
pub fn normalize_degrees(value: f64) -> f64 {
    if (0.0..360.0).contains(&value) {
        value
    } else {
        value.rem_euclid(360.0)
    }
}

fn finite(value: f64, name: &'static str) -> Result<f64, CoordinateError> {
    value
        .is_finite()
        .then_some(value)
        .ok_or(CoordinateError::NotFinite(name))
}

fn latitude(value: f64) -> Result<f64, CoordinateError> {
    finite(value, "latitude")?;
    if (-90.0..=90.0).contains(&value) {
        Ok(value)
    } else {
        Err(CoordinateError::OutOfRange("latitude"))
    }
}

/// Validate equatorial coordinates and wrap right ascension into `[0, 360)`.
///
/// # Errors
/// Fails for non-finite values or a declination outside `[-90, 90]`.
pub fn validate_equatorial(
    value: EquatorialCoordinates,
) -> Result<EquatorialCoordinates, CoordinateError> {
    finite(value.ra_deg, "right ascension")?;
    finite(value.dec_deg, "declination")?;
    if !(-90.0..=90.0).contains(&value.dec_deg) {
        return Err(CoordinateError::OutOfRange("declination"));
    }
    Ok(EquatorialCoordinates {
        ra_deg: normalize_degrees(value.ra_deg),
        ..value
    })
}

/// Validate an observing site and wrap its east-positive longitude into `[-180, 180)`.
///
/// # Errors
/// Fails for non-finite values or a latitude outside `[-90, 90]`.
pub fn validate_observer(site: &Site) -> Result<Site, CoordinateError> {
    latitude(site.latitude.deg())?;
    let longitude = finite(site.longitude.deg(), "longitude")?;
    finite(site.elevation_m, "elevation")?;
    Ok(Site {
        latitude: site.latitude,
        longitude: Angle::from_deg((longitude + 180.0).rem_euclid(360.0) - 180.0),
        elevation_m: site.elevation_m,
    })
}

/// Julian date of a UTC instant (Unix-epoch arithmetic, no leap seconds).
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "millisecond counts are far below 2^53"
)]
pub fn julian_date(at: Timestamp) -> f64 {
    at.as_millisecond() as f64 / 86_400_000.0 + 2_440_587.5
}

/// Low-precision local sidereal angle in degrees (the Atlas's quick formula), east-positive
/// longitude in degrees.
#[must_use]
pub fn local_sidereal_degrees(at: Timestamp, longitude_deg: f64) -> f64 {
    normalize_degrees(
        280.460_618_37 + 360.985_647_366_29 * (julian_date(at) - 2_451_545.0) + longitude_deg,
    )
}

fn apply(matrix: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn apply_transposed(matrix: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| matrix[0][i] * v[0] + matrix[1][i] * v[1] + matrix[2][i] * v[2])
}

/// Rotate an equatorial vector between ICRS and FK5/J2000.
///
/// # Errors
/// Fails when a component is not finite.
pub fn transform_equatorial_vector_frame(
    vector: [f64; 3],
    from: EquatorialFrame,
    to: EquatorialFrame,
) -> Result<[f64; 3], CoordinateError> {
    if !vector.iter().all(|c| c.is_finite()) {
        return Err(CoordinateError::NotFinite("vector"));
    }
    Ok(match (from, to) {
        (EquatorialFrame::Icrs, EquatorialFrame::J2000) => apply(&ICRS_TO_J2000, vector),
        (EquatorialFrame::J2000, EquatorialFrame::Icrs) => apply_transposed(&ICRS_TO_J2000, vector),
        _ => vector,
    })
}

/// Convert west-positive hour angle and declination to geometric horizontal coordinates.
///
/// # Errors
/// Fails for non-finite input or a declination or latitude outside `[-90, 90]`.
pub fn hour_angle_to_horizontal(
    hour_angle_deg: f64,
    declination_deg: f64,
    latitude_deg: f64,
) -> Result<HorizontalCoordinates, CoordinateError> {
    finite(hour_angle_deg, "hour angle")?;
    finite(declination_deg, "declination")?;
    latitude(latitude_deg)?;
    if declination_deg.abs() > 90.0 {
        return Err(CoordinateError::OutOfRange("declination"));
    }
    let (sin_h, cos_h) = hour_angle_deg.to_radians().sin_cos();
    let (sin_d, cos_d) = declination_deg.to_radians().sin_cos();
    let (sin_l, cos_l) = latitude_deg.to_radians().sin_cos();
    let east = -cos_d * sin_h;
    let north = sin_d * cos_l - cos_d * cos_h * sin_l;
    let up = sin_d * sin_l + cos_d * cos_h * cos_l;
    Ok(HorizontalCoordinates {
        azimuth_deg: normalize_degrees(east.atan2(north).to_degrees()),
        altitude_deg: up.atan2(north.hypot(east)).to_degrees(),
    })
}

fn validate_horizontal(
    value: HorizontalCoordinates,
) -> Result<HorizontalCoordinates, CoordinateError> {
    finite(value.azimuth_deg, "azimuth")?;
    finite(value.altitude_deg, "altitude")?;
    if value.altitude_deg.abs() > 90.0 {
        return Err(CoordinateError::OutOfRange("altitude"));
    }
    Ok(HorizontalCoordinates {
        azimuth_deg: normalize_degrees(value.azimuth_deg),
        altitude_deg: value.altitude_deg,
    })
}

/// Inverse of [`hour_angle_to_horizontal`]; the hour angle is returned in `[-180, 180]`.
///
/// # Errors
/// Fails for invalid horizontal coordinates or latitude.
pub fn horizontal_to_hour_angle(
    horizontal: HorizontalCoordinates,
    latitude_deg: f64,
) -> Result<HourAngleDeclination, CoordinateError> {
    let target = validate_horizontal(horizontal)?;
    latitude(latitude_deg)?;
    let (sin_az, cos_az) = target.azimuth_deg.to_radians().sin_cos();
    let (sin_alt, cos_alt) = target.altitude_deg.to_radians().sin_cos();
    let (sin_l, cos_l) = latitude_deg.to_radians().sin_cos();
    let north = cos_alt * cos_az;
    let east = cos_alt * sin_az;
    let declination = (north * cos_l + sin_alt * sin_l).clamp(-1.0, 1.0).asin();
    let hour_angle = (-east).atan2(sin_alt * cos_l - north * sin_l);
    Ok(HourAngleDeclination {
        hour_angle_deg: hour_angle.to_degrees(),
        declination_deg: declination.to_degrees(),
    })
}

fn unit_vector(ra_deg: f64, dec_deg: f64) -> [f64; 3] {
    let (sin_ra, cos_ra) = ra_deg.to_radians().sin_cos();
    let (sin_dec, cos_dec) = dec_deg.to_radians().sin_cos();
    [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec]
}

/// Geometric (unrefracted) horizontal coordinates of an equatorial direction.
///
/// # Errors
/// Fails for invalid coordinates or site.
pub fn equatorial_to_horizontal(
    coordinates: EquatorialCoordinates,
    site: &Site,
    at: Timestamp,
) -> Result<HorizontalCoordinates, CoordinateError> {
    let target = validate_equatorial(coordinates)?;
    let site = validate_observer(site)?;
    let rotation = equator_j2000_to_horizon(at, &site).ok_or(CoordinateError::InvalidSite)?;
    let j2000 = transform_equatorial_vector_frame(
        unit_vector(target.ra_deg, target.dec_deg),
        target.frame,
        EquatorialFrame::J2000,
    )?;
    let [north, west, up] = apply(&rotation, j2000);
    Ok(HorizontalCoordinates {
        azimuth_deg: normalize_degrees((-west).atan2(north).to_degrees()),
        altitude_deg: up.atan2(north.hypot(west)).to_degrees(),
    })
}

/// Equatorial coordinates, in `frame`, of a geometric horizontal direction.
///
/// # Errors
/// Fails for invalid coordinates or site.
pub fn horizontal_to_equatorial(
    horizontal: HorizontalCoordinates,
    site: &Site,
    at: Timestamp,
    frame: EquatorialFrame,
) -> Result<EquatorialCoordinates, CoordinateError> {
    let site = validate_observer(site)?;
    let target = validate_horizontal(horizontal)?;
    let rotation = equator_j2000_to_horizon(at, &site).ok_or(CoordinateError::InvalidSite)?;
    let (sin_az, cos_az) = target.azimuth_deg.to_radians().sin_cos();
    let (sin_alt, cos_alt) = target.altitude_deg.to_radians().sin_cos();
    // x = north, y = west, z = up.
    let local = [cos_alt * cos_az, -cos_alt * sin_az, sin_alt];
    let j2000 = apply_transposed(&rotation, local);
    let [x, y, z] = transform_equatorial_vector_frame(j2000, EquatorialFrame::J2000, frame)?;
    validate_equatorial(EquatorialCoordinates {
        ra_deg: y.atan2(x).to_degrees(),
        dec_deg: z.atan2(x.hypot(y)).to_degrees(),
        frame,
    })
}

/// Pan a horizontal view by a pointer drag, in pixels; altitude is clamped to +-89.5 degrees.
///
/// # Errors
/// Fails when any input is not finite or the viewport height is not positive.
pub fn pan_horizontal_view(
    center: HorizontalCoordinates,
    delta_x: f64,
    delta_y: f64,
    fov_deg: f64,
    viewport_height: f64,
) -> Result<HorizontalCoordinates, CoordinateError> {
    for (value, name) in [
        (center.azimuth_deg, "azimuth"),
        (center.altitude_deg, "altitude"),
        (delta_x, "deltaX"),
        (delta_y, "deltaY"),
        (fov_deg, "fov"),
        (viewport_height, "viewport height"),
    ] {
        finite(value, name)?;
    }
    if viewport_height <= 0.0 {
        return Err(CoordinateError::NotPositive("viewport height"));
    }
    let degrees_per_pixel = fov_deg / viewport_height.max(280.0);
    Ok(HorizontalCoordinates {
        azimuth_deg: normalize_degrees(center.azimuth_deg - delta_x * degrees_per_pixel),
        altitude_deg: (center.altitude_deg + delta_y * degrees_per_pixel).clamp(-89.5, 89.5),
    })
}

/// Field of view after a two-finger pinch, clamped to `[0.05, 130]` degrees.
///
/// # Errors
/// Fails unless every input is positive and finite.
pub fn pinch_zoom_fov(
    start_fov_deg: f64,
    start_distance: f64,
    current_distance: f64,
) -> Result<f64, CoordinateError> {
    for value in [start_fov_deg, start_distance, current_distance] {
        if !value.is_finite() || value <= 0.0 {
            return Err(CoordinateError::NotPositive("pinch geometry"));
        }
    }
    Ok((start_fov_deg * (start_distance / current_distance)).clamp(0.05, 130.0))
}

/// Linearly interpolate a custom horizon profile (sorted by azimuth, wrapping at north).
/// Returns `fallback` for fewer than two samples.
#[must_use]
pub fn horizon_altitude_at_azimuth(
    points: &[HorizonPoint],
    azimuth_deg: f64,
    fallback: f64,
) -> f64 {
    if points.len() < 2 {
        return fallback;
    }
    let azimuth = normalize_degrees(azimuth_deg);
    let upper = points.partition_point(|p| p.azimuth_deg <= azimuth);
    let right_index = upper % points.len();
    let left_index = (upper + points.len() - 1) % points.len();
    let (left, right) = (points[left_index], points[right_index]);
    let right_azimuth = right.azimuth_deg + if right_index == 0 { 360.0 } else { 0.0 };
    let wrapped = right_index == 0 && azimuth < left.azimuth_deg;
    let sample = azimuth + if wrapped { 360.0 } else { 0.0 };
    let span = right_azimuth - left.azimuth_deg;
    if span <= 0.0 {
        return left.altitude_deg;
    }
    left.altitude_deg
        + (right.altitude_deg - left.altitude_deg) * ((sample - left.azimuth_deg) / span)
}

#[cfg(test)]
mod tests;
