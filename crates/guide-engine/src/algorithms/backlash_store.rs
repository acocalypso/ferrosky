// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/BacklashStore.cs

//! Port of `Algorithms/BacklashStore.cs`: in-memory keyed store of learned Dec backlash pulses
//! ([`BacklashState`]) with JSON persistence through strings only; the host decides where the
//! JSON lives. Keyed like the pulse model (profile + mount: the gears belong to the mount).
//! Not thread-safe.

use serde::de::Error as _;
use serde::{Deserialize, Serialize};

use super::backlash_compensation::BacklashState;
use super::pulse_model_store::PulseModelKey;

/// Current JSON format version.
pub const FORMAT_VERSION: i32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateDto {
    set_pulse_ms: i32,
    pulse_ms: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EntryDto {
    key: Option<PulseModelKey>,
    state: Option<StateDto>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DocumentDto {
    #[serde(default)]
    version: i32,
    entries: Option<Vec<Option<EntryDto>>>,
}

#[derive(Debug, Clone)]
struct Entry {
    key: PulseModelKey,
    state: BacklashState,
}

/// In-memory keyed store of learned Dec backlash pulses.
#[derive(Debug, Clone, Default)]
pub struct BacklashStore {
    entries: Vec<Entry>,
}

impl BacklashStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored entries.
    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Stores (or replaces) the state of `key`.
    pub fn set(&mut self, key: &PulseModelKey, state: BacklashState) {
        let sk = key.storage_key();
        if let Some(e) = self.entries.iter_mut().find(|e| e.key.storage_key() == sk) {
            *e = Entry {
                key: key.clone(),
                state,
            };
        } else {
            self.entries.push(Entry {
                key: key.clone(),
                state,
            });
        }
    }

    /// The state stored for `key`.
    #[must_use]
    pub fn get(&self, key: &PulseModelKey) -> Option<BacklashState> {
        let sk = key.storage_key();
        self.entries
            .iter()
            .find(|e| e.key.storage_key() == sk)
            .map(|e| e.state)
    }

    /// The store as indented JSON (camelCase, like the C# serializer options).
    ///
    /// # Panics
    ///
    /// Never: serialisation of these plain records cannot fail (the fallback is an empty
    /// string).
    #[must_use]
    pub fn to_json(&self) -> String {
        let doc = DocumentDto {
            version: FORMAT_VERSION,
            entries: Some(
                self.entries
                    .iter()
                    .map(|e| {
                        Some(EntryDto {
                            key: Some(e.key.clone()),
                            state: Some(StateDto {
                                set_pulse_ms: e.state.set_pulse_ms,
                                pulse_ms: e.state.pulse_ms,
                            }),
                        })
                    })
                    .collect(),
            ),
        };
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    }

    /// Parses a store.
    ///
    /// # Errors
    ///
    /// Malformed JSON, or a format version newer than [`FORMAT_VERSION`].
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let doc: Option<DocumentDto> = serde_json::from_str(json)?;
        let mut store = Self::new();
        let Some(entries) = doc.as_ref().and_then(|d| d.entries.as_ref()) else {
            return Ok(store);
        };
        let version = doc.as_ref().map_or(0, |d| d.version);
        if version > FORMAT_VERSION {
            return Err(serde_json::Error::custom(format!(
                "Unsupported backlash store version {version}"
            )));
        }

        for e in entries.iter().flatten() {
            if let (Some(key), Some(state)) = (&e.key, &e.state) {
                store.set(
                    key,
                    BacklashState {
                        set_pulse_ms: state.set_pulse_ms,
                        pulse_ms: state.pulse_ms,
                    },
                );
            }
        }

        Ok(store)
    }
}
