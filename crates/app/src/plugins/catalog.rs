// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plugin catalogue: a signed index, downloaded when the user asks for it and kept for use
//! without internet.

use super::install::download;
use super::{CachedCatalog, PluginError, PluginHost};
use ferrosky_plugin_meta::{CatalogIndex, verify_index};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// The official catalogue.
pub const OFFICIAL_URL: &str = "https://acocalypso.github.io/ferrosky-plugins/index.json";
/// The key that signs the official catalogue.
pub const OFFICIAL_KEY: Option<&str> =
    Some("RWSkr8z8K9QU7k3oV0gSU3UTb0yqR+DaW5F+UI254MBuWjTnwPF8NYic");

/// Largest index accepted.
const MAX_INDEX: u64 = 16 * 1024 * 1024;
const MAX_SIGNATURE: u64 = 16 * 1024;
const INDEX: &str = "index.json";
const SIGNATURE: &str = "index.json.minisig";

/// Where the catalogue comes from and who signs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSource {
    /// Address of `index.json`; the signature is beside it.
    pub url: String,
    /// The minisign public key.
    pub key: String,
}

impl CatalogSource {
    /// The configured catalogue, else the official one. `None` when there is no key for it: an
    /// index without a signature is never used.
    #[must_use]
    pub fn configured(url: Option<&str>, key: Option<&str>) -> Option<Self> {
        let (url, key) = match (url, key) {
            (None, key) => (OFFICIAL_URL, key.or(OFFICIAL_KEY)?),
            (Some(url), Some(key)) => (url, key),
            (Some(url), None) => {
                tracing::warn!(url, "[plugins] catalogUrl needs catalogKey; catalogue off");
                return None;
            }
        };
        Some(Self {
            url: url.to_owned(),
            key: key.to_owned(),
        })
    }
}

/// Read and check an index file with its signature (blocking).
fn read(folder: &Path, index: &str, signature: &str, key: &str) -> Result<CatalogIndex, String> {
    let read = |name: &str| std::fs::read(folder.join(name)).map_err(|error| error.to_string());
    let signature = String::from_utf8(read(signature)?).map_err(|error| error.to_string())?;
    verify_index(&read(index)?, &signature, key).map_err(|error| error.to_string())
}

impl PluginHost {
    fn catalog_dir(&self) -> PathBuf {
        self.0.store.root().join("catalog")
    }

    /// Load the index of the last download. It is checked again, because the file could have been
    /// changed and the key could be another one now.
    pub(super) async fn load_catalog(&self) {
        let Some(source) = self.0.catalog_source.clone() else {
            return;
        };
        let folder = self.catalog_dir();
        if !folder.join(INDEX).exists() {
            return;
        }
        let key = source.key;
        let read = tokio::task::spawn_blocking(move || read(&folder, INDEX, SIGNATURE, &key)).await;
        match read {
            Ok(Ok(index)) => self.set_catalog(index, true),
            Ok(Err(error)) => tracing::warn!(%error, "the saved plugin catalogue is not used"),
            Err(error) => tracing::warn!(%error, "cannot read the saved plugin catalogue"),
        }
    }

    /// Download the index, check its signature and keep it. The old index stays when anything
    /// fails.
    ///
    /// # Errors
    /// No catalogue is set up, the download failed, or the signature or content is wrong.
    pub async fn refresh_catalog(&self) -> Result<CachedCatalog, PluginError> {
        let source = self
            .0
            .catalog_source
            .clone()
            .ok_or(PluginError::NoCatalog)?;
        // One download at a time; whoever waited downloads again, which is cheap and rare.
        let _one = self.0.catalog_refresh.lock().await;
        let folder = self.catalog_dir();
        let never = CancellationToken::new();
        let (new_index, new_signature) = ("index.new", "index.new.minisig");
        let http = &self.0.http;
        download(
            http,
            &source.url,
            &folder.join(new_index),
            MAX_INDEX,
            &never,
        )
        .await?;
        download(
            http,
            &format!("{}.minisig", source.url),
            &folder.join(new_signature),
            MAX_SIGNATURE,
            &never,
        )
        .await?;
        let known = self.catalog();
        let index = tokio::task::spawn_blocking(move || {
            let index = read(&folder, new_index, new_signature, &source.key)
                .map_err(PluginError::CatalogInvalid)?;
            // An old index with a good signature could hide a corrected release.
            if known.is_some_and(|known| known.index.is_newer_than(&index)) {
                return Err(PluginError::CatalogInvalid(
                    "the downloaded catalogue is older than the saved one".to_owned(),
                ));
            }
            // The signature first: a crash in between leaves a pair that does not match, which is
            // noticed and downloaded again.
            std::fs::rename(folder.join(new_signature), folder.join(SIGNATURE))
                .and_then(|()| std::fs::rename(folder.join(new_index), folder.join(INDEX)))
                .map_err(|error| PluginError::Io(error.to_string()))?;
            Ok(index)
        })
        .await
        .map_err(|error| PluginError::Io(error.to_string()))??;
        self.set_catalog(index, true);
        self.catalog().ok_or(PluginError::NoCatalog)
    }
}
