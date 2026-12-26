// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat runs (`/flats/*`, API.md §9.6): run requests, live run status, frame events and
//! trained exposures.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use uuid::Uuid;

/// How one run entry finds its exposure.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum FlatMode {
    /// Fixed panel brightness, exposure searched between the bounds.
    AutoExposure,
    /// Fixed exposure, panel brightness searched between the bounds.
    AutoBrightness,
    /// Twilight sky through the open optical path; exposure follows the changing sky.
    Sky,
    /// Exposure (and brightness) stored by an earlier auto-exposure or auto-brightness entry.
    Trained,
    /// Dark flats with the stored trained exposure, light off and the optical path covered.
    TrainedDark,
}

impl FlatMode {
    /// Whether the mode needs the flat illuminator.
    #[must_use]
    pub fn needs_panel(self) -> bool {
        matches!(
            self,
            Self::AutoExposure | Self::AutoBrightness | Self::Trained
        )
    }

    /// Whether frames of this mode are dark flats.
    #[must_use]
    pub fn is_dark(self) -> bool {
        self == Self::TrainedDark
    }
}

/// One line of a flat run: a filter and camera setting with its mode and frame counts.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlatEntryRequest {
    /// Acquisition mode.
    pub mode: FlatMode,
    /// Filter name or profile filter id. Omit to keep the current filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Binning; omit for the camera's current binning.
    #[serde(default)]
    pub binning: Option<u32>,
    /// Gain; omit for the camera's current gain.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Offset; omit for the camera's current offset.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Readout mode index.
    #[serde(default)]
    pub readout_mode: Option<i32>,
    /// Number of flat frames, 1 to 10 000.
    #[serde(default = "default_count")]
    pub count: u32,
    /// Starting exposure for the search, or the fixed exposure of `autoBrightness`, seconds.
    #[serde(default)]
    pub exposure_s: Option<f64>,
    /// Shortest exposure the search may use (default 0.01 s, at least the camera minimum).
    #[serde(default)]
    pub min_exposure_s: Option<f64>,
    /// Longest exposure the search may use (default 20 s).
    #[serde(default)]
    pub max_exposure_s: Option<f64>,
    /// Panel brightness for `autoExposure`, or the starting brightness of `autoBrightness`.
    #[serde(default)]
    pub brightness: Option<u32>,
    /// Lowest panel brightness for `autoBrightness`.
    #[serde(default)]
    pub min_brightness: Option<u32>,
    /// Highest panel brightness for `autoBrightness`.
    #[serde(default)]
    pub max_brightness: Option<u32>,
    /// Target mean level as a fraction of full scale, in (0, 1). Default 0.5.
    #[serde(default = "default_target")]
    pub target_fraction: f64,
    /// Accepted relative deviation from the target, in (0, 1). Default 0.1.
    #[serde(default = "default_tolerance")]
    pub tolerance_fraction: f64,
    /// Dark flats taken after all light flats with the exposure this entry found. Default 0.
    #[serde(default)]
    pub dark_count: u32,
}

fn default_count() -> u32 {
    20
}

fn default_target() -> f64 {
    0.5
}

fn default_tolerance() -> f64 {
    0.1
}

impl FlatEntryRequest {
    /// An entry with the documented defaults.
    #[must_use]
    pub fn new(mode: FlatMode) -> Self {
        Self {
            mode,
            filter: None,
            binning: None,
            gain: None,
            offset: None,
            readout_mode: None,
            count: default_count(),
            exposure_s: None,
            min_exposure_s: None,
            max_exposure_s: None,
            brightness: None,
            min_brightness: None,
            max_brightness: None,
            target_fraction: default_target(),
            tolerance_fraction: default_tolerance(),
            dark_count: 0,
        }
    }
}

/// Body of `POST /flats/runs`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlatRunRequest {
    /// Entries in acquisition order, 1 to 64. Dark flats run after every light entry.
    pub entries: Vec<FlatEntryRequest>,
    /// Write the frames to disk. Default true.
    #[serde(default = "default_true")]
    pub save: bool,
    /// Leave a motorized cover closed afterwards. Default: restore its state at the start.
    #[serde(default)]
    pub keep_panel_closed: Option<bool>,
    /// How long a cover prompt waits for an answer, 10 to 86 400 s. Default 1800.
    #[serde(default)]
    pub cover_prompt_timeout_s: Option<f64>,
    /// Stop at the first failed entry instead of continuing with the next one.
    #[serde(default)]
    pub stop_on_failure: bool,
    /// Move the mount a little between sky flats, so that stars do not fall on the same pixels.
    /// The size comes from the profile's dither settings. It needs a tracking mount that can pulse
    /// guide; otherwise the flats are taken without. Default true.
    #[serde(default = "default_true")]
    pub dither: bool,
}

fn default_true() -> bool {
    true
}

/// Phase of a flat run.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FlatRunPhase {
    /// Checking equipment and planning entries.
    Preparing,
    /// Moving the cover or switching the illuminator.
    Setup,
    /// Waiting for the operator to confirm the cover (`promptId`).
    AwaitingCover,
    /// Searching the exposure or brightness of an entry.
    Calibrating,
    /// Taking the light flats of an entry.
    Acquiring,
    /// Taking dark flats.
    DarkFlats,
    /// Switching the light off and restoring the cover.
    Cleanup,
    /// The run has ended.
    Finished,
}

/// State of one entry or its dark flats.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FlatItemState {
    /// Not started.
    Pending,
    /// In progress.
    Running,
    /// All frames taken.
    Succeeded,
    /// Ended with `error`.
    Failed,
    /// Not run: the operator skipped its cover setup, or an earlier failure stopped the run.
    Skipped,
    /// The run was cancelled before this item finished.
    Cancelled,
}

impl FlatItemState {
    /// Whether the item can no longer change.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

/// Live status of one run entry.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FlatEntryStatus {
    /// Mode of the entry.
    pub mode: FlatMode,
    /// Requested filter.
    pub filter: Option<String>,
    /// State of the light (or trained dark) frames.
    pub state: FlatItemState,
    /// Requested frames.
    pub count: u32,
    /// Accepted frames so far.
    pub frames_done: u32,
    /// State of the entry's dark flats; `null` without dark flats.
    pub dark_state: Option<FlatItemState>,
    /// Requested dark flats.
    pub dark_count: u32,
    /// Dark flats taken so far.
    pub dark_frames_done: u32,
    /// Latest exposure, seconds.
    pub exposure_s: Option<f64>,
    /// Latest panel brightness.
    pub brightness: Option<u32>,
    /// Mean of the latest measured frame in ADU.
    pub adu: Option<f64>,
    /// Target mean in ADU.
    pub target_adu: Option<f64>,
    /// Mean of the latest frame as a fraction of full scale.
    pub level: Option<f64>,
    /// Exposure probes and frames measured for this entry.
    pub attempts: u32,
    /// Saved or retained image ids.
    pub image_ids: Vec<Uuid>,
    /// Why the entry failed or was skipped (English).
    pub error: Option<String>,
    /// Stable reason id of `error` for localized clients (see API.md section 5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
    /// Named arguments of `error_reason`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub error_reason_args: BTreeMap<String, String>,
}

/// Live status of a flat run: the job's `progress.detail` and the base of its result.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FlatRunStatus {
    /// Current phase.
    pub phase: FlatRunPhase,
    /// Index of the entry being worked on.
    pub entry_index: Option<u32>,
    /// Open cover prompt; answer it with `POST /prompts/{id}/answer`.
    pub prompt_id: Option<Uuid>,
    /// Entries in request order.
    pub entries: Vec<FlatEntryStatus>,
    /// Problems that did not fail the run (for example a cover left closed while unsafe).
    pub warnings: Vec<String>,
}

/// Payload of `flats.frame`: one measured flat exposure.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FlatFrameEvent {
    /// Job of the run.
    pub job_id: Uuid,
    /// Entry index.
    pub entry_index: u32,
    /// True for a dark flat.
    pub dark: bool,
    /// Exposure, seconds.
    pub exposure_s: f64,
    /// Panel brightness during the exposure.
    pub brightness: Option<u32>,
    /// Mean in ADU.
    pub adu: f64,
    /// Target mean in ADU (`null` for dark flats).
    pub target_adu: Option<f64>,
    /// Mean as a fraction of full scale.
    pub level: f64,
    /// Whether the frame was kept.
    pub accepted: bool,
    /// Image id of a kept frame.
    pub image_id: Option<Uuid>,
}

/// A stored trained flat exposure.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrainedExposureDto {
    /// Store id (hash of the key).
    pub id: String,
    /// Profile the exposure belongs to; `null` for entries trained before keys were stored.
    pub profile_id: Option<Uuid>,
    /// Camera device id.
    pub camera_id: Option<String>,
    /// Filter key: profile filter id or lower-case name.
    pub filter: Option<String>,
    /// Binning.
    pub binning: Option<u8>,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Readout mode index.
    pub readout_mode: Option<u32>,
    /// Exposure, seconds.
    pub exposure_s: f64,
    /// Panel brightness.
    pub brightness: Option<u32>,
    /// When the exposure was trained.
    pub updated_at: Option<Timestamp>,
}

/// Body of `DELETE /flats/trained-exposures`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrainedExposuresCleared {
    /// Number of removed entries.
    pub deleted: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_defaults_apply() {
        let entry: FlatEntryRequest = serde_json::from_str(r#"{"mode":"sky"}"#).unwrap();
        assert_eq!(entry, FlatEntryRequest::new(FlatMode::Sky));
        let run: FlatRunRequest = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
        assert!(run.save);
        assert!(!run.stop_on_failure);
        assert!(serde_json::from_str::<FlatEntryRequest>(r#"{"mode":"x"}"#).is_err());
    }
}
