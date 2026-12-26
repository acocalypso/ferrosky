// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Imaging DTOs.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Save queue occupancy.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SaveQueueDto {
    /// Queued items.
    pub length: u32,
    /// Capacity.
    pub capacity: u32,
}

/// Body of `GET /imaging` and the `imaging.state` event.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImagingStateDto {
    /// A capture is running.
    pub busy: bool,
    /// Running capture job.
    pub current_job_id: Option<Uuid>,
    /// Most recent image.
    pub last_image_id: Option<Uuid>,
    /// Save queue.
    pub save_queue: SaveQueueDto,
}

/// Which camera to use.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum CaptureCamera {
    /// Main camera.
    #[default]
    Camera,
    /// Guide camera.
    GuideCamera,
}

/// Frame type.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum FrameTypeDto {
    /// Light.
    #[default]
    Light,
    /// Dark.
    Dark,
    /// Flat.
    Flat,
    /// Bias.
    Bias,
    /// Snapshot.
    Snapshot,
}

/// Sub-frame rectangle.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubframeDto {
    /// X origin.
    pub x_px: u32,
    /// Y origin.
    pub y_px: u32,
    /// Width.
    pub width_px: u32,
    /// Height.
    pub height_px: u32,
}

fn default_true() -> bool {
    true
}
fn default_one() -> u32 {
    1
}

/// Body of `POST /imaging/captures`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CaptureRequest {
    /// Camera.
    #[serde(default)]
    pub camera: CaptureCamera,
    /// Exposure, seconds.
    pub exposure_s: f64,
    /// Frame type.
    #[serde(rename = "type", default)]
    pub type_: FrameTypeDto,
    /// Binning (`null` = current).
    #[serde(default)]
    pub binning: Option<u32>,
    /// Gain.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Offset.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Readout mode.
    #[serde(default)]
    pub readout_mode: Option<i32>,
    /// Sub-frame.
    #[serde(default)]
    pub subframe: Option<SubframeDto>,
    /// Filter id or name.
    #[serde(default)]
    pub filter: Option<String>,
    /// Save to disk.
    #[serde(default = "default_true")]
    pub save: bool,
    /// Target name.
    #[serde(default)]
    pub target_name: Option<String>,
    /// Number of frames.
    #[serde(default = "default_one")]
    pub count: u32,
}

/// Job result of `camera.capture`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureResult {
    /// Image (count = 1).
    pub image_id: Option<Uuid>,
    /// Images (count > 1).
    pub image_ids: Option<Vec<Uuid>>,
}

/// Start repeated exposures for live preview.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveViewRequest {
    /// Camera slot.
    #[serde(default)]
    pub camera: CaptureCamera,
    /// Exposure in seconds.
    pub exposure_s: f64,
    /// Binning, or null to keep the active value.
    pub binning: Option<u32>,
    /// Sub-frame in binned coordinates, or null to use the full sensor.
    pub subframe: Option<SubframeDto>,
}

/// Latest live preview notification. Fetch the JPEG through the live-view endpoint.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveViewFrameEvent {
    /// Id of the camera job.
    pub job_id: Uuid,
    /// Id of the current preview.
    pub frame_id: Uuid,
    /// Camera slot.
    pub camera: CaptureCamera,
    /// Exposure start.
    pub captured_at: Timestamp,
}
