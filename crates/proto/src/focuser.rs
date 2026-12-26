// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Focuser DTOs.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Focuser capabilities.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocuserCapabilitiesDto {
    /// Absolute positioning.
    pub absolute: bool,
    /// Maximum position.
    pub max_step: i64,
    /// Maximum single move.
    pub max_increment: Option<i64>,
    /// Step size, micrometres.
    pub step_size_um: Option<f64>,
    /// Temperature compensation available.
    pub temp_comp_available: bool,
}

/// Focuser status.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocuserStatusDto {
    /// Position, steps.
    pub position: i64,
    /// Moving.
    pub moving: bool,
    /// Temperature, deg C.
    pub temperature_c: Option<f64>,
    /// Temperature compensation on.
    pub temperature_compensation: Option<bool>,
    /// Maximum position.
    pub max_step: i64,
    /// Step size, micrometres.
    pub step_size_um: Option<f64>,
}

/// Body of `POST /devices/focuser/move` (exactly one field).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FocuserMoveRequest {
    /// Absolute position.
    pub position: Option<i64>,
    /// Relative move.
    pub delta: Option<i64>,
}

/// Body of `PUT /devices/focuser/temperature-compensation`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TemperatureCompensationRequest {
    /// Enable.
    pub enabled: bool,
}
