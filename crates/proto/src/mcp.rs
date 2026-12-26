// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The switch of the MCP server.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Scope;

/// A group of tools the MCP server offers besides its core tools.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum McpToolset {
    /// One tool for every operation of the API.
    Operations,
    /// One tool for every sequence item.
    Sequencer,
}

impl McpToolset {
    /// All of them.
    pub const ALL: [Self; 2] = [Self::Operations, Self::Sequencer];

    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Operations => "operations",
            Self::Sequencer => "sequencer",
        }
    }
}

/// `GET /system/mcp`: the MCP server for AI programs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpServerDto {
    /// This daemon was built with the MCP server.
    pub available: bool,
    /// The daemon serves `/mcp`.
    pub enabled: bool,
    /// What a program on the daemon's computer may do without a token. Other computers always
    /// need a token.
    pub tokenless_scope: Scope,
    /// The toolsets offered besides the core tools.
    pub toolsets: Vec<McpToolset>,
}

/// `PUT /system/mcp`: change the MCP server. Absent fields keep their value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpServerRequest {
    /// Serve `/mcp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// What a program on the daemon's computer may do without a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenless_scope: Option<Scope>,
    /// The toolsets offered besides the core tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolsets: Option<Vec<McpToolset>>,
}
