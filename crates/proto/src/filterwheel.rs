// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filter wheel DTOs.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Filter wheel capabilities.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterWheelCapabilitiesDto {
    /// Number of slots.
    pub slot_count: u32,
    /// Wheel-reported slot names.
    pub filter_names: Vec<String>,
}

/// Filter wheel status.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterWheelStatusDto {
    /// Current slot.
    pub slot: Option<i32>,
    /// Current filter id.
    pub filter_id: Option<String>,
    /// Current filter name.
    pub filter_name: Option<String>,
    /// Moving.
    pub moving: bool,
}

/// Body of `POST /devices/filter-wheel/select`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FilterSelectRequest {
    /// Filter name or id.
    pub filter: Option<String>,
    /// Slot index.
    pub slot: Option<i32>,
    /// Apply the focus offset delta (default true).
    pub apply_focus_offset: Option<bool>,
}

/// Entry of `GET /devices/filter-wheel/filters`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterDto {
    /// Filter id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Slot.
    pub slot: i32,
    /// Focus offset, steps.
    pub focus_offset_steps: i32,
    /// Currently in the beam.
    pub current: bool,
}

/// Slot and name pair used by `filterWheel.changed`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterPositionDto {
    /// Slot.
    pub slot: i32,
    /// Name.
    pub filter_name: Option<String>,
}
