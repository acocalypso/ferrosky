// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live stacking: sessions, stacks, masters and events (M14, API.md section 21).

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

/// How a session combines frames.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum LivestackCombine {
    /// Running mean.
    #[default]
    Mean,
    /// Running mean that skips samples further than `kappa` standard deviations from it.
    KappaSigma,
}

/// Lifecycle of a session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LivestackSessionState {
    /// Started, no frame was accepted yet; nothing is allocated before the first frame unless
    /// the frame size was known at start.
    Waiting,
    /// At least one frame is stacked and more are welcome.
    Running,
    /// Stopped by a client; the stack was freed.
    Stopped,
    /// The stack could not be allocated (`reason`).
    Failed,
}

/// Body of `POST /livestack/sessions`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LivestackSessionCreate {
    /// Only frames of this target (case-insensitive) join; absent takes every target.
    #[serde(default)]
    pub target: Option<String>,
    /// Only frames of this filter (case-insensitive) join; absent takes every filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Binning 1 to 4 applied after the debayer. Default 2 on arm64 and 1 elsewhere.
    #[serde(default)]
    pub binning: Option<u8>,
    /// How frames are combined (default `mean`).
    #[serde(default)]
    pub combine: Option<LivestackCombine>,
    /// Rejection threshold in standard deviations for `kappaSigma` (default 3).
    #[serde(default)]
    pub kappa: Option<f32>,
    /// Reject frames whose median HFR exceeds this multiple of the reference frame's (1.1 to
    /// 10); absent keeps every frame.
    #[serde(default)]
    pub hfr_factor: Option<f64>,
}

/// Which masters a session calibrates with.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // One flag per master.
pub struct LivestackMasterFlags {
    /// A master bias is set.
    pub bias: bool,
    /// A master dark is set.
    pub dark: bool,
    /// A master flat is set.
    pub flat: bool,
}

/// A live-stack session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackSession {
    /// Session id.
    pub id: Uuid,
    /// Target of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Filter of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Lifecycle state.
    pub state: LivestackSessionState,
    /// Binning of the stack.
    pub binning: u8,
    /// Combine mode.
    pub combine: LivestackCombine,
    /// Kappa of `kappaSigma`.
    pub kappa: f32,
    /// HFR rejection factor, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hfr_factor: Option<f64>,
    /// Frames in the stack, including the reference.
    pub frames: u32,
    /// Frames that were not stacked (no stars, no match, soft stars, wrong size).
    pub rejected_frames: u32,
    /// Rejected frames per reason, with the reasons of `livestack.frame`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rejections: BTreeMap<String, u32>,
    /// Samples skipped by kappa-sigma rejection.
    pub rejected_samples: u64,
    /// Stack width in pixels; absent before the first frame while the size is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Stack height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Channels of the stack: 1 or 3 (debayered colour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    /// Bytes the session holds now (0 while waiting or after a stop).
    pub memory_bytes: u64,
    /// When the session started.
    pub started_at: Timestamp,
    /// When the stack last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
    /// The first accepted frame (the reference).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image: Option<Uuid>,
    /// The newest stacked frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_image: Option<Uuid>,
    /// Stable reason while the state is `failed` (`livestack-memory-budget`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Masters in use.
    pub masters: LivestackMasterFlags,
}

/// Body of `GET /livestack/sessions`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackSessionList {
    /// Sessions, newest first.
    pub items: Vec<LivestackSession>,
    /// The configured memory budget in bytes.
    pub memory_budget_bytes: u64,
    /// Bytes the running sessions hold.
    pub memory_used_bytes: u64,
    /// Frames dropped because the queue of 2 was full, since the daemon started.
    pub dropped_frames: u64,
}

/// Summary of a stack (`GET /livestack/sessions/{id}/stack`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackStack {
    /// Owning session.
    pub session_id: Uuid,
    /// Frames in the stack.
    pub frames: u32,
    /// Frames that were not stacked.
    pub rejected_frames: u32,
    /// Samples skipped by kappa-sigma rejection.
    pub rejected_samples: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Channels: 1 or 3.
    pub channels: u8,
    /// Median of the stack in ADU (first channel for colour).
    pub median: f64,
    /// Scaled median absolute deviation in ADU (noise estimate).
    pub noise: f64,
    /// When the stack last changed.
    pub updated_at: Timestamp,
}

/// Query of `GET /livestack/sessions/{id}/stack/preview`.
#[derive(Serialize, Deserialize, IntoParams, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LivestackPreviewQuery {
    /// Output width in pixels (default 1024, never upscaled).
    pub width: Option<u32>,
    /// `jpeg` (default) or `png`.
    pub format: Option<String>,
    /// JPEG quality 1 to 100 (default 85).
    pub quality: Option<u8>,
    /// `auto` (default) or `none`.
    pub stretch: Option<String>,
    /// Stretch target median.
    pub target_median: Option<f64>,
    /// Stretch shadow clip in MAD.
    pub shadow_clip_mad: Option<f64>,
    /// Share one stretch between channels (default true).
    pub linked: Option<bool>,
}

/// Query of `GET /livestack/composite`.
#[derive(Serialize, Deserialize, IntoParams, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LivestackCompositeQuery {
    /// Session shown in the red channel.
    pub red: Option<Uuid>,
    /// Session shown in the green channel.
    pub green: Option<Uuid>,
    /// Session shown in the blue channel.
    pub blue: Option<Uuid>,
    /// Output width in pixels (default 1024, never upscaled).
    pub width: Option<u32>,
    /// `auto` (default) or `none`.
    pub stretch: Option<String>,
    /// Stretch target median.
    pub target_median: Option<f64>,
    /// Stretch shadow clip in MAD.
    pub shadow_clip_mad: Option<f64>,
}

/// Body of `POST /livestack/sessions/{id}/stack/save`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LivestackSaveRequest {
    /// File name stem; default `<target>_<filter>_stack_<frames>x`. Characters outside letters,
    /// digits, `-`, `_` and space are replaced.
    #[serde(default)]
    pub name: Option<String>,
}

/// Result of the job `livestack.save`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackSaved {
    /// The registered images: one for a mono stack, three (`_R`, `_G`, `_B`) for a colour stack.
    pub image_ids: Vec<Uuid>,
    /// Frames in the saved stack (`NCOMBINE` and `STACKCNT`).
    pub frames: u32,
}

/// Kind of a master calibration frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LivestackMasterKind {
    /// Master bias.
    Bias,
    /// Master dark; contains the bias.
    Dark,
    /// Master flat.
    Flat,
}

/// Body of `PUT /livestack/sessions/{id}/masters/{kind}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LivestackMasterRequest {
    /// Saved images (1 to 64) averaged into the master. They must have the sensor size of the
    /// session and are read from their files.
    pub image_ids: Vec<Uuid>,
}

/// One master of a session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackMasterInfo {
    /// Master kind.
    pub kind: LivestackMasterKind,
    /// Frames averaged into it.
    pub frames: u32,
}

/// Body of `GET /livestack/sessions/{id}/masters`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackMasterList {
    /// The masters in use.
    pub items: Vec<LivestackMasterInfo>,
}

/// What happened to a frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LivestackFrameOutcome {
    /// The frame became the reference of the stack.
    Reference,
    /// The frame was registered and stacked.
    Accepted,
    /// The frame was not used (`reason`).
    Rejected,
    /// The queue of 2 was full and this frame, the oldest waiting, was skipped.
    Dropped,
}

/// Payload of the topic `livestack.frame`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackFrameEvent {
    /// Session that handled the frame; absent for `dropped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// The saved image.
    pub image_id: Uuid,
    /// Outcome.
    pub outcome: LivestackFrameOutcome,
    /// Rejection reason: `too-few-stars`, `no-match`, `hfr`, `geometry`, `unreadable`, `memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Stars measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<u32>,
    /// Stars matched to the reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inliers: Option<u32>,
    /// Registration residual in stack pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rms_px: Option<f64>,
    /// Translation against the reference in stack pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift_px: Option<f64>,
    /// Rotation against the reference in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_deg: Option<f64>,
    /// Median HFR in stack pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hfr_px: Option<f64>,
    /// Frames in the stack after this one.
    pub frames: u32,
}

/// Payload of the topic `livestack.stack` (a state topic; only the latest per session matters).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LivestackStackEvent {
    /// Session id.
    pub session_id: Uuid,
    /// Lifecycle state.
    pub state: LivestackSessionState,
    /// Frames in the stack.
    pub frames: u32,
    /// Frames that were not stacked.
    pub rejected_frames: u32,
    /// Width in pixels, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Height in pixels, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Stable reason while the state is `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the stack last changed.
    pub updated_at: Timestamp,
}
