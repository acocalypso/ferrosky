// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver-specific property bag (gain presets, fan speed, ASCOM actions, ...).

use serde::{Deserialize, Serialize};

/// Value type of a [`DeviceProperty`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PropertyType {
    /// JSON boolean.
    Boolean,
    /// JSON integer.
    Integer,
    /// JSON number.
    Number,
    /// JSON string.
    String,
    /// One of `choices`.
    Choice,
}

/// One driver-specific property.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceProperty {
    /// Machine name (key used by `set_properties`).
    pub name: String,
    /// Human label.
    pub label: String,
    /// Value type.
    #[serde(rename = "type")]
    pub ty: PropertyType,
    /// Current value.
    pub value: serde_json::Value,
    /// Whether it can be written.
    pub writable: bool,
    /// Minimum (numeric types).
    pub min: Option<f64>,
    /// Maximum (numeric types).
    pub max: Option<f64>,
    /// Step (numeric types).
    pub step: Option<f64>,
    /// Allowed values for [`PropertyType::Choice`].
    pub choices: Option<Vec<String>>,
    /// Unit label.
    pub unit: Option<String>,
}
