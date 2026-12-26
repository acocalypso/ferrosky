// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Token-verification seam shared by the API layer and the daemon's token store.
//!
//! Lives here (not in `ferrosky-api`) so the app crate can implement it without
//! depending on the HTTP layer, which in turn depends on the app crate.

use crate::Scope;

/// Result of a successful token check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenInfo {
    /// Token name.
    pub name: String,
    /// Scope.
    pub scope: Scope,
}

/// Restrictions of an ephemeral plugin token (P1, T166), on top of its scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginGrant {
    /// Plugin id; the principal is named `plugin:<id>`.
    pub plugin: String,
    /// Device kinds (manifest wire names such as `camera` or `filterWheel`) the plugin may use.
    pub devices: Vec<String>,
}

/// Token store seam; implemented by the daemon's token registry.
pub trait TokenVerifier: Send + Sync + 'static {
    /// Resolve a bearer token.
    fn verify(&self, token: &str) -> Option<TokenInfo>;

    /// Resolve an ephemeral plugin token. It is checked before [`Self::verify`] and must be
    /// cheap (memory only, no hashing), because the API calls it on the request task. The
    /// default knows no plugin tokens.
    fn verify_plugin(&self, token: &str) -> Option<(TokenInfo, PluginGrant)> {
        let _ = token;
        None
    }
}
