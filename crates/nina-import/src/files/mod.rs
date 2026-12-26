// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Read the other files of a N.I.N.A. installation: profiles, horizon files and target lists.
//!
//! The input is untrusted: its size is limited, document type declarations (and so entity
//! expansion) are refused, and no path inside it is opened. [`parse`] only describes what
//! would be taken; the daemon decides about conflicts and writes.

mod horizon;
mod profile;
mod targets;
mod xml;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use profile::{ProfileImport, TrainedFlat};
pub use targets::{ImportTarget, TargetImport};

/// Largest file that is read.
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

/// What a file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ImportKind {
    /// An equipment profile (`*.profile`).
    Profile,
    /// A horizon file (`.hrz`, `.hpts`).
    Horizon,
    /// Targets: a target set or a sequence of the simple sequencer (XML), or a CSV list.
    Targets,
}

/// What happens to one value of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum LineStatus {
    /// It is taken.
    Take,
    /// It replaces something that exists, which needs the permission to overwrite.
    Replace,
    /// Something with this name exists and stays.
    Keep,
    /// It is not taken; the reason says why.
    Skip,
}

/// One value of the file and what happens to it.
///
/// `field` and `reason` are stable ids that clients translate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportLine {
    /// What the value is, for example `focalLength`.
    pub field: String,
    /// Name of the item it belongs to (a filter, device or target).
    pub name: Option<String>,
    /// The value as text.
    pub value: String,
    /// What happens to it.
    pub status: LineStatus,
    /// Why it is kept or skipped.
    pub reason: Option<String>,
}

impl ImportLine {
    /// A value that is taken.
    #[allow(clippy::needless_pass_by_value)] // Callers hand over numbers and short strings.
    pub fn take(field: &str, value: impl ToString) -> Self {
        Self {
            field: field.to_owned(),
            name: None,
            value: value.to_string(),
            status: LineStatus::Take,
            reason: None,
        }
    }

    /// A value that is not taken.
    #[allow(clippy::needless_pass_by_value)] // Like `take`.
    pub fn skip(field: &str, value: impl ToString, reason: &str) -> Self {
        Self {
            status: LineStatus::Skip,
            reason: Some(reason.to_owned()),
            ..Self::take(field, value)
        }
    }

    /// The same line for one named item.
    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// The content of a file, ready to be applied.
#[derive(Debug)]
pub enum Payload {
    /// A new equipment profile.
    Profile(Box<ProfileImport>),
    /// A horizon profile.
    Horizon(Vec<ferrosky_profile::HorizonPoint>),
    /// Saved targets and, for sequencer XML, a sequence.
    Targets(Box<TargetImport>),
}

/// A read file.
#[derive(Debug)]
pub struct Parsed {
    /// What the file holds.
    pub kind: ImportKind,
    /// What would be taken and what not.
    pub lines: Vec<ImportLine>,
    /// The values themselves.
    pub payload: Payload,
}

/// A file to preview or take over.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportRequest {
    /// File name; only its ending is used.
    pub file_name: String,
    /// The text of the file, at most 2 MiB.
    pub content: String,
    /// Name of the new profile; the profile's own name without it.
    #[serde(default)]
    pub profile_name: Option<String>,
    /// Replace a horizon or saved targets of the same name.
    #[serde(default)]
    pub overwrite: bool,
}

/// What a file would change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    /// What the file holds.
    pub kind: ImportKind,
    /// Every value and what happens to it.
    pub lines: Vec<ImportLine>,
    /// Name of the profile that a profile file creates.
    pub profile_name: Option<String>,
    /// The sequence of a sequencer XML file. Not loaded and not saved.
    pub sequence: Option<crate::ImportResult>,
}

/// What a file changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    /// What the file holds.
    pub kind: ImportKind,
    /// The new profile. It is not the active one.
    pub profile_id: Option<uuid::Uuid>,
    /// Name of the new profile.
    pub profile_name: Option<String>,
    /// Saved targets, horizon points or trained flats that are new.
    pub added: u32,
    /// Saved targets or horizons that were replaced.
    pub replaced: u32,
    /// Saved targets or horizons that stayed because they exist.
    pub kept: u32,
}

/// Why a file cannot be read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    /// The file is larger than [`MAX_FILE_BYTES`].
    #[error("the file is larger than 2 MiB")]
    TooLarge,
    /// The file is damaged, or XML with a document type declaration.
    #[error("the file cannot be read: {0}")]
    Unreadable(String),
    /// The file is none of the supported kinds.
    #[error("this is not a N.I.N.A. profile, horizon file or target list")]
    UnknownFormat,
}

impl FileError {
    /// Stable reason id for clients.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::TooLarge => "nina-import-too-large",
            Self::Unreadable(_) => "nina-import-unreadable",
            Self::UnknownFormat => "nina-import-unknown-format",
        }
    }
}

/// Read a file. `file_name` only helps to tell the kinds apart; nothing is opened.
///
/// # Errors
/// The file is too large, damaged or of an unknown kind.
pub fn parse(file_name: &str, content: &str) -> Result<Parsed, FileError> {
    if content.len() > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    let text = content.trim_start_matches('\u{feff}').trim_start();
    let name = file_name.to_ascii_lowercase();
    let ends = |suffix: &str| name.ends_with(suffix);
    if text.starts_with('<') {
        let document = xml::parse(text)?;
        let root = document.root_element();
        return match root.tag_name().name() {
            "Profile" => Ok(profile::read(root)),
            "CaptureSequenceList" | "ArrayOfCaptureSequenceList" => targets::read_xml(root, text),
            _ => Err(FileError::UnknownFormat),
        };
    }
    if ends(".hpts") || text.starts_with('[') {
        return horizon::read_hpts(text);
    }
    if ends(".csv") || targets::looks_like_csv(text) {
        return targets::read_csv(text);
    }
    horizon::read(text)
}

/// Shorten a value for the preview.
pub(crate) fn shorten(value: &str) -> String {
    match value.char_indices().nth(120) {
        Some((end, _)) => format!("{}...", &value[..end]),
        None => value.to_owned(),
    }
}
