// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native sequence documents, revisioned tree changes, and the runtime engine.

pub mod advice;
pub mod build;
mod document;
pub mod editor;
pub mod registry;
pub mod runtime;
pub mod store;

pub use document::{
    DocumentError, ErrorBehavior, FORMAT, MAX_DOCUMENT_BYTES, MAX_DOCUMENT_DEPTH,
    MAX_DOCUMENT_NODES, Node, SequenceDoc, VERSION,
};
