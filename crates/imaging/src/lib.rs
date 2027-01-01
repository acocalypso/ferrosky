// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Imaging service: capture, metadata, save queue, naming, history.
//!
//! Pipeline: expose (camera actor) -> metadata assembly -> catalog record + `Captured` event
//! -> prepare off the hot path (statistics) -> bounded save queue -> `Saved` event.
//! Previews and thumbnails are rendered lazily and cached ([`prepare::PreviewCache`]).

pub mod capture;
pub mod error;
pub mod folder;
pub mod gate;
pub mod history;
pub mod metadata;
pub mod naming;
pub mod prepare;
pub mod save_queue;
pub mod service;

pub use capture::{
    CameraSlot, CaptureProgress, CaptureRequest, CaptureStage, CapturedImage, ImagingEvent,
    ImagingState, LiveViewFrame,
};
pub use error::ImagingError;
pub use folder::{DriveFolder, FolderSource, PictureFolder, PictureFolders};
pub use gate::{CaptureGate, GateFuture};
pub use history::{ImageCatalog, ImageFilter, ImageRecord, StoredFile};
pub use naming::NameContext;
pub use prepare::{DebayerMode, PreviewParams, Rendered};
pub use save_queue::{FitsFrameWriter, FrameWriter};
pub use service::{EquipmentSource, ExtraHeadersFn, ImagingDeps, ImagingService};

pub use ferrosky_profile::NAME_TOKENS;
