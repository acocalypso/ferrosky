// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PlayModelStore.cs

//! In-memory keyed store of learned backlash play models ([`PlayModelState`]) with JSON
//! persistence through strings only; the host decides where the JSON lives. Keyed by profile +
//! mount like the pulse model: the Dec gear belongs to the mount. Not thread-safe.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Serialize};

use super::play_model_backlash::PlayModelState;
use super::pulse_model_store::PulseModelKey;

/// An in-memory store of learned play models. The host handles filesystem persistence.
#[derive(Clone, Debug, Default)]
pub struct PlayModelStore {
    entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Serialize)]
struct Entry {
    key: PulseModelKey,
    state: PlayModelState,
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
    state: Option<PlayModelState>,
}

impl PlayModelStore {
    /// Current JSON format version.
    pub const FORMAT_VERSION: i32 = 1;

    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored play models.
    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Stores or replaces one model.
    pub fn set(&mut self, key: &PulseModelKey, state: PlayModelState) {
        self.entries.insert(
            key.storage_key(),
            Entry {
                key: key.clone(),
                state,
            },
        );
    }

    /// The stored state of one model.
    #[must_use]
    pub fn get(&self, key: &PulseModelKey) -> Option<&PlayModelState> {
        self.entries.get(&key.storage_key()).map(|e| &e.state)
    }

    /// Removes the model, returning whether it existed.
    pub fn remove(&mut self, key: &PulseModelKey) -> bool {
        self.entries.remove(&key.storage_key()).is_some()
    }

    /// Writes the store as indented JSON.
    ///
    /// # Errors
    /// Returns a serialization error when a state cannot be encoded.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&Document {
            version: Self::FORMAT_VERSION,
            entries: self.entries.values().collect(),
        })
    }

    /// Parses a store. Incomplete entries are skipped.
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
                "Unsupported backlash play model store version {version}"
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::clock::Time;

    #[test]
    fn round_trip_and_version_check() {
        let mut store = PlayModelStore::new();
        let key = PulseModelKey::new("p", "m");
        store.set(
            &key,
            PlayModelState {
                learned_at: Time::constant(1_768_507_200, 0),
                calibrated_weights: None,
                log_posterior: vec![0.0, -2.0],
                learned_windows: 3.0,
            },
        );
        let json = store.to_json().unwrap();
        let back = PlayModelStore::from_json(&json).unwrap();
        assert_eq!(back.count(), 1);
        assert_eq!(back.get(&key), store.get(&key));
        assert!(PlayModelStore::from_json(r#"{"version":2,"entries":[]}"#).is_err());
        assert_eq!(PlayModelStore::from_json("null").unwrap().count(), 0);
        assert!(store.remove(&key));
        assert!(!store.remove(&key));
    }
}
