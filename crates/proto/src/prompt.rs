// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Remote prompts.

use crate::plugins::{PluginPermissionsDto, PluginTrustDto};
use crate::{Scope, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Prompt state.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PromptState {
    /// Waiting for an answer.
    Open,
    /// Answered.
    Answered,
    /// Expired (default option applied).
    Expired,
    /// Cancelled.
    Cancelled,
}

/// A dialog awaiting an answer.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PromptDto {
    /// Id.
    pub id: Uuid,
    /// Kind, e.g. `manualFilterChange`.
    pub kind: String,
    /// Title.
    pub title: String,
    /// Message.
    pub message: String,
    /// Options.
    pub options: Vec<String>,
    /// Default option index.
    pub default_option: Option<u32>,
    /// Expiry.
    pub expires_at: Option<Timestamp>,
    /// State.
    pub state: PromptState,
    /// Chosen option.
    pub answer: Option<u32>,
    /// What a plugin asks for, when the prompt is about installing or updating one. The title and
    /// the message say the same in English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Box<PluginApprovalDto>>,
    /// The filter to put in, for `manualFilterChange`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// How to turn the camera, for `manualRotator`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<ManualRotationDto>,
}

/// A turn the user makes by hand.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ManualRotationDto {
    /// Angle to reach, in degrees.
    pub target_deg: f64,
    /// How far to turn in degrees, at most half a turn. Clockwise is positive.
    pub turn_deg: f64,
}

/// A plugin that waits for the permissions of the user. Option 0 installs it.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginApprovalDto {
    /// Plugin id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version to install.
    pub version: String,
    /// Installed version, for an update.
    pub update_from: Option<String>,
    /// How far the catalogue vouches for it.
    pub trust: PluginTrustDto,
    /// Highest API scope it asks for.
    pub scope: Scope,
    /// Permissions it asks for.
    pub permissions: PluginPermissionsDto,
}

/// Body of `POST /prompts/{id}/answer`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PromptAnswer {
    /// Option index.
    pub option: u32,
}
