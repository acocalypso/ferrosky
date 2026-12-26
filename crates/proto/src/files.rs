// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Configured file roots, file entries and write requests.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Filesystem roots exposed by the daemon configuration.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileRoots {
    /// Root aliases, without host paths.
    pub roots: Vec<String>,
}

/// Regular file or directory below a configured root.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    /// Name relative to the containing directory.
    pub name: String,
    /// Whether this entry is a directory.
    pub directory: bool,
    /// Regular file size, if applicable.
    pub size_bytes: Option<u64>,
    /// Modification time supplied by the filesystem.
    pub modified_at: Option<Timestamp>,
}

/// Directory listing and its lexical continuation cursor.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileList {
    /// Sorted entries.
    pub entries: Vec<FileEntry>,
    /// Pass this as `after` for the next page.
    pub next_after: Option<String>,
}

/// Relative path for an operation such as creating a directory.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FilePathRequest {
    /// Slash-separated path relative to the selected root.
    pub path: String,
}

/// Move a file or directory within one root.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FileRenameRequest {
    /// Existing relative path.
    pub from: String,
    /// Destination relative path.
    pub to: String,
}

/// One FITS-compatible header card.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileHeaderCard {
    /// Keyword.
    pub key: String,
    /// Card value.
    pub value: crate::AnyJson,
    /// Optional explanatory comment.
    pub comment: String,
}
