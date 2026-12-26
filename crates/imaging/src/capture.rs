// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Capture request, captured image, progress and the service's events and state.

use crate::ImagingError;
use crate::history::ImageRecord;
use ferrosky_core::coords::Equatorial;
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::{ImageMetadata, ImageType};
use ferrosky_equipment::{CameraCaps, SubFrame};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Which camera slot to expose with.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CameraSlot {
    /// The imaging camera.
    #[default]
    Camera,
    /// The guide camera.
    GuideCamera,
}

/// One capture. `None` for gain/offset/binning/readout mode keeps the camera's current value.
#[derive(Clone, Debug)]
pub struct CaptureRequest {
    /// Camera slot.
    pub camera: CameraSlot,
    /// Exposure time.
    pub exposure: Duration,
    /// Frame type (dark, bias: shutter closed).
    pub image_type: ImageType,
    /// Binning.
    pub binning: Option<u8>,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Readout mode index.
    pub readout_mode: Option<u32>,
    /// Sub-frame in binned pixels.
    pub subframe: Option<SubFrame>,
    /// Filter id (UUID) or name; the wheel is moved first.
    pub filter: Option<String>,
    /// Write the frame to disk (false = in-memory image only).
    pub save: bool,
    /// Target name (metadata, file names).
    pub target_name: Option<String>,
    /// Target coordinates (metadata).
    pub target_coordinates: Option<Equatorial>,
    /// Frame number override; `None` = per (type, filter, target, exposure) counter from 1.
    pub exposure_number: Option<u32>,
    /// Job this capture belongs to (published in the imaging state).
    pub job_id: Option<Uuid>,
    /// Sequence title (metadata).
    pub sequence_title: Option<String>,
    /// A sequence capture batch that obeys the group's capture gate (M11). Manual captures
    /// leave this `false`: they are never paused or aborted by coordination.
    pub coordinated: bool,
}

impl CaptureRequest {
    /// A saved capture of the given duration and type with everything else unset.
    #[must_use]
    pub fn new(exposure: Duration, image_type: ImageType) -> Self {
        Self {
            camera: CameraSlot::Camera,
            exposure,
            image_type,
            binning: None,
            gain: None,
            offset: None,
            readout_mode: None,
            subframe: None,
            filter: None,
            save: true,
            target_name: None,
            target_coordinates: None,
            exposure_number: None,
            job_id: None,
            sequence_title: None,
            coordinated: false,
        }
    }
}

impl CaptureRequest {
    /// Check the sub-frame against the camera capabilities for binning `bin`.
    ///
    /// The sub-frame is in binned pixels, so it must lie inside `width / bin` by
    /// `height / bin`, be non-empty, and be supported by the camera at all. A cropped Bayer
    /// frame keeps a valid mosaic only when the camera reports the shifted phase, which the
    /// drivers do from the (possibly odd) origin; the service never rewrites it.
    ///
    /// # Errors
    /// [`ImagingError::Invalid`] naming the violated constraint.
    pub fn validate_subframe(&self, caps: &CameraCaps, bin: u8) -> Result<(), ImagingError> {
        let Some(sub) = self.subframe else {
            return Ok(());
        };
        if !caps.can_subframe {
            return Err(ImagingError::Invalid(
                "subframes are not supported by the camera".into(),
            ));
        }
        let bin = u32::from(bin.max(1));
        let (max_w, max_h) = (caps.width / bin, caps.height / bin);
        let fits = |origin: u32, size: u32, max: u32| {
            size > 0 && origin.checked_add(size).is_some_and(|end| end <= max)
        };
        if !fits(sub.x, sub.width, max_w) || !fits(sub.y, sub.height, max_h) {
            return Err(ImagingError::Invalid(format!(
                "subframe {}x{} at {},{} must fit inside the {max_w}x{max_h} binned sensor",
                sub.width, sub.height, sub.x, sub.y
            )));
        }
        Ok(())
    }
}

impl Default for CaptureRequest {
    fn default() -> Self {
        Self::new(Duration::from_secs(1), ImageType::Light)
    }
}

/// A frame with its metadata. Pixels are shared, never copied.
#[derive(Clone, Debug)]
pub struct CapturedImage {
    /// The sensor frame.
    pub frame: RawFrame,
    /// Assembled metadata.
    pub meta: Arc<ImageMetadata>,
}

/// Identity and capture time of an available live preview.
#[derive(Clone, Debug)]
pub struct LiveViewFrame {
    /// Active live-view job owning the camera.
    pub job_id: Uuid,
    /// Unique id of this preview frame.
    pub frame_id: Uuid,
    /// Camera that produced the frame.
    pub camera: CameraSlot,
    /// Exposure start.
    pub captured_at: jiff::Timestamp,
}

impl CapturedImage {
    /// Image id (`meta.image.id`).
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.meta.image.id
    }
}

/// Phase of a capture.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaptureStage {
    /// Integrating.
    Exposing,
    /// Reading the frame out.
    Downloading,
    /// Handed to the save queue.
    Saving,
}

impl CaptureStage {
    /// The `job.progress` message string.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::Exposing => "exposing",
            Self::Downloading => "downloading",
            Self::Saving => "saving",
        }
    }
}

/// Progress callback payload.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CaptureProgress {
    /// Frame index (0-based).
    pub index: u32,
    /// Total frames.
    pub count: u32,
    /// Phase.
    pub stage: CaptureStage,
    /// Elapsed / total of the whole capture, 0..=1.
    pub fraction: f64,
}

/// Imaging service events.
#[derive(Clone, Debug)]
pub enum ImagingEvent {
    /// A live preview can be fetched by job and frame id.
    LiveViewFrame(LiveViewFrame),
    /// A frame was captured (`saved == false` until written).
    Captured(Arc<ImageRecord>),
    /// A frame was written to disk.
    Saved(Arc<ImageRecord>),
    /// Writing failed; the image stays in the catalog unsaved.
    SaveFailed {
        /// Image id.
        id: Uuid,
        /// Error text.
        error: String,
    },
    /// An image left the catalog.
    Deleted {
        /// Image id.
        id: Uuid,
    },
}

/// Body of `GET /imaging`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImagingState {
    /// A capture is running.
    pub busy: bool,
    /// Job of the running capture.
    pub current_job: Option<Uuid>,
    /// Most recent image.
    pub last_image: Option<Uuid>,
    /// Frames waiting for or being written.
    pub save_queue_len: usize,
    /// Save queue capacity.
    pub save_queue_capacity: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(can_subframe: bool) -> CameraCaps {
        CameraCaps {
            width: 4000,
            height: 3000,
            can_subframe,
            ..CameraCaps::default()
        }
    }

    fn request(sub: SubFrame) -> CaptureRequest {
        CaptureRequest {
            subframe: Some(sub),
            ..CaptureRequest::default()
        }
    }

    #[test]
    fn subframe_is_validated_in_binned_pixels() {
        let sub = |x, y, width, height| SubFrame {
            x,
            y,
            width,
            height,
        };
        assert!(
            CaptureRequest::default()
                .validate_subframe(&caps(false), 1)
                .is_ok()
        );
        assert!(
            request(sub(1, 1, 3999, 2999))
                .validate_subframe(&caps(true), 1)
                .is_ok()
        );
        assert!(
            request(sub(0, 0, 2000, 1500))
                .validate_subframe(&caps(true), 2)
                .is_ok()
        );
        for (s, bin, can) in [
            (sub(0, 0, 2001, 1500), 2, true),
            (sub(1, 0, 4000, 10), 1, true),
            (sub(0, 0, 0, 10), 1, true),
            (sub(u32::MAX, 0, 2, 2), 1, true),
            (sub(0, 0, 10, 10), 1, false),
        ] {
            assert!(
                matches!(
                    request(s).validate_subframe(&caps(can), bin),
                    Err(ImagingError::Invalid(_))
                ),
                "{s:?} bin {bin}"
            );
        }
    }
}
