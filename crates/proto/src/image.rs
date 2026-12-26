// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image DTOs.

use crate::{AnyJson, Coordinates, FrameTypeDto, PierSideDto, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Basic pixel statistics.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageStatsDto {
    /// Mean.
    pub mean: f64,
    /// Median.
    pub median: f64,
    /// Standard deviation.
    pub stdev: f64,
    /// Median absolute deviation.
    pub mad: f64,
    /// Minimum.
    pub min: f64,
    /// Maximum.
    pub max: f64,
}

/// Image list entry.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageSummary {
    /// Id.
    pub id: Uuid,
    /// Capture time.
    pub captured_at: Timestamp,
    /// Frame type.
    #[serde(rename = "type")]
    pub type_: FrameTypeDto,
    /// Exposure, seconds.
    pub exposure_s: f64,
    /// Filter name.
    pub filter: Option<String>,
    /// Target.
    pub target_name: Option<String>,
    /// Camera.
    pub camera_name: Option<String>,
    /// Width.
    pub width_px: u32,
    /// Height.
    pub height_px: u32,
    /// Binning.
    pub binning: u32,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Sensor temperature, deg C.
    pub sensor_temperature_c: Option<f64>,
    /// Stored on disk.
    pub saved: bool,
    /// File name relative to the image directory.
    pub file_name: Option<String>,
    /// Statistics.
    pub stats: Option<ImageStatsDto>,
    /// Detected stars.
    pub star_count: Option<u32>,
    /// Half-flux radius, pixels.
    pub hfr_px: Option<f64>,
    /// Median full width at half maximum, pixels.
    pub fwhm_px: Option<f64>,
    /// Median star eccentricity, from zero (round) to one (elongated).
    pub eccentricity: Option<f64>,
    /// Show the picture turned by half a turn: it was taken after a meridian flip and the profile
    /// asks for it. Pixels, previews and files stay as the camera delivered them.
    #[serde(default)]
    pub view_rotated: bool,
    /// Total guiding RMS during the exposure, arcseconds; null without guiding.
    #[serde(default)]
    pub guiding_rms_arcsec: Option<f64>,
}

/// Mount metadata at exposure time.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageMountMetaDto {
    /// Pointing.
    pub coordinates: Option<Coordinates>,
    /// Altitude.
    pub alt_deg: Option<f64>,
    /// Azimuth.
    pub az_deg: Option<f64>,
    /// Pier side.
    pub pier_side: Option<PierSideDto>,
    /// Airmass.
    pub airmass: Option<f64>,
}

/// Exposure timing.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageExposureMetaDto {
    /// Start.
    pub started_at: Timestamp,
    /// Mid-exposure.
    pub mid_at: Timestamp,
    /// Duration, seconds.
    pub duration_s: f64,
}

/// Image acquisition metadata.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageMetadataDto {
    /// Camera.
    pub camera: Option<AnyJson>,
    /// Telescope.
    pub telescope: Option<AnyJson>,
    /// Mount.
    pub mount: Option<ImageMountMetaDto>,
    /// Focuser.
    pub focuser: Option<AnyJson>,
    /// Filter wheel.
    pub filter_wheel: Option<AnyJson>,
    /// Site.
    pub site: Option<AnyJson>,
    /// Exposure timing.
    pub exposure: Option<ImageExposureMetaDto>,
}

/// Stored file info.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageFileDto {
    /// Absolute path.
    pub path: String,
    /// Format (`fits`, `xisf`, `tiff`).
    pub format: String,
    /// Size, bytes.
    pub size_bytes: u64,
}

/// Image with metadata.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    /// Summary fields.
    #[serde(flatten)]
    pub summary: ImageSummary,
    /// Metadata.
    pub metadata: ImageMetadataDto,
    /// File.
    pub file: Option<ImageFileDto>,
}

/// Histogram.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistogramDto {
    /// Bin count.
    pub bins: u32,
    /// Lowest value covered.
    pub min: f64,
    /// Highest value covered.
    pub max: f64,
    /// Counts per bin.
    pub counts: Vec<u64>,
}

/// Body of `GET /images/{id}/stats`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageStatisticsDto {
    /// Basic statistics.
    #[serde(flatten)]
    pub stats: ImageStatsDto,
    /// Histogram.
    pub histogram: HistogramDto,
}

/// A detected star. Positions count from the centre of the first pixel, as the camera delivers
/// the frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageStarDto {
    /// Column, pixels.
    pub x_px: f64,
    /// Row, pixels.
    pub y_px: f64,
    /// Half-flux radius, pixels.
    pub hfr_px: f64,
    /// Full width at half maximum, pixels.
    pub fwhm_px: f64,
    /// Eccentricity, from zero (round) to one (elongated).
    pub eccentricity: f64,
}

/// Body of `GET /images/{id}/stars`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageStarsDto {
    /// Width of the image, pixels.
    pub width_px: u32,
    /// Height of the image, pixels.
    pub height_px: u32,
    /// Stars found; `stars` may hold fewer.
    pub star_count: u32,
    /// Median half-flux radius of all stars, pixels.
    pub hfr_px: Option<f64>,
    /// The brightest stars, brightest first.
    pub stars: Vec<ImageStarDto>,
}

/// A corner or a side of the frame as the camera delivers it (top is the first row).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FieldPlaceDto {
    /// Top left corner.
    TopLeft,
    /// Top side.
    Top,
    /// Top right corner.
    TopRight,
    /// Right side.
    Right,
    /// Bottom right corner.
    BottomRight,
    /// Bottom side.
    Bottom,
    /// Bottom left corner.
    BottomLeft,
    /// Left side.
    Left,
}

/// Size of a tilt.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TiltLevelDto {
    /// Below 5 percent: within the scatter of a measurement.
    None,
    /// 5 to 15 percent.
    Slight,
    /// 15 to 30 percent.
    Clear,
    /// 30 percent and more.
    Strong,
}

/// How much worse one part of the edge is than another.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TiltDto {
    /// Where the stars are largest.
    pub worse: FieldPlaceDto,
    /// Where they are smallest: another corner, or the opposite side.
    pub better: FieldPlaceDto,
    /// By how much the half-flux radius is larger at `worse`, percent.
    pub percent: f64,
    /// The same in a word.
    pub level: TiltLevelDto,
}

/// The stars in one ninth of the frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FieldZoneDto {
    /// Row, 0 is the top.
    pub row: u32,
    /// Column, 0 is the left.
    pub column: u32,
    /// Stars found.
    pub star_count: u32,
    /// Median half-flux radius, pixels; null with fewer than 5 stars.
    pub hfr_px: Option<f64>,
}

/// Body of `GET /images/{id}/tilt`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImageTiltDto {
    /// Stars found in the whole frame.
    pub star_count: u32,
    /// Median half-flux radius of all stars, pixels.
    pub hfr_px: Option<f64>,
    /// Nine zones, row by row.
    pub zones: Vec<FieldZoneDto>,
    /// The corners compared with each other; null when one has too few stars.
    pub tilt: Option<TiltDto>,
    /// By how much the four corners together are worse than the centre, percent. A large value
    /// points to field curvature or the distance of the flattener, not to tilt.
    pub corners_percent: Option<f64>,
}

/// Query of `GET /images/{id}/preview`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PreviewQuery {
    /// Width, clamped to [64, native].
    pub width: Option<u32>,
    /// `jpeg` or `png`.
    pub format: Option<String>,
    /// JPEG quality.
    pub quality: Option<u8>,
    /// `auto` or `none`.
    pub stretch: Option<String>,
    /// Target median.
    pub target_median: Option<f64>,
    /// Shadow clip in MAD.
    pub shadow_clip_mad: Option<f64>,
    /// Linked channels.
    pub linked: Option<bool>,
    /// `auto`, `none` or a pattern.
    pub debayer: Option<String>,
}

/// Query of `GET /images`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImageListQuery {
    /// Frame type.
    #[serde(rename = "type")]
    pub type_: Option<FrameTypeDto>,
    /// Target.
    pub target: Option<String>,
    /// Filter.
    pub filter: Option<String>,
    /// Only saved.
    pub saved_only: Option<bool>,
    /// Cursor.
    pub cursor: Option<String>,
    /// Limit.
    pub limit: Option<u32>,
}
