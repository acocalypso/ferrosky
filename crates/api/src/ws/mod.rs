// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! WebSocket event streaming.
pub mod hub;
pub mod session;
pub mod source;

pub use hub::{
    EventSource, ReplayGap, SUBPROTOCOL, TopicFilter, WsCommandHandler, ws_route, ws_route_with,
};
pub use session::{Outbox, SessionConfig};
