// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-instance, size-bounded JSON storage for API clients.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferrosky_core::fsx::atomic_write;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Maximum compact JSON bytes in one stored value.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Maximum total compact JSON bytes across one client's values.
pub const MAX_CLIENT_BYTES: usize = 1024 * 1024;
/// Maximum number of keys per client.
pub const MAX_CLIENT_KEYS: usize = 256;

const MAX_NAME_BYTES: usize = 64;
// Account for the per-key name, revision and record envelope in the serialized file.
const MAX_FILE_BYTES: usize = MAX_CLIENT_BYTES + MAX_CLIENT_KEYS * (MAX_NAME_BYTES + 80) + 2;

/// Stored value and its opaque revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientDataValue {
    /// Strong entity tag. Successful replacements create a new revision.
    pub etag: Uuid,
    /// Application-owned JSON.
    pub value: Value,
}

/// Storage or request failure.
#[derive(Debug, thiserror::Error)]
pub enum ClientDataError {
    /// The client namespace is not a valid lowercase identifier.
    #[error(
        "clientId must contain 1–64 lowercase ASCII letters, digits, dots, underscores or hyphens, starting with a letter or digit"
    )]
    InvalidClientId,
    /// The key is not a valid identifier.
    #[error(
        "key must contain 1–64 ASCII letters, digits, dots, underscores or hyphens, starting with a letter or digit"
    )]
    InvalidKey,
    /// The key does not exist.
    #[error("no such client data key")]
    NotFound,
    /// The supplied entity tag does not match an existing value.
    #[error("If-Match does not match the current ETag")]
    PreconditionFailed {
        /// Revision of the current value, if present.
        current: Option<Uuid>,
    },
    /// One value exceeds the size limit.
    #[error("value exceeds {MAX_VALUE_BYTES} compact JSON bytes")]
    ValueTooLarge,
    /// The client namespace exceeds the total size or key count limit.
    #[error("client data exceeds {MAX_CLIENT_BYTES} compact JSON bytes or {MAX_CLIENT_KEYS} keys")]
    ClientQuota,
    /// The stored namespace exceeded the maximum file size.
    #[error("stored client data exceeds the maximum file size")]
    InvalidFileSize,
    /// Filesystem access failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A file contained malformed data or serialization failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The blocking storage task failed.
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
}

type Namespace = BTreeMap<String, ClientDataValue>;

struct Inner {
    directory: PathBuf,
    // Read, check and replace a namespace indivisibly under the per-instance lock.
    transaction: Mutex<()>,
}

/// Persistent client data for one daemon instance. Clones share the storage lock.
#[derive(Clone)]
pub struct ClientDataStore {
    inner: Arc<Inner>,
}

impl ClientDataStore {
    /// Address the store under the instance's resolved data directory.
    #[must_use]
    pub fn new(instance_data_dir: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                directory: instance_data_dir.join("client-data"),
                transaction: Mutex::new(()),
            }),
        }
    }

    /// Read the value and current entity tag.
    pub async fn get(&self, client: &str, key: &str) -> Result<ClientDataValue, ClientDataError> {
        self.access(client, key, |_, mut entries, key| {
            entries.remove(key).ok_or(ClientDataError::NotFound)
        })
        .await
    }

    /// Create or replace a value, optionally requiring an existing matching entity tag.
    pub async fn put(
        &self,
        client: &str,
        key: &str,
        value: Value,
        if_match: Option<String>,
    ) -> Result<ClientDataValue, ClientDataError> {
        self.access(client, key, move |path, mut entries, key| {
            check_match(if_match.as_deref(), entries.get(key))?;
            let size = serialized_size(&value)?;
            if size > MAX_VALUE_BYTES {
                return Err(ClientDataError::ValueTooLarge);
            }
            let others = entries.iter().filter(|(name, _)| name.as_str() != key);
            let total = others.clone().try_fold(size, |size, (_, entry)| {
                serialized_size(&entry.value).map(|bytes| size + bytes)
            })?;
            if total > MAX_CLIENT_BYTES || others.count() >= MAX_CLIENT_KEYS {
                return Err(ClientDataError::ClientQuota);
            }

            let entry = ClientDataValue {
                etag: Uuid::new_v4(),
                value,
            };
            entries.insert(key.to_owned(), entry.clone());
            persist(path, &entries)?;
            Ok(entry)
        })
        .await
    }

    /// Delete an existing value, optionally requiring a matching entity tag.
    pub async fn delete(
        &self,
        client: &str,
        key: &str,
        if_match: Option<String>,
    ) -> Result<(), ClientDataError> {
        self.access(client, key, move |path, mut entries, key| {
            check_match(if_match.as_deref(), entries.get(key))?;
            entries.remove(key).ok_or(ClientDataError::NotFound)?;
            persist(path, &entries)
        })
        .await
    }

    async fn access<T: Send + 'static>(
        &self,
        client: &str,
        key: &str,
        operation: impl FnOnce(&Path, Namespace, &str) -> Result<T, ClientDataError> + Send + 'static,
    ) -> Result<T, ClientDataError> {
        if !valid_name(client, true) {
            return Err(ClientDataError::InvalidClientId);
        }
        if !valid_name(key, false) {
            return Err(ClientDataError::InvalidKey);
        }
        // A fixed prefix also avoids Windows reserved file names such as CON.
        let path = self.inner.directory.join(format!("client-{client}.json"));
        let inner = self.inner.clone();
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || {
            let _guard = inner.transaction.lock();
            operation(&path, load(&path)?, &key)
        })
        .await?
    }
}

fn valid_name(name: &str, lowercase: bool) -> bool {
    let alphanumeric = |b: u8| {
        b.is_ascii_digit() || b.is_ascii_lowercase() || (!lowercase && b.is_ascii_uppercase())
    };
    let mut bytes = name.bytes();
    name.len() <= MAX_NAME_BYTES
        && bytes.next().is_some_and(alphanumeric)
        && bytes.all(|b| alphanumeric(b) || matches!(b, b'.' | b'_' | b'-'))
}

fn check_match(
    if_match: Option<&str>,
    current: Option<&ClientDataValue>,
) -> Result<(), ClientDataError> {
    if let Some(tags) = if_match {
        let matches = current.is_some_and(|entry| {
            let etag = entry.etag.to_string();
            tags.split(',').any(|tag| {
                let tag = tag.trim().trim_matches('"');
                tag == "*" || tag == etag
            })
        });
        if !matches {
            return Err(ClientDataError::PreconditionFailed {
                current: current.map(|entry| entry.etag),
            });
        }
    }
    Ok(())
}

fn serialized_size(value: &Value) -> Result<usize, serde_json::Error> {
    serde_json::to_vec(value).map(|bytes| bytes.len())
}

fn load(path: &Path) -> Result<Namespace, ClientDataError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Namespace::new()),
        Err(err) => return Err(err.into()),
    };
    let mut data = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > MAX_FILE_BYTES {
        return Err(ClientDataError::InvalidFileSize);
    }
    Ok(serde_json::from_slice(&data)?)
}

fn persist(path: &Path, entries: &Namespace) -> Result<(), ClientDataError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    atomic_write(path, &serde_json::to_vec(entries)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn persists_values_and_isolates_namespaces_and_instances() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("one");
        let store = ClientDataStore::new(&data);
        let entry = store
            .put("viewer", "Panel.layout", json!({ "columns": 2 }), None)
            .await
            .unwrap();
        drop(store);
        let reopened = ClientDataStore::new(&data);
        assert_eq!(reopened.get("viewer", "Panel.layout").await.unwrap(), entry);

        for (client, key) in [("other", "Panel.layout"), ("viewer", "panel.layout")] {
            assert!(matches!(
                reopened.get(client, key).await,
                Err(ClientDataError::NotFound)
            ));
        }
        let other_instance = ClientDataStore::new(&dir.path().join("two"));
        assert!(matches!(
            other_instance.get("viewer", "Panel.layout").await,
            Err(ClientDataError::NotFound)
        ));
        assert!(!data.join("client-data/client-viewer.json.part").exists());
    }

    #[tokio::test]
    async fn concurrent_conditional_updates_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientDataStore::new(dir.path());
        let tag = store
            .put("viewer", "layout", json!(0), None)
            .await
            .unwrap()
            .etag;
        let (first, second) = tokio::join!(
            store.put("viewer", "layout", json!(1), Some(tag.to_string())),
            store.put("viewer", "layout", json!(2), Some(tag.to_string()))
        );
        let (saved, rejected) = match (first, second) {
            (Ok(saved), Err(rejected)) | (Err(rejected), Ok(saved)) => (saved, rejected),
            other => panic!("expected one conditional write to succeed, got {other:?}"),
        };
        assert!(
            matches!(rejected, ClientDataError::PreconditionFailed { current: Some(current) } if current == saved.etag)
        );
        assert_eq!(store.get("viewer", "layout").await.unwrap(), saved);
        assert!(matches!(
            store
                .delete("viewer", "layout", Some(tag.to_string()))
                .await,
            Err(ClientDataError::PreconditionFailed { .. })
        ));
        store
            .delete("viewer", "layout", Some(saved.etag.to_string()))
            .await
            .unwrap();
        assert!(matches!(
            store.get("viewer", "layout").await,
            Err(ClientDataError::NotFound)
        ));
    }

    #[tokio::test]
    async fn checks_names_and_compact_json_size_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientDataStore::new(dir.path());
        assert!(matches!(
            store.get("../other", "key").await,
            Err(ClientDataError::InvalidClientId)
        ));
        assert!(matches!(
            store.get("viewer", "a/key").await,
            Err(ClientDataError::InvalidKey)
        ));
        assert!(matches!(
            store
                .put("viewer", "key", json!("a".repeat(MAX_VALUE_BYTES)), None)
                .await,
            Err(ClientDataError::ValueTooLarge)
        ));
        let large = json!("a".repeat(MAX_VALUE_BYTES - 2));
        for i in 0..(MAX_CLIENT_BYTES / MAX_VALUE_BYTES) {
            store
                .put("viewer", &format!("key-{i}"), large.clone(), None)
                .await
                .unwrap();
        }
        assert!(matches!(
            store.put("viewer", "overflow", Value::Null, None).await,
            Err(ClientDataError::ClientQuota)
        ));
        let updated = store
            .put("viewer", "key-0", Value::Null, None)
            .await
            .unwrap();
        assert_eq!(updated.value, Value::Null);
        store
            .put("viewer", "overflow", Value::Null, None)
            .await
            .unwrap();
    }
}
