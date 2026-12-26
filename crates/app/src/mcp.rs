// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The run-time switch of the MCP server: whether AI programs can connect, what one without a
//! token may do, and which toolsets it gets.
//!
//! `[mcp]` in the configuration gives the values until an admin changes them. The choice is kept
//! in `<data>/mcp.json`. The API crate owns the endpoint and follows [`McpSwitch::watch`].

use std::path::{Path, PathBuf};

use ferrosky_proto::{McpToolset, Scope};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::config::McpConfig;

/// The stored choice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpChoice {
    /// Serve the endpoint.
    pub enabled: bool,
    /// Scope of a caller on this computer without a token.
    pub tokenless_scope: Scope,
    /// Toolsets besides the core one, sorted and without duplicates.
    pub toolsets: Vec<McpToolset>,
}

impl McpChoice {
    /// Sort the toolsets and drop duplicates.
    #[must_use]
    pub fn normalised(mut self) -> Self {
        self.toolsets.sort_unstable();
        self.toolsets.dedup();
        self
    }

    /// The toolsets as the MCP server names them, the core one first.
    #[must_use]
    pub fn toolset_names(&self) -> Vec<String> {
        std::iter::once("core")
            .chain(self.toolsets.iter().map(|toolset| toolset.as_str()))
            .map(str::to_owned)
            .collect()
    }
}

impl From<&McpConfig> for McpChoice {
    fn from(config: &McpConfig) -> Self {
        let named = |toolset: &McpToolset| config.toolsets.iter().any(|t| t == toolset.as_str());
        Self {
            enabled: config.enabled,
            tokenless_scope: config.tokenless_scope,
            toolsets: McpToolset::ALL.into_iter().filter(named).collect(),
        }
    }
}

/// The switch of the MCP server.
pub struct McpSwitch {
    file: PathBuf,
    choice: watch::Sender<McpChoice>,
    saving: tokio::sync::Mutex<()>,
}

impl McpSwitch {
    /// Read the stored choice, or take the one of the configuration.
    #[must_use]
    pub fn open(config: &McpConfig, data: &Path) -> Self {
        let file = data.join("mcp.json");
        // Access must never open by a damaged file: the server then stays off until someone
        // turns it on again.
        let closed = |error: &dyn std::fmt::Display| {
            tracing::warn!(file = %file.display(), %error, "cannot read the MCP choice, MCP stays off");
            McpChoice {
                enabled: false,
                ..McpChoice::from(config)
            }
        };
        let choice = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_or_else(|error| closed(&error), McpChoice::normalised),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => McpChoice::from(config),
            Err(error) => closed(&error),
        };
        Self {
            file,
            choice: watch::Sender::new(choice),
            saving: tokio::sync::Mutex::new(()),
        }
    }

    /// The current choice.
    #[must_use]
    pub fn choice(&self) -> McpChoice {
        self.choice.borrow().clone()
    }

    /// Follow the choice.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<McpChoice> {
        self.choice.subscribe()
    }

    /// Store and apply a change of the current choice.
    ///
    /// # Errors
    /// The choice could not be stored; nothing has changed then.
    pub async fn update(&self, change: impl FnOnce(&mut McpChoice)) -> std::io::Result<McpChoice> {
        let _saving = self.saving.lock().await;
        let mut choice = self.choice();
        change(&mut choice);
        let choice = choice.normalised();
        let file = self.file.clone();
        let bytes = serde_json::to_vec_pretty(&choice)?;
        tokio::task::spawn_blocking(move || crate::paths::atomic_write(&file, &bytes))
            .await
            .map_err(std::io::Error::other)??;
        self.choice.send_replace(choice.clone());
        Ok(choice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_configuration_counts_until_someone_chooses() {
        let data = tempfile::tempdir().unwrap();
        let config = McpConfig {
            toolsets: vec!["core".into(), "sequencer".into(), "unknown".into()],
            ..McpConfig::default()
        };
        let switch = McpSwitch::open(&config, data.path());
        let first = switch.choice();
        assert!(first.enabled);
        assert_eq!(first.tokenless_scope, Scope::Read);
        assert_eq!(first.toolsets, [McpToolset::Sequencer]);
        assert_eq!(first.toolset_names(), ["core", "sequencer"]);

        let chosen = switch
            .update(|choice| {
                choice.enabled = false;
                choice.toolsets = vec![
                    McpToolset::Sequencer,
                    McpToolset::Operations,
                    McpToolset::Sequencer,
                ];
            })
            .await
            .unwrap();
        assert_eq!(
            chosen.toolsets,
            [McpToolset::Operations, McpToolset::Sequencer]
        );
        assert_eq!(McpSwitch::open(&config, data.path()).choice(), chosen);
    }

    #[test]
    fn a_damaged_file_keeps_the_server_off() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("mcp.json"), "{").unwrap();
        let config = McpConfig::default();
        assert!(config.enabled);
        assert!(!McpSwitch::open(&config, data.path()).choice().enabled);
    }
}
