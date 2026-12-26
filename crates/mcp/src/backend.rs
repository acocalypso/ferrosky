// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The seam between the MCP server and the daemon.
//!
//! `ferrosky-mcp` never calls the application directly. It asks a [`Backend`] for the `OpenAPI`
//! document, dispatches operations through it and subscribes to events. The daemon implements it
//! in `ferrosky-api` by running the `/api/v1` router in process, so an MCP call hits the same
//! handler, scope check and job model as an HTTP call.

use ferrosky_proto::Scope;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde_json::Value;

/// How a caller proved its identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallerKind {
    /// A valid bearer token.
    Token,
    /// No token. The daemon capped the scope to `[mcp] tokenlessScope`.
    Tokenless,
}

/// Identity of the MCP caller. The HTTP mount inserts it as a request extension; it never
/// carries a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Token name, or `loopback` for a tokenless local caller.
    pub name: String,
    /// Granted scope.
    pub scope: Scope,
    /// How the caller authenticated.
    pub kind: CallerKind,
}

/// One REST operation to run on behalf of a caller.
#[derive(Clone, Debug, PartialEq)]
pub struct OperationCall {
    /// Who calls.
    pub caller: Caller,
    /// HTTP method.
    pub method: String,
    /// Path relative to `/api/v1`, percent-encoded, with the query string.
    pub path_and_query: String,
    /// Extra request headers (`Prefer`).
    pub headers: Vec<(String, String)>,
    /// JSON request body.
    pub body: Option<Value>,
}

/// The raw answer of an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationOutcome {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type` of the body, without parameters.
    pub content_type: Option<String>,
    /// Response headers worth reporting (`location`).
    pub headers: Vec<(String, String)>,
    /// Response body.
    pub body: Vec<u8>,
}

/// One event of the daemon journal.
#[derive(Clone, Debug, PartialEq)]
pub struct McpEvent {
    /// Global sequence.
    pub seq: u64,
    /// Topic.
    pub topic: String,
    /// Payload.
    pub data: Value,
}

/// What the MCP server needs from the daemon.
pub trait Backend: Send + Sync + 'static {
    /// The `OpenAPI` document served at `/api/v1/openapi.json`.
    fn openapi(&self) -> Value;

    /// Run one operation. The scope check happens inside, exactly as for HTTP.
    fn call(&self, call: OperationCall) -> BoxFuture<'_, OperationOutcome>;

    /// Events matching `topics`, replayed after `resume_after` when given, then live.
    fn events(
        &self,
        topics: Vec<String>,
        resume_after: Option<u64>,
    ) -> BoxStream<'static, McpEvent>;
}
