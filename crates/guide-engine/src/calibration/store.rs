// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationStore.cs

//! Port of `Calibration/CalibrationStore.cs`: an in-memory keyed store of calibrations with JSON
//! persistence through strings and streams only; the host decides where the JSON lives.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use super::calibration_data::CalibrationData;
use crate::core::optics::GuideOptics;

/// Current JSON format version.
pub const FORMAT_VERSION: i32 = 1;

/// Relative pixel size / focal length difference that invalidates a calibration.
pub const RELATIVE_TOLERANCE: f64 = 0.01;

/// Key of a stored calibration: profile + guide camera + mount + binning + focal length.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationKey {
    /// Profile id.
    pub profile_id: String,
    /// Guide camera name.
    pub camera_name: String,
    /// Mount name.
    pub mount_name: String,
    /// Binning.
    pub binning: i32,
    /// Focal length, mm.
    pub focal_length_mm: f64,
}

impl CalibrationKey {
    /// Creates a key.
    #[must_use]
    pub fn new(
        profile_id: &str,
        camera_name: &str,
        mount_name: &str,
        binning: i32,
        focal_length_mm: f64,
    ) -> Self {
        Self {
            profile_id: profile_id.to_string(),
            camera_name: camera_name.to_string(),
            mount_name: mount_name.to_string(),
            binning,
            focal_length_mm,
        }
    }

    /// Normalised string form used for lookups (focal length rounded to 0.1 mm, names
    /// case-sensitive).
    #[must_use]
    pub fn storage_key(&self) -> String {
        let focal = (self.focal_length_mm * 10.0).round_ties_even() / 10.0;
        format!(
            "{}|{}|{}|{}|{:.1}",
            self.profile_id, self.camera_name, self.mount_name, self.binning, focal
        )
    }
}

/// Validity of a stored calibration against the current optics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalibrationValidity {
    /// Usable.
    Valid,
    /// No calibration stored for the key.
    NotFound,
    /// The stored data itself is not a usable calibration.
    Invalid,
    /// The pixel size changed.
    PixelSizeChanged,
    /// The focal length changed.
    FocalLengthChanged,
    /// The binning changed.
    BinningChanged,
}

/// Result of [`CalibrationStore::lookup`].
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationLookup {
    /// Validity against the current optics.
    pub validity: CalibrationValidity,
    /// The stored calibration, if any.
    pub calibration: Option<CalibrationData>,
}

impl CalibrationLookup {
    /// The calibration when it may be used, else `None`.
    #[must_use]
    pub fn usable(&self) -> Option<&CalibrationData> {
        if self.validity == CalibrationValidity::Valid {
            self.calibration.as_ref()
        } else {
            None
        }
    }
}

/// Error reading or writing a calibration store.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationStoreError {
    /// Malformed JSON.
    #[error("calibration JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The document was written by a newer format.
    #[error("Unsupported calibration store version {0}")]
    UnsupportedVersion(i32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    key: CalibrationKey,
    calibration: CalibrationData,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Document {
    version: i32,
    entries: Option<Vec<Option<PartialEntry>>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PartialEntry {
    key: Option<CalibrationKey>,
    calibration: Option<CalibrationData>,
}

/// In-memory keyed store of calibrations with JSON persistence. Not thread-safe.
#[derive(Debug, Clone, Default)]
pub struct CalibrationStore {
    // insertion ordered; a store holds a handful of entries
    entries: Vec<(String, Entry)>,
}

impl CalibrationStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored calibrations.
    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// All stored keys and calibrations.
    pub fn entries(&self) -> impl Iterator<Item = (&CalibrationKey, &CalibrationData)> {
        self.entries.iter().map(|(_, e)| (&e.key, &e.calibration))
    }

    /// Stores (or replaces) the calibration of a key.
    pub fn set(&mut self, key: &CalibrationKey, calibration: CalibrationData) {
        let sk = key.storage_key();
        let entry = Entry {
            key: key.clone(),
            calibration,
        };
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == sk) {
            slot.1 = entry;
        } else {
            self.entries.push((sk, entry));
        }
    }

    /// The calibration of a key.
    #[must_use]
    pub fn try_get(&self, key: &CalibrationKey) -> Option<&CalibrationData> {
        let sk = key.storage_key();
        self.entries
            .iter()
            .find(|(k, _)| *k == sk)
            .map(|(_, e)| &e.calibration)
    }

    /// Removes the calibration of a key; true when there was one.
    pub fn remove(&mut self, key: &CalibrationKey) -> bool {
        let sk = key.storage_key();
        let before = self.entries.len();
        self.entries.retain(|(k, _)| *k != sk);
        self.entries.len() != before
    }

    /// Removes all calibrations of a profile (e.g. PHD2 `clear_calibration` for the profile).
    /// Returns how many were removed.
    pub fn remove_profile(&mut self, profile_id: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|(_, e)| e.key.profile_id != profile_id);
        before - self.entries.len()
    }

    /// Removes everything.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Looks up a calibration and checks it against the current optics.
    #[must_use]
    pub fn lookup(&self, key: &CalibrationKey, current_optics: &GuideOptics) -> CalibrationLookup {
        match self.try_get(key) {
            None => CalibrationLookup {
                validity: CalibrationValidity::NotFound,
                calibration: None,
            },
            Some(cal) => CalibrationLookup {
                validity: Self::check_validity(cal, current_optics),
                calibration: Some(cal.clone()),
            },
        }
    }

    /// Checks a calibration against the current optics: invalid when the pixel size, focal length
    /// (by more than [`RELATIVE_TOLERANCE`]) or binning changed. Unknown (0) values on either
    /// side are not compared.
    #[must_use]
    pub fn check_validity(
        cal: &CalibrationData,
        current_optics: &GuideOptics,
    ) -> CalibrationValidity {
        if !cal.is_valid() {
            return CalibrationValidity::Invalid;
        }

        if differs(cal.pixel_size_um, current_optics.pixel_size_um) {
            return CalibrationValidity::PixelSizeChanged;
        }

        if differs(cal.focal_length_mm, current_optics.focal_length_mm) {
            return CalibrationValidity::FocalLengthChanged;
        }

        if cal.binning != current_optics.binning {
            return CalibrationValidity::BinningChanged;
        }

        CalibrationValidity::Valid
    }

    /// The store as indented JSON.
    ///
    /// # Errors
    /// Serialisation failure.
    pub fn to_json(&self) -> Result<String, CalibrationStoreError> {
        Ok(serde_json::to_string_pretty(&self.to_document())?)
    }

    /// Writes the store as indented JSON.
    ///
    /// # Errors
    /// Serialisation or I/O failure.
    pub fn save<W: Write>(&self, writer: W) -> Result<(), CalibrationStoreError> {
        serde_json::to_writer_pretty(writer, &self.to_document())?;
        Ok(())
    }

    /// Parses a store.
    ///
    /// # Errors
    /// Malformed input or a newer format version.
    pub fn from_json(json: &str) -> Result<Self, CalibrationStoreError> {
        Self::from_document(serde_json::from_str(json)?)
    }

    /// Reads a store.
    ///
    /// # Errors
    /// Malformed input, I/O failure or a newer format version.
    pub fn load<R: Read>(reader: R) -> Result<Self, CalibrationStoreError> {
        Self::from_document(serde_json::from_reader(reader)?)
    }

    /// Serialises one calibration.
    ///
    /// # Errors
    /// Serialisation failure.
    pub fn serialize_calibration(cal: &CalibrationData) -> Result<String, CalibrationStoreError> {
        Ok(serde_json::to_string_pretty(cal)?)
    }

    /// Parses one calibration.
    ///
    /// # Errors
    /// Malformed input.
    pub fn deserialize_calibration(json: &str) -> Result<CalibrationData, CalibrationStoreError> {
        Ok(serde_json::from_str(json)?)
    }

    fn to_document(&self) -> Document {
        Document {
            version: FORMAT_VERSION,
            entries: Some(
                self.entries
                    .iter()
                    .map(|(_, e)| {
                        Some(PartialEntry {
                            key: Some(e.key.clone()),
                            calibration: Some(e.calibration.clone()),
                        })
                    })
                    .collect(),
            ),
        }
    }

    fn from_document(doc: Document) -> Result<Self, CalibrationStoreError> {
        let mut store = Self::new();
        let Some(entries) = doc.entries else {
            return Ok(store);
        };

        if doc.version > FORMAT_VERSION {
            return Err(CalibrationStoreError::UnsupportedVersion(doc.version));
        }

        for e in entries.into_iter().flatten() {
            if let (Some(key), Some(cal)) = (e.key, e.calibration) {
                store.set(&key, cal);
            }
        }

        Ok(store)
    }
}

fn differs(stored: f64, current: f64) -> bool {
    stored > 0.0 && current > 0.0 && (stored - current).abs() > RELATIVE_TOLERANCE * stored
}
