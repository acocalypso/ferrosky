// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! New versions of Ferrosky.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Timestamp;

/// Who can install an update on the computer of the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum UpdateMethod {
    /// The daemon, with `POST /system/update/install`.
    Daemon,
    /// The Ferrosky desktop app on that computer.
    DesktopApp,
    /// A person with administrator rights, with `ferrosky update` on that computer.
    Command,
    /// Only by hand: Ferrosky was unpacked or built from source.
    Manual,
    /// Added by a newer daemon.
    #[serde(other)]
    Unknown,
}

/// Which releases are offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum UpdateChannel {
    /// Finished releases.
    Stable,
    /// Pre-releases too, for people who like to test.
    Beta,
    /// Added by a newer daemon.
    #[serde(other)]
    Unknown,
}

/// The changes of one version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChangesDto {
    /// The version.
    pub version: String,
    /// What changed, as Markdown.
    pub notes: String,
}

/// A version that is newer than the installed one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReleaseDto {
    /// The version.
    pub version: String,
    /// When it was published.
    pub published: Timestamp,
    /// Size of the download for this computer. Absent when the release has no package for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Page of the release for a browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// The changes since the installed version, newest first.
    pub changes: Vec<UpdateChangesDto>,
}

/// How an update ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum UpdateOutcome {
    /// The new version runs.
    Installed,
    /// The new version did not start; the previous one runs again with its settings.
    WentBack,
    /// It failed.
    Failed,
    /// Added by a newer daemon.
    #[serde(other)]
    Unknown,
}

/// The last update that was installed or failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateResultDto {
    /// How it ended.
    pub outcome: UpdateOutcome,
    /// The version that was to be installed.
    pub version: String,
    /// The version before.
    pub from: String,
    /// Stable id of the reason of a failure (`update-unreachable`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What went wrong, in English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// When it ended.
    pub at: Timestamp,
}

/// `GET /system/update`, and the payload of `update.state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStateDto {
    /// The version of the daemon.
    pub installed_version: String,
    /// The daemon knows where releases come from. Without it nothing is looked up.
    pub configured: bool,
    /// Look for a new version once a day.
    pub daily: bool,
    /// Which releases are offered. Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<UpdateChannel>,
    /// The last look that worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<Timestamp>,
    /// Reason id of the last look, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_error: Option<String>,
    /// Who can install an update here.
    pub method: UpdateMethod,
    /// The new version. Absent when the installed one is the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<UpdateReleaseDto>,
    /// How the last update ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<UpdateResultDto>,
}

/// `PUT /system/update`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSettingsRequest {
    /// Look for a new version once a day.
    pub daily: bool,
    /// Which releases are offered. Another choice starts a look at once. Absent leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<UpdateChannel>,
}

/// `POST /system/update/install`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateInstallRequest {
    /// The version the user has confirmed.
    pub version: String,
}
