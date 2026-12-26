// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Diagnostics bundle DTOs (`/system/diagnostics`, T80).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Options of a diagnostics bundle: the JSON body of `POST /system/diagnostics` and the query
/// of `GET /system/diagnostics/preview`. Every field is optional.
#[derive(Serialize, Deserialize, ToSchema, IntoParams, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct DiagnosticsOptions {
    /// Days of daemon and guide logs to include (1-14, default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    /// Include the internal guider's guide logs (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_guide_logs: Option<bool>,
    /// Include the zip archives of the three newest guide incidents (default `false`; the
    /// incident list is always included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_incidents: Option<bool>,
    /// Keep the site latitude and longitude unmasked (default `false`: rounded to 1 decimal in
    /// structured data and masked in the logs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_location: Option<bool>,
    /// Keep the profile's observer and observatory names (default `false`: masked as
    /// `<observer>` and `<observatory>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_site_names: Option<bool>,
}

/// One file of a diagnostics bundle.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsFileDto {
    /// Path inside the zip (`summary.json`, `logs/ferroskyd.2026-12-02.log`, ...).
    pub path: String,
    /// Uncompressed size, bytes.
    pub size_bytes: u64,
    /// True when the size is an estimate (files generated only while the bundle is written,
    /// such as incident archives).
    #[serde(default)]
    pub estimated: bool,
}

/// Body of `GET /system/diagnostics/preview`: what a bundle with these options would contain.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsPreviewDto {
    /// Suggested file name (`ferrosky-diagnostics-<instance>-<yyyyMMdd-HHmmss>.zip`, UTC).
    pub file_name: String,
    /// The files, in bundle order.
    pub files: Vec<DiagnosticsFileDto>,
    /// Sum of the uncompressed sizes, bytes.
    pub total_bytes: u64,
    /// The effective options after defaults and limits.
    pub options: DiagnosticsOptions,
    /// What is redacted or masked, one line each.
    pub redactions: Vec<String>,
}
