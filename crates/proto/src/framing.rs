// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FOV and mosaic planning. Angles and positions are J2000 degrees.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Coordinates;
use crate::platesolve::PlateSolver;

/// Explicit camera geometry instead of the active camera and telescope.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Train {
    /// Unbinned sensor columns.
    pub width_px: u32,
    /// Unbinned sensor rows.
    pub height_px: u32,
    /// Pixel pitch in micrometres.
    pub pixel_um: f64,
    /// Effective focal length in millimetres.
    pub focal_mm: f64,
}

/// Choose explicit geometry or the active imaging train.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldRequest {
    /// Omit for the active profile and connected camera.
    pub train: Option<Train>,
}

/// Derived imaging geometry.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Effective inputs.
    pub train: Train,
    /// Horizontal field in degrees.
    pub width_deg: f64,
    /// Vertical field in degrees.
    pub height_deg: f64,
    /// Diagonal field in degrees.
    pub diagonal_deg: f64,
    /// Sampling in arcseconds per pixel.
    pub scale_arcsec: f64,
}

/// A picture below a file root whose framing is taken over.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileFramingRequest {
    /// Alias of a configured file root.
    pub root: String,
    /// Relative path of a FITS (or XISF) picture.
    pub path: String,
}

/// Where a picture points, how it is turned and what it covers: the result of a `framing.file`
/// job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileFraming {
    /// Middle of the picture.
    pub center: Coordinates,
    /// Position angle for the atlas, a target and the rotator, north through east, 0 up to 360:
    /// the angle a plate solver finds when the camera stands like that. The same for a mirrored
    /// picture.
    pub position_angle_deg: f64,
    /// Horizontal field of the picture in degrees.
    pub width_deg: f64,
    /// Vertical field of the picture in degrees.
    pub height_deg: f64,
    /// Name of the object in the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    /// The solver that found the position, or absent when the header of the file had it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solver: Option<PlateSolver>,
}

impl FileFraming {
    /// Whether the picture was clearly taken with another camera or telescope than the one with
    /// this field: a side differs by more than a tenth. Stacks lose or gain a few percent at
    /// their edges.
    #[must_use]
    pub fn differs_from(&self, width_deg: f64, height_deg: f64) -> bool {
        [(self.width_deg, width_deg), (self.height_deg, height_deg)]
            .iter()
            .any(|(file, frame)| (file - frame).abs() > 0.1 * frame)
    }
}

/// A rectangular mosaic in the tangent plane.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MosaicRequest {
    /// Name prefix for generated pointings.
    pub name: String,
    /// Right ascension, degrees.
    pub ra_deg: f64,
    /// Declination, degrees.
    pub dec_deg: f64,
    /// Camera angle north through east.
    pub rotation_deg: f64,
    /// Overlap fraction from zero to less than one.
    pub overlap: f64,
    /// Number of columns.
    pub columns: u32,
    /// Number of rows.
    pub rows: u32,
    /// Omit for active equipment.
    pub train: Option<Train>,
}

/// One pointing, directly usable as a sequence target.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pointing {
    /// Distinct name including row and column.
    pub name: String,
    /// Right ascension in degrees.
    pub ra_deg: f64,
    /// Declination in degrees.
    pub dec_deg: f64,
    /// Camera position angle in degrees.
    pub rotation_deg: f64,
}

/// Computed layout in row-major order.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Mosaic {
    /// Camera field.
    pub field: Field,
    /// Ordered panel centres.
    pub panels: Vec<Pointing>,
}
