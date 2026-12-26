// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PeriodicErrorStore.cs

//! Versioned storage of learned worm curves, keyed by equipment profile and mount.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::periodic_error::PeriodicErrorModel;

/// Identity of the mount that produced a curve within its equipment profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PeriodicErrorKey {
    /// Stable profile identifier.
    pub profile_id: String,
    /// Mount identifier.
    pub mount_name: String,
}

impl PeriodicErrorKey {
    /// Combined storage key.
    #[must_use]
    pub fn storage_key(&self) -> String {
        format!("{}|{}", self.profile_id, self.mount_name)
    }
}

/// Version or encoding error in a periodic-error store document.
#[derive(Debug, thiserror::Error)]
pub enum PeriodicErrorStoreError {
    /// A malformed document or entry.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The document uses a newer, unsupported schema.
    #[error("unsupported periodic error store version {0}")]
    UnsupportedVersion(i32),
}

/// In-memory curve store. The host supplies and persists the serialized document.
#[derive(Debug, Default)]
pub struct PeriodicErrorStore {
    entries: BTreeMap<String, Entry>,
}

impl PeriodicErrorStore {
    /// Current JSON document schema version.
    pub const FORMAT_VERSION: i32 = 1;

    /// Construct an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored mount curves.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether any curves are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Store or replace the curve for one profile and mount.
    pub fn set(&mut self, key: PeriodicErrorKey, model: PeriodicErrorModel) {
        self.entries.insert(key.storage_key(), Entry { key, model });
    }

    /// Read the stored curve for one profile and mount.
    #[must_use]
    pub fn get(&self, key: &PeriodicErrorKey) -> Option<&PeriodicErrorModel> {
        self.entries
            .get(&key.storage_key())
            .map(|entry| &entry.model)
    }

    /// Remove a curve. Returns true if the key had a stored curve.
    pub fn remove(&mut self, key: &PeriodicErrorKey) -> bool {
        self.entries.remove(&key.storage_key()).is_some()
    }

    /// Serialize the store as an indented JSON document.
    pub fn to_json(&self) -> Result<String, PeriodicErrorStoreError> {
        #[derive(Serialize)]
        struct Document<'a> {
            version: i32,
            entries: Vec<&'a Entry>,
        }

        Ok(serde_json::to_string_pretty(&Document {
            version: Self::FORMAT_VERSION,
            entries: self.entries.values().collect(),
        })?)
    }

    /// Read an existing document, skipping entries without a complete coefficient pair.
    ///
    /// The consumer separately checks whether the model is safe to restore to the estimator.
    pub fn from_json(json: &str) -> Result<Self, PeriodicErrorStoreError> {
        #[derive(Deserialize)]
        struct StoredEntry {
            key: Option<PeriodicErrorKey>,
            model: Option<PeriodicErrorModel>,
        }

        #[derive(Deserialize)]
        struct Document {
            #[serde(default)]
            version: i32,
            entries: Option<Vec<Option<StoredEntry>>>,
        }

        let mut store = Self::new();
        let Some(Document {
            version,
            entries: Some(entries),
        }) = serde_json::from_str(json)?
        else {
            return Ok(store);
        };
        if version > Self::FORMAT_VERSION {
            return Err(PeriodicErrorStoreError::UnsupportedVersion(version));
        }
        for entry in entries.into_iter().flatten() {
            if let StoredEntry {
                key: Some(key),
                model: Some(model),
            } = entry
                && model.period_seconds > 0.0
                && !model.sin.is_empty()
                && model.sin.len() == model.cos.len()
            {
                store.set(key, model);
            }
        }
        Ok(store)
    }
}

#[derive(Debug, Serialize)]
struct Entry {
    key: PeriodicErrorKey,
    model: PeriodicErrorModel,
}
