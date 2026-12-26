// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Peer devices of a dual-rig group (M11, ARCHITECTURE 15.3): a follower sees the leader's
//! mount as the read-only device `peer:mount` and the leader's guider as the guider source
//! `peer`.
//!
//! Both are mirrors. A [`PeerMirror`] keeps the leader's last `device.state` of the mount and
//! its `guider.state`, fed by the follower's peer link; [`PeerMount`] and [`PeerGuider`] read
//! from it and refuse every write with `409 peer-read-only`. Mount-moving actions go through
//! coordination requests instead.

// The driver traits use `async fn`; most of the refusals have nothing to await.
#![allow(clippy::unused_async_trait_impl, clippy::unused_async)]

mod guider;
mod mirror;
mod mount;
mod provider;

pub use guider::PeerGuider;
pub use mirror::{MountMirror, PeerMirror};
pub use mount::PeerMount;
pub use provider::{MOUNT_ID, PeerProvider};

/// Backend key of the peer devices (`peer:mount`).
pub const BACKEND: &str = "peer";

#[cfg(test)]
mod tests;
