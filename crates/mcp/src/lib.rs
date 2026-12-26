// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native MCP server for Ferrosky.
//!
//! The server turns the daemon's `OpenAPI` document into MCP tools and runs every call through a
//! [`Backend`], which the daemon implements by dispatching into its own `/api/v1` router. Only
//! this crate imports the `rmcp` SDK (see `docs/ARCHITECTURE.md`, "MCP SDK decision"); the
//! [`backend`], [`catalogue`], [`output`], [`origin`], [`resources`], [`prompts`], [`confirm`],
//! [`coverage`] and [`notify`] modules know nothing about it.

pub mod backend;
pub mod catalogue;
pub mod confirm;
pub mod core_tools;
pub mod coverage;
mod coverage_table;
pub mod exec;
pub mod hub;
pub mod notify;
pub mod origin;
pub mod output;
pub mod progress;
pub mod prompts;
pub mod resources;
pub mod seq_tools;
pub mod server;
mod shape;
pub mod spec;

pub use backend::{Backend, Caller, CallerKind, McpEvent, OperationCall, OperationOutcome};
pub use catalogue::{
    Catalogue, DEFAULT_WAIT_S, MAX_WAIT_S, Operation, TOOLSET_CORE, TOOLSET_OPERATIONS, ToolDef,
};
pub use core_tools::{UNMAPPED_PINS_TOOLS, specs as core_specs};
pub use origin::{ORIGIN_REASON, origin_allowed};
pub use seq_tools::TOOLSET_SEQUENCER;
pub use server::{
    CONFIRMATION_DECLINED_REASON, CONFIRMATION_REQUIRED_REASON, McpService, McpSettings,
    SESSION_LIMIT_REASON, StdioError, serve_stdio, serve_stream,
};
