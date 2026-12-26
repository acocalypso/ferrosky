// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PulseModelStore.cs

//! Profile- and mount-keyed storage of learned guide-pulse response.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Serialize};

use super::pulse_model::PulseModelState;

/// Key of a stored pulse model: profile + mount, like the periodic error (the gears belong to
/// the mount). Also keys the [`BacklashStore`](super::backlash_store::BacklashStore).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulseModelKey {
    /// Profile id.
    pub profile_id: String,
    /// Mount name.
    pub mount_name: String,
}

impl PulseModelKey {
    /// A key.
    #[must_use]
    pub fn new(profile_id: impl Into<String>, mount_name: impl Into<String>) -> Self {
        Self {
            profile_id: profile_id.into(),
            mount_name: mount_name.into(),
        }
    }

    /// The key as used in the store dictionary: `profile|mount`.
    #[must_use]
    pub fn storage_key(&self) -> String {
        format!("{}|{}", self.profile_id, self.mount_name)
    }
}

/// An in-memory store of learned pulse models. The host handles filesystem persistence.
#[derive(Clone, Debug, Default)]
pub struct PulseModelStore {
    entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Serialize)]
struct Entry {
    key: PulseModelKey,
    state: PulseModelState,
}

#[derive(Serialize)]
struct Document<'a> {
    version: i32,
    entries: Vec<&'a Entry>,
}

#[derive(Deserialize)]
struct ImportedDocument {
    #[serde(default)]
    version: i32,
    entries: Option<Vec<Option<ImportedEntry>>>,
}

#[derive(Deserialize)]
struct ImportedEntry {
    key: Option<PulseModelKey>,
    state: Option<PulseModelState>,
}

impl PulseModelStore {
    /// Current JSON format version.
    pub const FORMAT_VERSION: i32 = 1;

    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored pulse models.
    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Store or replace one model.
    pub fn set(&mut self, key: &PulseModelKey, state: PulseModelState) {
        self.entries.insert(
            key.storage_key(),
            Entry {
                key: key.clone(),
                state,
            },
        );
    }

    /// Retrieve the state of one model.
    #[must_use]
    pub fn get(&self, key: &PulseModelKey) -> Option<&PulseModelState> {
        self.entries.get(&key.storage_key()).map(|e| &e.state)
    }

    /// Remove the model, returning whether it existed.
    pub fn remove(&mut self, key: &PulseModelKey) -> bool {
        self.entries.remove(&key.storage_key()).is_some()
    }

    /// Write the model store to indented JSON.
    ///
    /// # Errors
    /// Returns a serialization error when the state cannot be encoded.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&Document {
            version: Self::FORMAT_VERSION,
            entries: self.entries.values().collect(),
        })
    }

    /// Read a model store from JSON. Incomplete entries are skipped.
    ///
    /// # Errors
    /// Returns a JSON error for malformed input or an unsupported format version.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let mut store = Self::new();
        let Some(ImportedDocument {
            version,
            entries: Some(entries),
        }) = serde_json::from_str(json)?
        else {
            return Ok(store);
        };
        if version > Self::FORMAT_VERSION {
            return Err(serde_json::Error::custom(format!(
                "Unsupported pulse model store version {version}"
            )));
        }
        for entry in entries.into_iter().flatten() {
            if let (Some(key), Some(state)) = (entry.key, entry.state) {
                store.set(&key, state);
            }
        }
        Ok(store)
    }
}
