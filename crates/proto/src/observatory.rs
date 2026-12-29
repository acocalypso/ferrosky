// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observatory-wide operations: `POST /observatory/open`, `/observatory/stop` and
//! `/observatory/secure`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Body of `POST /observatory/secure`. Every member is optional.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecureObservatoryRequest {
    /// Warm the camera at the end, over the profile's warming duration. The job then holds the
    /// camera until it is warm. Default false.
    #[serde(default)]
    pub warm_camera: Option<bool>,
}

/// Body of `POST /observatory/open`. Every member is optional.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenObservatoryRequest {
    /// Let the dome follow the mount from then on, when both can. Default true.
    #[serde(default)]
    pub follow_dome: Option<bool>,
    /// Start cooling the camera to the target temperature of the profile. Default false.
    #[serde(default)]
    pub cool_camera: Option<bool>,
}

/// What a step of an observatory job did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ObservatoryStepStatus {
    /// The step ran and succeeded.
    Done,
    /// There was nothing to do: no such device, or it was already in the wanted state.
    Skipped,
    /// The step failed. The job then fails too.
    Failed,
}

/// One step of an observatory job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObservatoryStep {
    /// Step name, for example `stop_sequence`, `park_mount` or `close_dome`.
    pub step: String,
    /// Outcome.
    pub status: ObservatoryStepStatus,
    /// What happened, or why the step was skipped or failed.
    pub message: String,
    /// Stable reason of a failed step, as in a problem document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Values for the text of the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reason_args: BTreeMap<String, String>,
}

/// Result of the jobs `observatory.open`, `observatory.stop` and `observatory.secure`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObservatoryResult {
    /// Every step in the order it ran.
    pub steps: Vec<ObservatoryStep>,
}
