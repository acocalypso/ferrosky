// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! DTOs of the plugin routes under `/plugins` (P1, T168).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::Scope;
use crate::plugin::PluginRunState;

/// How far the catalogue vouches for a plugin. The catalogue vouches for origin and integrity,
/// not for the code.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum PluginTrustDto {
    /// Listed as official and signed with the listed key.
    Official,
    /// Listed in the catalogue and signed with the listed author key.
    Catalog,
    /// Not listed: installed from an uploaded archive signed by its author.
    #[default]
    Unlisted,
}

/// An API route a plugin calls, with the scope it needs there.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginRoutePermissionDto {
    /// Route path prefix below `/api/v1`.
    pub path: String,
    /// Scope needed for the route.
    pub scope: Scope,
}

/// What a plugin asks for beyond its scope (`plugin.toml` `[permissions]`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginPermissionsDto {
    /// Outbound network access (informational; the plugin runs as the daemon's user).
    pub network: bool,
    /// Read access to camera frame streams.
    pub frame_stream: bool,
    /// Device kinds (`camera`, `mount`, `focuser`, `filterWheel`, `rotator`, `guider`, `dome`,
    /// `switch`, `weather`, `flatPanel`, `safety`).
    pub devices: Vec<String>,
    /// API routes the plugin calls.
    #[serde(default)]
    pub routes: Vec<PluginRoutePermissionDto>,
}

/// The permissions the user granted (a subset of the request).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginGrantedPermissionsDto {
    /// Network access granted.
    pub network: bool,
    /// Frame streams granted.
    pub frame_stream: bool,
    /// Device kinds granted; the plugin token is refused on other device routes.
    pub devices: Vec<String>,
}

/// Process state of a plugin.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginStateDto {
    /// State.
    pub state: PluginRunState,
    /// Process id while a process exists.
    pub pid: Option<u32>,
    /// Crashes counted in the current 10-minute window.
    pub crashes: u32,
    /// Milliseconds until the next restart attempt, while waiting after a crash.
    pub restart_in_ms: Option<u64>,
    /// Last error (crash, refused handshake, missed heartbeats).
    pub error: Option<String>,
}

/// A declared sequencer instruction or trigger.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginExtensionItemDto {
    /// Kind, unique within the plugin.
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
}

/// The extensions a plugin declares in its manifest.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginExtensionsDto {
    /// Sequencer instructions.
    pub instructions: Vec<PluginExtensionItemDto>,
    /// Sequencer triggers.
    pub triggers: Vec<PluginExtensionItemDto>,
    /// The plugin declares a settings section.
    pub settings: bool,
    /// Number of declared UI panels (`GET /plugins/{id}/ui` returns them).
    pub panels: u32,
}

/// The extensions a running plugin registered on its channel.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegisteredDto {
    /// Instruction kinds served.
    pub instructions: Vec<String>,
    /// Trigger kinds served.
    pub triggers: Vec<String>,
    /// The plugin serves its settings section.
    pub settings: bool,
    /// Ids of the UI panels served.
    pub panels: Vec<String>,
    /// Route paths (relative to `/plugins/{id}/api`) served.
    pub routes: Vec<String>,
}

/// The last health report of a running plugin.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginHealthDto {
    /// The plugin works normally.
    pub ok: bool,
    /// Optional status text.
    pub message: Option<String>,
}

/// An installed plugin.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginDto {
    /// Plugin id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Active version.
    pub version: String,
    /// Kept previous version (the rollback target).
    pub previous_version: Option<String>,
    /// SPDX licence expression.
    pub license: String,
    /// Source repository.
    pub repository: String,
    /// Trust level of the active version.
    pub trust: PluginTrustDto,
    /// Starts with the daemon.
    pub enabled: bool,
    /// Process state.
    pub state: PluginStateDto,
    /// Highest API scope requested by the manifest.
    pub scope: Scope,
    /// Requested permissions.
    pub permissions: PluginPermissionsDto,
    /// Granted permissions.
    pub granted: PluginGrantedPermissionsDto,
    /// Declared extensions.
    pub extensions: PluginExtensionsDto,
    /// Extensions the running plugin registered; `null` while it does not run.
    pub registered: Option<PluginRegisteredDto>,
    /// Last health report; `null` while it does not run.
    pub health: Option<PluginHealthDto>,
    /// A running sequence uses the plugin (update, rollback, remove, disable and stop are
    /// refused with `409 plugin-in-use`).
    pub in_use: bool,
}

/// `GET /plugins`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginListDto {
    /// Installed plugins, sorted by id.
    pub items: Vec<PluginDto>,
}

/// A released version in the catalogue.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogReleaseDto {
    /// Version.
    pub version: String,
    /// Compatible Ferrosky range.
    pub ferrosky: String,
    /// Plugin channel protocol.
    pub protocol: u32,
    /// Target triples with an archive.
    pub targets: Vec<String>,
    /// Installable on this daemon (range, protocol and an archive for its target).
    pub compatible: bool,
}

/// A plugin listed in the catalogue.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogEntryDto {
    /// Plugin id.
    pub id: String,
    /// Source repository.
    pub repository: String,
    /// Owning GitHub handle.
    pub owner: String,
    /// Short description.
    pub description: String,
    /// Categories.
    pub categories: Vec<String>,
    /// SPDX licence expression.
    pub license: String,
    /// `official` or `catalog`.
    pub trust: PluginTrustDto,
    /// Releases, as listed.
    pub releases: Vec<PluginCatalogReleaseDto>,
    /// The installed version, if the plugin is installed.
    pub installed: Option<String>,
}

/// `GET /plugins/catalog`: the cached catalogue index.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogDto {
    /// A catalogue index is cached; `false` with an empty list otherwise.
    pub cached: bool,
    /// The index signature was verified with the embedded catalogue key.
    pub verified: bool,
    /// When the index was generated (RFC 3339), if cached.
    pub generated_at: Option<String>,
    /// Configured catalogue URL (`[plugins] catalogUrl`).
    pub url: Option<String>,
    /// Listed plugins.
    pub entries: Vec<PluginCatalogEntryDto>,
}

/// JSON body of `POST /plugins/install` (a catalogue install).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallRequest {
    /// Catalogue id.
    pub id: String,
    /// Version; absent picks the newest compatible release.
    #[serde(default)]
    pub version: Option<String>,
    /// Enable and start the plugin after installing (default true).
    #[serde(default)]
    pub enable: Option<bool>,
}

/// JSON body of `POST /plugins/{id}/update` (a catalogue update). An empty body updates to the
/// newest compatible release.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateRequest {
    /// Version; absent picks the newest compatible release.
    #[serde(default)]
    pub version: Option<String>,
}

/// `GET /plugins/{id}/logs`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogsDto {
    /// Plugin id.
    pub id: String,
    /// The last lines of the plugin's stdout and stderr log, oldest first.
    pub lines: Vec<String>,
}

/// `GET /plugins/{id}/ui`: the declarative panels the running plugin registered.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginUiDto {
    /// Plugin id.
    pub id: String,
    /// Panels as declared in the manifest: `{id, title, placement, items}`, limited to the ones
    /// the running plugin registered. Empty while it does not run. `items` can hold types of a
    /// newer version; show a placeholder for them.
    #[schema(value_type = Vec<Object>)]
    pub panels: Vec<Value>,
}
