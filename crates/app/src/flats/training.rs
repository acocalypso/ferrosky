// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Trained flat exposures: one JSON file per camera setting under `<data>/flat-training`.
//!
//! The file name is the SHA-256 of the key array `[profile, camera, filter, binning, gain,
//! offset, readout]`, so a lookup needs no index. Files written before the key was stored
//! inside them still load; they list without key fields.

use std::path::{Path, PathBuf};

use ferrosky_proto::{Timestamp, TrainedExposureDto};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::MAX_EXPOSURE_S;

/// Directory name of the store below the instance data directory.
pub(super) const DIR: &str = "flat-training";

/// Camera setting a trained exposure belongs to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrainingKey {
    pub profile_id: Uuid,
    pub camera_id: String,
    pub filter: Option<String>,
    pub binning: Option<u8>,
    pub gain: Option<i32>,
    pub offset: Option<i32>,
    pub readout_mode: Option<u32>,
}

impl TrainingKey {
    /// Store id: lower-case hex SHA-256 of the key array.
    pub(super) fn id(&self) -> Result<String, String> {
        let key = serde_json::json!([
            self.profile_id,
            self.camera_id,
            self.filter,
            self.binning,
            self.gain,
            self.offset,
            self.readout_mode,
        ]);
        let bytes = serde_json::to_vec(&key).map_err(|error| error.to_string())?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }
}

/// Exposure and brightness found by an auto-exposure or auto-brightness entry.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Calibration {
    pub exposure_s: f64,
    pub brightness: Option<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    exposure_s: f64,
    brightness: Option<u32>,
    #[serde(default)]
    key: Option<TrainingKey>,
    #[serde(default)]
    updated_at: Option<jiff::Timestamp>,
}

/// File of one key.
pub(super) fn path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Store a calibration with its key.
pub(super) async fn save(
    root: PathBuf,
    key: TrainingKey,
    calibration: Calibration,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let file = path(&root, &key.id()?);
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let stored = Stored {
            exposure_s: calibration.exposure_s,
            brightness: calibration.brightness,
            key: Some(key),
            updated_at: Some(jiff::Timestamp::now()),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|error| error.to_string())?;
        ferrosky_core::fsx::atomic_write(&file, &bytes).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Camera id of an exposure that any camera of the profile may use: imported from another
/// program, whose device ids mean nothing here.
pub(super) const ANY_CAMERA: &str = "*";

/// The key itself, then the imported ones it matches: any camera and readout mode, and the
/// camera's own gain or offset.
fn candidates(key: &TrainingKey) -> Vec<TrainingKey> {
    let mut keys = vec![key.clone()];
    for (gain, offset) in [
        (key.gain, key.offset),
        (key.gain, None),
        (None, key.offset),
        (None, None),
    ] {
        let any = TrainingKey {
            camera_id: ANY_CAMERA.into(),
            readout_mode: None,
            gain,
            offset,
            ..key.clone()
        };
        if !keys.contains(&any) {
            keys.push(any);
        }
    }
    keys
}

/// Load the calibration of a key.
pub(super) async fn load(root: PathBuf, key: &TrainingKey) -> Result<Calibration, String> {
    let ids: Vec<String> = candidates(key)
        .iter()
        .map(TrainingKey::id)
        .collect::<Result<_, _>>()?;
    tokio::task::spawn_blocking(move || {
        let bytes = ids
            .iter()
            .find_map(|id| match std::fs::read(path(&root, id)) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                result => Some(result.map_err(|error| error.to_string())),
            })
            .unwrap_or_else(|| {
                Err(
                    "no trained flat for this camera, filter, binning, gain, offset and readout mode"
                        .into(),
                )
            })?;
        let stored: Stored = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        if !(f64::EPSILON..=MAX_EXPOSURE_S).contains(&stored.exposure_s) {
            return Err("stored flat training has an invalid exposure time".into());
        }
        Ok(Calibration {
            exposure_s: stored.exposure_s,
            brightness: stored.brightness,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Every readable stored exposure, newest first.
pub(super) fn list(root: &Path) -> Result<Vec<TrainedExposureDto>, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        if !valid_id(id) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let Ok(stored) = serde_json::from_slice::<Stored>(&bytes) else {
            tracing::warn!(id, "unreadable trained flat exposure skipped");
            continue;
        };
        let key = stored.key;
        out.push(TrainedExposureDto {
            id: id.to_owned(),
            profile_id: key.as_ref().map(|key| key.profile_id),
            camera_id: key.as_ref().map(|key| key.camera_id.clone()),
            filter: key.as_ref().and_then(|key| key.filter.clone()),
            binning: key.as_ref().and_then(|key| key.binning),
            gain: key.as_ref().and_then(|key| key.gain),
            offset: key.as_ref().and_then(|key| key.offset),
            readout_mode: key.as_ref().and_then(|key| key.readout_mode),
            exposure_s: stored.exposure_s,
            brightness: stored.brightness,
            updated_at: stored.updated_at.map(Timestamp),
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
    Ok(out)
}

/// Delete one stored exposure. `Ok(false)` when it does not exist.
pub(super) fn delete(root: &Path, id: &str) -> Result<bool, String> {
    if !valid_id(id) {
        return Ok(false);
    }
    match std::fs::remove_file(path(root, id)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

/// Delete every stored exposure and return how many were removed.
pub(super) fn clear(root: &Path) -> Result<u32, String> {
    let ids: Vec<String> = list(root)?.into_iter().map(|entry| entry.id).collect();
    let mut deleted = 0u32;
    for id in ids {
        if delete(root, &id)? {
            deleted = deleted.saturating_add(1);
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(filter: &str) -> TrainingKey {
        TrainingKey {
            profile_id: Uuid::nil(),
            camera_id: "sim:camera".into(),
            filter: Some(filter.into()),
            binning: Some(1),
            gain: Some(100),
            offset: Some(10),
            readout_mode: None,
        }
    }

    #[tokio::test]
    async fn store_lists_deletes_and_rejects_foreign_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(DIR);
        assert_eq!(list(&root).unwrap().len(), 0);
        let calibration = Calibration {
            exposure_s: 1.5,
            brightness: Some(80),
        };
        save(root.clone(), key("l"), calibration).await.unwrap();
        save(root.clone(), key("r"), calibration).await.unwrap();
        assert_eq!(load(root.clone(), &key("l")).await.unwrap(), calibration);
        let listed = list(&root).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|entry| entry.updated_at.is_some()));
        assert!(!delete(&root, "../../escape").unwrap());
        assert!(delete(&root, &key("l").id().unwrap()).unwrap());
        assert!(load(root.clone(), &key("l")).await.is_err());
        assert_eq!(clear(&root).unwrap(), 1);
        assert_eq!(list(&root).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn imported_training_serves_any_camera_until_the_camera_is_trained() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(DIR);
        let imported = Calibration {
            exposure_s: 2.0,
            brightness: Some(10),
        };
        let any = TrainingKey {
            camera_id: ANY_CAMERA.into(),
            gain: None,
            offset: None,
            ..key("l")
        };
        save(root.clone(), any, imported).await.unwrap();
        assert_eq!(load(root.clone(), &key("l")).await.unwrap(), imported);
        assert!(load(root.clone(), &key("r")).await.is_err());
        let own = Calibration {
            exposure_s: 3.0,
            brightness: None,
        };
        save(root.clone(), key("l"), own).await.unwrap();
        assert_eq!(load(root, &key("l")).await.unwrap(), own);
    }

    #[test]
    fn key_hash_matches_the_original_layout() {
        // Files trained before keys were stored are found by the same hash.
        let key = key("l");
        let legacy = serde_json::json!([Uuid::nil(), "sim:camera", "l", 1, 100, 10, null]);
        let expected = hex::encode(Sha256::digest(serde_json::to_vec(&legacy).unwrap()));
        assert_eq!(key.id().unwrap(), expected);
    }
}
