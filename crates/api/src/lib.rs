// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ferrosky native HTTP/WebSocket API.

// `ApiProblem` embeds the contract `Problem` by value, so `Result<_, ApiProblem>` is large by design.
#![allow(
    clippy::result_large_err,
    clippy::doc_markdown,
    clippy::unused_async,
    clippy::unused_async_trait_impl
)]

pub mod auth;
#[cfg(feature = "mcp")]
pub mod dispatch;
pub mod docs;
pub mod extract;
pub mod map;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod problem;
pub mod routes;
pub mod server;
pub mod ws;

pub use ferrosky_proto as proto;
pub use problem::{ApiProblem, ApiResult, from_kind};
pub use server::{router, serve, serve_with_ready};
