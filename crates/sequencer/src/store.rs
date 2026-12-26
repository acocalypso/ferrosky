// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-instance persistence for native sequences, templates, targets and exposure-plan
//! presets. Built-in templates are listed with the stored ones and are read-only.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use tokio::sync::Mutex;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{DocumentError, SequenceDoc};

const MAX_DATA_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECORD_BYTES: usize = MAX_DATA_BYTES + 2048;
const MAX_NAME_BYTES: usize = 256;

// Independently constructed handles must share their edit gate. The daemon instance lock
// prevents concurrent processes from managing the same instance directory.
static STORE_GATE: LazyLock<Arc<Mutex<()>>> = LazyLock::new(|| Arc::new(Mutex::new(())));

/// Independent collection within the instance's sequence store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collection {
    /// Saved sequence documents.
    Sequences,
    /// Reusable sequence documents.
    Templates,
    /// Reusable targeting data.
    Targets,
    /// Reusable exposure plans ([`crate::build::ExposurePlan`]).
    Plans,
}

impl Collection {
    const fn directory(self) -> &'static str {
        match self {
            Self::Sequences => "documents",
            Self::Templates => "templates",
            Self::Targets => "targets",
            Self::Plans => "plans",
        }
    }

    fn normalize(self, data: Value) -> Result<Value, StoreError> {
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() > MAX_DATA_BYTES {
            return Err(StoreError::InvalidData("entry data exceeds 8 MiB"));
        }
        match self {
            Self::Sequences | Self::Templates => {
                let normalized = serde_json::to_value(SequenceDoc::from_json(&bytes)?)?;
                if serde_json::to_vec(&normalized)?.len() > MAX_DATA_BYTES {
                    return Err(StoreError::InvalidData("normalized document exceeds 8 MiB"));
                }
                Ok(normalized)
            }
            Self::Targets if data.is_object() => Ok(data),
            Self::Targets => Err(StoreError::InvalidData("target data must be an object")),
            Self::Plans => {
                let plan: crate::build::ExposurePlan = serde_json::from_value(data)
                    .map_err(|_| StoreError::InvalidData("plan data must be an exposure plan"))?;
                plan.validate()
                    .map_err(|_| StoreError::InvalidData("plan rows are outside their limits"))?;
                Ok(serde_json::to_value(plan)?)
            }
        }
    }
}

/// Persisted record with a stable collection identifier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoredEntry {
    /// Entry identifier, independent of sequence-node UUIDs.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Content revision, used as an unquoted entity-tag value.
    pub revision: String,
    /// Native sequence JSON, target data or an exposure plan, according to the collection.
    pub data: Value,
    /// Shipped with the daemon and read-only. Copy it to a new entry to change it.
    #[serde(default)]
    pub built_in: bool,
}

impl StoredEntry {
    fn builtin(template: &crate::build::BuiltinTemplate) -> Result<Self, StoreError> {
        let name = template.name.to_owned();
        let data = serde_json::to_value(&template.document)?;
        Ok(Self {
            id: template.id,
            revision: revision(&name, &data)?,
            name,
            data,
            built_in: true,
        })
    }
}

fn builtin_template(
    collection: Collection,
    id: Uuid,
) -> Option<&'static crate::build::BuiltinTemplate> {
    (collection == Collection::Templates)
        .then(|| crate::build::builtin_template(id))
        .flatten()
}

/// Readable records of a collection and the record files that could not be read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// Readable entries ordered by name and ID.
    pub entries: Vec<StoredEntry>,
    /// Record files skipped because they could not be read or decoded.
    pub unreadable: Vec<Unreadable>,
}

/// A record file that a listing skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// File name within the collection directory.
    pub file: String,
    /// Why the record could not be used.
    pub error: String,
}

/// A persistent-storage operation that could not be completed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No record with this identifier exists in the collection.
    #[error("sequence store entry {0} does not exist")]
    NotFound(Uuid),
    /// The caller's revision was stale. The stored record was left intact.
    #[error("the sequence store entry has changed")]
    Conflict {
        /// Revision currently persisted.
        current_revision: String,
    },
    /// The entry is a built-in template and cannot be replaced or removed.
    #[error("built-in template {0} is read-only")]
    ReadOnly(Uuid),
    /// Entry label is empty, oversized, or contains a control character.
    #[error("entry name must contain 1–256 UTF-8 bytes and no control characters")]
    InvalidName,
    /// Entry contents or file metadata could not be validated.
    #[error("invalid sequence store data: {0}")]
    InvalidData(&'static str),
    /// A native sequence failed format or structure validation.
    #[error(transparent)]
    Document(#[from] DocumentError),
    /// A record could not be encoded or decoded.
    #[error("invalid sequence store JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The filesystem operation failed.
    #[error("sequence store I/O error: {0}")]
    Io(#[from] io::Error),
    /// The blocking worker stopped unexpectedly.
    #[error("sequence store worker stopped: {0}")]
    Worker(#[from] tokio::task::JoinError),
}

/// Handle to the sequence store of one daemon instance.
#[derive(Clone, Debug)]
pub struct SequenceStore {
    root: PathBuf,
}

impl SequenceStore {
    /// Point a store at an instance's sequence directory. Directories are created on write.
    #[must_use]
    pub const fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// List stored entries ordered by name and ID.
    ///
    /// A record that cannot be read or decoded does not hide the others. It is reported
    /// in [`Listing::unreadable`] instead.
    ///
    /// # Errors
    /// The collection directory could not be read.
    pub async fn list(&self, collection: Collection) -> Result<Listing, StoreError> {
        self.worker(collection, move |directory| {
            let files = match fs::read_dir(&directory) {
                Ok(files) => files,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return builtin_listing(collection);
                }
                Err(error) => return Err(error.into()),
            };
            let mut listing = builtin_listing(collection)?;
            for file in files {
                let path = match file {
                    Ok(file) => file.path(),
                    Err(error) => {
                        listing.unreadable.push(Unreadable {
                            file: String::new(),
                            error: error.to_string(),
                        });
                        continue;
                    }
                };
                let Some(id) = record_id(&path) else {
                    continue;
                };
                match read_entry(&path, id) {
                    Ok(entry) => listing.entries.push(entry),
                    // Removed between the directory scan and the read.
                    Err(StoreError::NotFound(_)) => {}
                    Err(error) => listing.unreadable.push(Unreadable {
                        file: format!("{id}.json"),
                        error: error.to_string(),
                    }),
                }
            }
            listing
                .entries
                .sort_unstable_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
            listing
                .unreadable
                .sort_unstable_by(|a, b| a.file.cmp(&b.file));
            Ok(listing)
        })
        .await
    }

    /// Read one record from a collection.
    ///
    /// # Errors
    /// The record does not exist or cannot be decoded.
    pub async fn get(&self, collection: Collection, id: Uuid) -> Result<StoredEntry, StoreError> {
        if let Some(template) = builtin_template(collection, id) {
            return StoredEntry::builtin(template);
        }
        self.worker(collection, move |directory| {
            read_entry(&record_path(&directory, id), id)
        })
        .await
    }

    /// Store a record under a newly assigned UUID.
    ///
    /// # Errors
    /// The supplied name or data are invalid, or the record could not be written.
    pub async fn create(
        &self,
        collection: Collection,
        name: String,
        data: Value,
    ) -> Result<StoredEntry, StoreError> {
        self.worker(collection, move |directory| {
            let name = normalize_name(&name)?;
            let data = collection.normalize(data)?;
            fs::create_dir_all(&directory)?;
            let (id, path) = loop {
                let id = Uuid::now_v7();
                let path = record_path(&directory, id);
                if !path.try_exists()? {
                    break (id, path);
                }
            };
            let entry = StoredEntry {
                revision: revision(&name, &data)?,
                id,
                name,
                data,
                built_in: false,
            };
            write_entry(&directory, &path, &entry)?;
            Ok(entry)
        })
        .await
    }

    /// Replace the name and data of an existing record.
    ///
    /// An absent revision or `*` matches any existing record.
    ///
    /// # Errors
    /// The record is missing, its revision is stale, or the replacement could not be stored.
    pub async fn replace(
        &self,
        collection: Collection,
        id: Uuid,
        name: String,
        data: Value,
        expected_revision: Option<&str>,
    ) -> Result<StoredEntry, StoreError> {
        if builtin_template(collection, id).is_some() {
            return Err(StoreError::ReadOnly(id));
        }
        let expected = expected_revision.map(str::to_owned);
        self.worker(collection, move |directory| {
            let path = record_path(&directory, id);
            let previous = read_entry(&path, id)?;
            check_revision(expected.as_deref(), &previous.revision)?;
            let name = normalize_name(&name)?;
            let data = collection.normalize(data)?;
            let entry = StoredEntry {
                revision: revision(&name, &data)?,
                id,
                name,
                data,
                built_in: false,
            };
            write_entry(&directory, &path, &entry)?;
            Ok(entry)
        })
        .await
    }

    /// Remove one existing record without affecting other collections.
    ///
    /// # Errors
    /// The record is missing, its revision is stale, or deletion failed.
    pub async fn remove(
        &self,
        collection: Collection,
        id: Uuid,
        expected_revision: Option<&str>,
    ) -> Result<(), StoreError> {
        if builtin_template(collection, id).is_some() {
            return Err(StoreError::ReadOnly(id));
        }
        let expected = expected_revision.map(str::to_owned);
        self.worker(collection, move |directory| {
            let path = record_path(&directory, id);
            let previous = read_entry(&path, id)?;
            check_revision(expected.as_deref(), &previous.revision)?;
            Ok(fs::remove_file(path)?)
        })
        .await
    }

    async fn worker<T: Send + 'static>(
        &self,
        collection: Collection,
        operation: impl FnOnce(PathBuf) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let directory = self.root.join(collection.directory());
        let lock = Arc::clone(&STORE_GATE).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            // Hold the gate until the filesystem operation completes, even if its caller
            // disconnects while the write is in progress.
            let _lock = lock;
            operation(directory)
        })
        .await?
    }
}

fn builtin_listing(collection: Collection) -> Result<Listing, StoreError> {
    let mut listing = Listing::default();
    if collection == Collection::Templates {
        for template in crate::build::builtin_templates() {
            listing.entries.push(StoredEntry::builtin(template)?);
        }
    }
    Ok(listing)
}

fn normalize_name(name: &str) -> Result<String, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(StoreError::InvalidName);
    }
    Ok(name.to_owned())
}

fn record_path(directory: &Path, id: Uuid) -> PathBuf {
    directory.join(format!("{id}.json"))
}

fn record_id(path: &Path) -> Option<Uuid> {
    if path.extension()?.to_str()? != "json" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let id = Uuid::parse_str(stem).ok()?;
    (id.to_string() == stem).then_some(id)
}

fn revision(name: &str, data: &Value) -> Result<String, StoreError> {
    let contents = serde_json::to_vec(&(name, data))?;
    Ok(hex::encode(Sha256::digest(contents)))
}

fn check_revision(expected: Option<&str>, current: &str) -> Result<(), StoreError> {
    if expected.is_some_and(|expected| expected != "*" && expected != current) {
        return Err(StoreError::Conflict {
            current_revision: current.to_owned(),
        });
    }
    Ok(())
}

fn read_entry(path: &Path, id: Uuid) -> Result<StoredEntry, StoreError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(StoreError::NotFound(id));
        }
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES as u64 {
        return Err(StoreError::InvalidData("invalid entry file type or size"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_RECORD_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(StoreError::InvalidData("entry file exceeds its limit"));
    }
    let mut entry: StoredEntry = serde_json::from_slice(&bytes)?;
    if entry.id != id {
        return Err(StoreError::InvalidData(
            "entry ID does not match its filename",
        ));
    }
    entry.name = normalize_name(&entry.name)?;
    // Only the shipped templates are built in, whatever a record file says.
    entry.built_in = false;
    entry.revision = revision(&entry.name, &entry.data)?;
    Ok(entry)
}

fn write_entry(directory: &Path, path: &Path, entry: &StoredEntry) -> Result<(), StoreError> {
    let encoded = serde_json::to_vec(entry)?;
    if encoded.len() > MAX_RECORD_BYTES {
        return Err(StoreError::InvalidData("entry file exceeds its limit"));
    }
    let partial = directory.join(format!(".{}-{}.part", entry.id, Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    let written = file.write_all(&encoded).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&partial, path));
    if result.is_err() {
        let _ = fs::remove_file(partial);
    }
    result.map_err(StoreError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Node;
    use serde_json::json;

    #[tokio::test]
    async fn documents_survive_reopening_without_changing_node_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_path_buf();
        let store = SequenceStore::new(path.clone());
        assert_eq!(
            store.list(Collection::Sequences).await.unwrap(),
            Listing::default()
        );
        let doc = SequenceDoc::new(Node::new("container.sequential"));
        let original = serde_json::to_value(doc).unwrap();
        let created = store
            .create(Collection::Sequences, "  M31  ".into(), original.clone())
            .await
            .unwrap();
        assert_eq!(created.name, "M31");
        assert_eq!(created.data, original);
        let reopened = SequenceStore::new(path);
        assert_eq!(
            reopened
                .get(Collection::Sequences, created.id)
                .await
                .unwrap(),
            created
        );
        assert_eq!(
            reopened.list(Collection::Sequences).await.unwrap().entries,
            vec![created.clone()]
        );
        assert!(matches!(
            reopened.get(Collection::Templates, created.id).await,
            Err(StoreError::NotFound(_))
        ));
        let changed = reopened
            .replace(
                Collection::Sequences,
                created.id,
                "M51".into(),
                original,
                Some(&created.revision),
            )
            .await
            .unwrap();
        assert_ne!(changed.revision, created.revision);
        assert_eq!(changed.id, created.id);
        assert_eq!(
            fs::read_dir(directory.path().join("documents"))
                .unwrap()
                .count(),
            1
        );
        assert!(matches!(
            reopened
                .remove(Collection::Sequences, created.id, Some(&created.revision))
                .await,
            Err(StoreError::Conflict { .. })
        ));
        reopened
            .remove(Collection::Sequences, created.id, Some("*"))
            .await
            .unwrap();
        assert!(matches!(
            reopened.get(Collection::Sequences, created.id).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn concurrent_edits_with_same_revision_cannot_both_win() {
        let directory = tempfile::tempdir().unwrap();
        let first = SequenceStore::new(directory.path().to_path_buf());
        let second = SequenceStore::new(directory.path().to_path_buf());
        let collection = Collection::Targets;
        let created = first
            .create(collection, "M31".into(), json!({"raDeg": 10.1}))
            .await
            .unwrap();
        let expected = Some(created.revision.as_str());
        let (north, south) = tokio::join!(
            first.replace(
                collection,
                created.id,
                "North".into(),
                json!({"decDeg": 43.0}),
                expected
            ),
            second.replace(
                collection,
                created.id,
                "South".into(),
                json!({"decDeg": 40.0}),
                expected
            ),
        );
        let (successful, conflict) = match (north, south) {
            (Ok(successful), Err(conflict)) | (Err(conflict), Ok(successful)) => {
                (successful, conflict)
            }
            other => panic!("expected one successful update and one conflict, got {other:?}"),
        };
        assert!(
            matches!(conflict, StoreError::Conflict { current_revision } if current_revision == successful.revision)
        );
        assert_eq!(
            second.get(collection, created.id).await.unwrap(),
            successful
        );
    }

    #[tokio::test]
    async fn checks_input_and_ignores_files_outside_the_record_namespace() {
        let directory = tempfile::tempdir().unwrap();
        let store = SequenceStore::new(directory.path().to_path_buf());
        assert!(matches!(
            store
                .create(Collection::Targets, "  ".into(), json!({}))
                .await,
            Err(StoreError::InvalidName)
        ));
        assert!(matches!(
            store
                .create(Collection::Targets, "Invalid target".into(), json!([]))
                .await,
            Err(StoreError::InvalidData(_))
        ));
        assert!(
            store
                .create(Collection::Templates, "Invalid template".into(), json!({}))
                .await
                .is_err()
        );
        let entries = directory.path().join("targets");
        fs::create_dir_all(&entries).unwrap();
        fs::write(entries.join("draft.json"), "{}").unwrap();
        fs::write(entries.join(".next.part"), "{}").unwrap();
        assert_eq!(
            store.list(Collection::Targets).await.unwrap(),
            Listing::default()
        );
    }

    #[tokio::test]
    async fn one_unreadable_record_does_not_hide_the_others() {
        let directory = tempfile::tempdir().unwrap();
        let store = SequenceStore::new(directory.path().to_path_buf());
        let good = store
            .create(Collection::Targets, "M31".into(), json!({"raDeg": 10.7}))
            .await
            .unwrap();
        let broken = Uuid::now_v7();
        fs::write(
            directory
                .path()
                .join("targets")
                .join(format!("{broken}.json")),
            "{ not json",
        )
        .unwrap();
        let listing = store.list(Collection::Targets).await.unwrap();
        assert_eq!(listing.entries, vec![good]);
        assert_eq!(listing.unreadable.len(), 1);
        assert_eq!(listing.unreadable[0].file, format!("{broken}.json"));
        assert!(listing.unreadable[0].error.contains("JSON"), "{listing:?}");
    }

    #[tokio::test]
    async fn built_in_templates_are_listed_read_only_and_plans_are_typed() {
        use crate::build::{TEMPLATE_LRGB, builtin_templates};
        let directory = tempfile::tempdir().unwrap();
        let store = SequenceStore::new(directory.path().to_path_buf());
        let listing = store.list(Collection::Templates).await.unwrap();
        assert_eq!(listing.entries.len(), builtin_templates().len());
        assert!(listing.entries.iter().all(|entry| entry.built_in));
        let lrgb = store
            .get(Collection::Templates, TEMPLATE_LRGB)
            .await
            .unwrap();
        assert!(lrgb.built_in);
        assert_eq!(
            lrgb.revision,
            store
                .get(Collection::Templates, TEMPLATE_LRGB)
                .await
                .unwrap()
                .revision
        );
        assert!(matches!(
            store
                .remove(Collection::Templates, TEMPLATE_LRGB, None)
                .await,
            Err(StoreError::ReadOnly(_))
        ));
        assert!(matches!(
            store
                .replace(
                    Collection::Templates,
                    TEMPLATE_LRGB,
                    "x".into(),
                    lrgb.data.clone(),
                    None
                )
                .await,
            Err(StoreError::ReadOnly(_))
        ));
        let copy = store
            .create(Collection::Templates, "My LRGB".into(), lrgb.data)
            .await
            .unwrap();
        assert!(!copy.built_in);
        let listing = store.list(Collection::Templates).await.unwrap();
        assert_eq!(listing.entries.len(), builtin_templates().len() + 1);
        assert!(matches!(
            store.get(Collection::Sequences, TEMPLATE_LRGB).await,
            Err(StoreError::NotFound(_))
        ));

        let plan = json!({"rows": [{"filter": "L", "exposureS": 60, "count": 10}]});
        let stored = store
            .create(Collection::Plans, "LRGB short".into(), plan)
            .await
            .unwrap();
        assert_eq!(stored.data["rows"][0]["gain"], Value::Null);
        for invalid in [
            json!({"rows": []}),
            json!({"rows": [{"exposureS": 0, "count": 1}]}),
            json!({"rows": [{"exposureS": 1, "count": 1, "extra": true}]}),
            json!([]),
        ] {
            assert!(matches!(
                store.create(Collection::Plans, "Bad".into(), invalid).await,
                Err(StoreError::InvalidData(_))
            ));
        }
        assert_eq!(
            store.list(Collection::Plans).await.unwrap().entries,
            vec![stored]
        );
    }
}
