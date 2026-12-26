// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/optics.js

//! Imaging-train geometry: camera field of view, pixel scale and mosaic panel layout used by
//! framing.

use ferrosky_core::coords::Equatorial;
use ferrosky_core::units::Angle;

/// Invalid imaging-train input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpticsError {
    /// A value must be finite and positive.
    #[error("{0} must be a finite positive number")]
    NotPositive(&'static str),
    /// A value must be a positive integer.
    #[error("{0} must be a positive integer")]
    NotInteger(&'static str),
}

/// Physical imaging-train inputs. Sensor sizes are pixels, pixel size is microns and telescope
/// dimensions are millimetres. Aperture affects the focal ratio, not the angular field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImagingTrain {
    /// Sensor width in pixels (a positive integer).
    pub sensor_width_px: f64,
    /// Sensor height in pixels (a positive integer).
    pub sensor_height_px: f64,
    /// Pixel pitch in microns.
    pub pixel_size_microns: f64,
    /// Effective focal length in millimetres.
    pub focal_length_mm: f64,
    /// Aperture in millimetres, when known.
    pub aperture_mm: Option<f64>,
}

/// Derived rectangular field of view and sampling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraFieldOfView {
    /// Sensor width in millimetres.
    pub sensor_width_mm: f64,
    /// Sensor height in millimetres.
    pub sensor_height_mm: f64,
    /// Field width in degrees.
    pub width_deg: f64,
    /// Field height in degrees.
    pub height_deg: f64,
    /// Field diagonal in degrees.
    pub diagonal_deg: f64,
    /// Plate scale in arcseconds per pixel.
    pub pixel_scale_arcsec_per_pixel: f64,
    /// Focal ratio, when the aperture is known.
    pub focal_ratio: Option<f64>,
}

fn positive(value: f64, name: &'static str) -> Result<f64, OpticsError> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(OpticsError::NotPositive(name))
    }
}

fn positive_integer(value: f64, name: &'static str) -> Result<f64, OpticsError> {
    positive(value, name)?;
    if value.fract() == 0.0 {
        Ok(value)
    } else {
        Err(OpticsError::NotInteger(name))
    }
}

/// Derive a rectangular camera field of view from physical imaging-train data.
///
/// # Errors
/// Fails for non-positive or non-finite inputs, or a fractional pixel count.
pub fn calculate_camera_field_of_view(
    train: &ImagingTrain,
) -> Result<CameraFieldOfView, OpticsError> {
    let width_px = positive_integer(train.sensor_width_px, "sensor width")?;
    let height_px = positive_integer(train.sensor_height_px, "sensor height")?;
    let pixel_um = positive(train.pixel_size_microns, "pixel size")?;
    let focal = positive(train.focal_length_mm, "focal length")?;
    let aperture = train
        .aperture_mm
        .map(|value| positive(value, "aperture"))
        .transpose()?;
    let pixel_mm = pixel_um / 1000.0;
    let width_mm = width_px * pixel_mm;
    let height_mm = height_px * pixel_mm;
    let extent = |size_mm: f64| 2.0 * (size_mm / (2.0 * focal)).atan().to_degrees();
    Ok(CameraFieldOfView {
        sensor_width_mm: width_mm,
        sensor_height_mm: height_mm,
        width_deg: extent(width_mm),
        height_deg: extent(height_mm),
        diagonal_deg: extent(width_mm.hypot(height_mm)),
        pixel_scale_arcsec_per_pixel: extent(pixel_mm) * 3600.0,
        focal_ratio: aperture.map(|aperture| focal / aperture),
    })
}

/// One mosaic panel centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MosaicPanel {
    /// Column index, increasing with right ascension (east).
    pub column: u32,
    /// Row index, increasing toward the north.
    pub row: u32,
    /// Panel centre, J2000.
    pub center: Equatorial,
}

/// Lay out a `columns` x `rows` mosaic around `center` on the tangent plane.
///
/// `overlap` is the fraction (0 to <1) shared by neighbouring panels, `rotation_deg` the
/// camera position angle (north through east). Panel centres are de-projected with the
/// gnomonic inverse, so they remain valid near the poles.
///
/// Returns `None` for an empty grid, an overlap outside `[0, 1)` or a non-positive field.
#[must_use]
pub fn mosaic_panels(
    center: Equatorial,
    field: &CameraFieldOfView,
    columns: u32,
    rows: u32,
    overlap: f64,
    rotation_deg: f64,
) -> Option<Vec<MosaicPanel>> {
    if columns == 0
        || rows == 0
        || !(0.0..1.0).contains(&overlap)
        || !field.width_deg.is_finite()
        || !field.height_deg.is_finite()
        || field.width_deg <= 0.0
        || field.height_deg <= 0.0
    {
        return None;
    }
    let step_x = field.width_deg.to_radians() * (1.0 - overlap);
    let step_y = field.height_deg.to_radians() * (1.0 - overlap);
    let (sin_rot, cos_rot) = rotation_deg.to_radians().sin_cos();
    let (ra0, dec0) = (center.ra.rad(), center.dec.rad());
    let (sin_d0, cos_d0) = dec0.sin_cos();
    let mut panels = Vec::with_capacity((columns as usize).saturating_mul(rows as usize));
    for row in 0..rows {
        for column in 0..columns {
            // Offsets from the grid centre in the camera frame: x right, y up.
            let cam_x = (f64::from(column) - f64::from(columns - 1) / 2.0) * step_x;
            let cam_y = (f64::from(row) - f64::from(rows - 1) / 2.0) * step_y;
            // Position angle rotates the camera y axis from north toward east.
            let east = cam_x * cos_rot + cam_y * sin_rot;
            let north = -cam_x * sin_rot + cam_y * cos_rot;
            let rho = east.hypot(north);
            let (ra, dec) = if rho == 0.0 {
                (ra0, dec0)
            } else {
                let c = rho.atan();
                let (sin_c, cos_c) = c.sin_cos();
                let dec = (cos_c * sin_d0 + north * sin_c * cos_d0 / rho).asin();
                let ra = ra0 + (east * sin_c).atan2(rho * cos_d0 * cos_c - north * sin_d0 * sin_c);
                (ra, dec)
            };
            panels.push(MosaicPanel {
                column,
                row,
                center: Equatorial {
                    ra: Angle::from_rad(ra.rem_euclid(std::f64::consts::TAU)),
                    dec: Angle::from_rad(dec),
                    epoch: center.epoch,
                },
            });
        }
    }
    Some(panels)
}

#[cfg(test)]
mod tests;
