// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ephemeral plugin tokens (P1, T166).
//!
//! Each plugin start mints a new random token that lives only in memory: it is never written to
//! `tokens.toml`, never listed by `GET /system/tokens` and never logged. The supervisor revokes it
//! whenever the plugin's process run ends. The principal is named `plugin:<id>`.
//!
//! The scope is the manifest's scope, with `admin` cut down to `control` unless the plugin is
//! official (only official plugins may use the `ferrosky-` id prefix, and only they pass the
//! manifest check with `admin`). The device kinds are the ones the user granted. The API layer
//! (`ferrosky-api` auth) enforces the device and route restrictions on every request.

use std::collections::HashMap;

use ferrosky_plugin_meta::{PluginManifest, PluginScope};
use ferrosky_proto::Scope;
use ferrosky_proto::auth::{PluginGrant, TokenInfo, TokenVerifier};
use parking_lot::Mutex;
use rand::RngExt as _;
use sha2::{Digest, Sha256};

use super::{GrantedPermissions, PluginTokens};

/// Prefix of every plugin token (ordinary tokens start with `fsk_`).
pub const TOKEN_PREFIX: &str = "fskp_";
const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const TOKEN_CHARS: usize = 43; // ~256 bits
/// Id prefix reserved for official plugins.
const OFFICIAL_PREFIX: &str = "ferrosky-";

struct Entry {
    digest: [u8; 32],
    info: TokenInfo,
    grant: PluginGrant,
}

/// In-memory registry of the plugin tokens. Implements [`PluginTokens`] for the plugin host and
/// [`TokenVerifier::verify_plugin`] for the API.
#[derive(Default)]
pub struct PluginTokenRegistry {
    /// Entries by plugin id; at most one live token per plugin.
    by_plugin: Mutex<HashMap<String, Entry>>,
}

impl std::fmt::Debug for PluginTokenRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print tokens or digests; the plugin ids are enough.
        let mut ids: Vec<String> = self.by_plugin.lock().keys().cloned().collect();
        ids.sort();
        f.debug_struct("PluginTokenRegistry")
            .field("plugins", &ids)
            .finish()
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn generate() -> String {
    let mut rng = rand::rng();
    let mut s = String::from(TOKEN_PREFIX);
    for _ in 0..TOKEN_CHARS {
        s.push(char::from(ALPHABET[rng.random_range(0..ALPHABET.len())]));
    }
    s
}

/// The API scope of a plugin token: the manifest scope, `admin` only for official plugins.
#[must_use]
pub fn token_scope(id: &str, manifest: &PluginManifest) -> Scope {
    match manifest.scope {
        PluginScope::Read => Scope::Read,
        PluginScope::Admin if id.starts_with(OFFICIAL_PREFIX) => Scope::Admin,
        PluginScope::Control | PluginScope::Admin => Scope::Control,
    }
}

impl PluginTokenRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ids of the plugins that hold a live token, sorted.
    #[must_use]
    pub fn active(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.by_plugin.lock().keys().cloned().collect();
        ids.sort();
        ids
    }
}

impl PluginTokens for PluginTokenRegistry {
    fn mint(
        &self,
        id: &str,
        manifest: &PluginManifest,
        granted: &GrantedPermissions,
    ) -> Option<String> {
        let token = generate();
        let mut devices: Vec<String> = granted
            .devices
            .iter()
            .filter(|d| manifest.permissions.devices.contains(d))
            .cloned()
            .collect();
        devices.sort();
        devices.dedup();
        let entry = Entry {
            digest: digest(&token),
            info: TokenInfo {
                name: format!("plugin:{id}"),
                scope: token_scope(id, manifest),
            },
            grant: PluginGrant {
                plugin: id.to_owned(),
                devices,
            },
        };
        self.by_plugin.lock().insert(id.to_owned(), entry);
        Some(token)
    }

    fn revoke(&self, id: &str) {
        self.by_plugin.lock().remove(id);
    }
}

impl TokenVerifier for PluginTokenRegistry {
    /// Plugin tokens are resolved by [`Self::verify_plugin`] only.
    fn verify(&self, _token: &str) -> Option<TokenInfo> {
        None
    }

    fn verify_plugin(&self, token: &str) -> Option<(TokenInfo, PluginGrant)> {
        if !token.starts_with(TOKEN_PREFIX) || token.len() != TOKEN_PREFIX.len() + TOKEN_CHARS {
            return None;
        }
        let key = digest(token);
        self.by_plugin
            .lock()
            .values()
            .find(|e| e.digest == key)
            .map(|e| (e.info.clone(), e.grant.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str, scope: &str) -> PluginManifest {
        PluginManifest::parse(&format!(
            r#"id = "{id}"
name = "T"
version = "1.0.0"
license = "MPL-2.0"
authors = ["t"]
repository = "https://example.org/t"
ferrosky = ">=0.1"
protocol = 1
scope = "{scope}"

[entry]
x86_64-pc-windows-msvc = "t.exe"

[permissions]
devices = ["camera", "mount"]
"#
        ))
        .unwrap()
    }

    #[test]
    fn mint_verify_revoke() {
        let reg = PluginTokenRegistry::new();
        let m = manifest("demo-plugin", "control");
        let granted = GrantedPermissions {
            devices: vec!["camera".into(), "dome".into()],
            ..GrantedPermissions::default()
        };
        let token = reg.mint("demo-plugin", &m, &granted).unwrap();
        assert!(token.starts_with(TOKEN_PREFIX));
        let (info, grant) = reg.verify_plugin(&token).unwrap();
        assert_eq!(info.name, "plugin:demo-plugin");
        assert_eq!(info.scope, Scope::Control);
        // Granted devices are cut to the manifest's request.
        assert_eq!(grant.devices, ["camera"]);
        assert!(reg.verify(&token).is_none());
        assert!(!format!("{reg:?}").contains(&token));
        // A new start replaces the old token.
        let again = reg.mint("demo-plugin", &m, &granted).unwrap();
        assert!(reg.verify_plugin(&token).is_none());
        assert!(reg.verify_plugin(&again).is_some());
        reg.revoke("demo-plugin");
        assert!(reg.verify_plugin(&again).is_none());
        assert_eq!(reg.active().len(), 0);
    }

    #[test]
    fn admin_only_for_official_ids() {
        assert_eq!(
            token_scope("demo-plugin", &manifest("demo-plugin", "admin")),
            Scope::Control
        );
        assert_eq!(
            token_scope("ferrosky-demo", &manifest("ferrosky-demo", "admin")),
            Scope::Admin
        );
        assert_eq!(
            token_scope("demo-plugin", &manifest("demo-plugin", "read")),
            Scope::Read
        );
    }
}
