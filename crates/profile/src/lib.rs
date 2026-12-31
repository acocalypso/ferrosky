// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Typed profile and settings model with atomic, power-cut-safe persistence.
//!
//! Ferrosky's own schema (not NINA-shaped). The settings DTOs double as wire types and derive
//! [`utoipa::ToSchema`]; [`ProfileStore::json_schema`] exports a JSON Schema (draft 2020-12).

pub mod migrate;
pub mod patch;
pub mod secret;
pub mod settings;
pub mod store;
pub mod validate;

pub use secret::SecretStatus;
pub use settings::{
    AppSettings, CameraDefaults, DeviceSelection, DeviceSelections, DitherSettings, FileFormat,
    FilterSettings, FitsCompression, FitsSettings, GuidingSettings, GuidingSource, HorizonPoint,
    ImagingSettings, InternalGuiderOptions, NameTemplates, Phd2Settings, PreviewSettings,
    SCHEMA_VERSION, Settings, SiteSettings, StretchSettings, TargetFavorite, TelescopeSettings,
    XisfChecksum, XisfCompression, XisfSettings,
};
pub use store::{
    PLUGINS_KEY, PluginSettings, Profile, ProfileError, ProfileStore, ProfileSummary, read_active,
};
pub use validate::{NAME_TOKENS, Violation};
