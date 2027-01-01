// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Write plugins for the Ferrosky astrophotography suite.
//!
//! A plugin is a program of its own. Ferrosky starts it, and it says what it offers: steps and
//! triggers for the sequencer, routes, a settings section and panels. [`Plugin`] takes the
//! functions for them and does the talking.
//!
//! ```no_run
//! use ferrosky_plugin::{Failure, Plugin, Response};
//! use serde_json::json;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), ferrosky_plugin::Error> {
//!     Plugin::new(env!("CARGO_PKG_VERSION"))
//!         .instruction("waitForStars", |call| async move {
//!             let wanted = call.settings["stars"].as_u64().unwrap_or(10);
//!             call.progress(None, "looking for stars");
//!             if wanted == 0 {
//!                 return Err(Failure::new("at least one star is needed"));
//!             }
//!             Ok(json!({ "stars": wanted }))
//!         })
//!         .route("/state", |request| async move {
//!             Response::json(&json!({ "level": request.host.settings()["level"] }))
//!         })
//!         .panel("main")
//!         .run()
//!         .await
//! }
//! ```
//!
//! What the plugin offers must also be in its `plugin.toml`.
//!
//! - [`Host::api`] is the whole REST and WebSocket API, with the rights the user granted.
//! - [`Host::open_frames`] runs a camera and hands over its frames through shared memory.
//! - Standard output and error of the plugin are its log.

mod api;
mod call;
mod frames;
mod host;
mod tolerant;
mod wire;

#[cfg(test)]
mod tests;

/// The examples of the developer documentation must compile.
#[cfg(doctest)]
mod guide {
    #[doc = include_str!("../../../docs/plugins/tutorial.md")]
    struct Tutorial;
    #[doc = include_str!("../../../docs/plugins/sdk.md")]
    struct Sdk;
    #[doc = include_str!("../../../docs/plugins/panels.md")]
    struct Panels;
    #[doc = include_str!("../../../docs/plugins/frames.md")]
    struct Frames;
}

pub use api::{Api, ApiError, Events};
pub use call::{Failure, Instruction, Request, Response, Trigger};
pub use frames::{Frame, FrameRequest, FrameStream};
pub use host::{Error, Host, Launch, Plugin};

/// Reading frame streams without [`FrameStream`].
pub use ferrosky_framering as framering;
/// Types of the API and of the messages between plugin and daemon.
pub use ferrosky_proto as proto;
