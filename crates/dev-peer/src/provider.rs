// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Provider of `peer:mount`.

use crate::BACKEND;
use crate::mirror::PeerMirror;
use crate::mount::PeerMount;
use ferrosky_coord::link::PeerLinkHandle;
use ferrosky_core::error::DeviceResult;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_mount};
use futures::future::BoxFuture;
use std::sync::Arc;

/// Id of the leader's mount on a follower.
pub const MOUNT_ID: &str = "peer:mount";

/// Offers the leader's mount to the mount slot of a follower. Nothing is claimed: the device
/// is a mirror.
pub struct PeerProvider {
    mirror: Arc<PeerMirror>,
}

impl PeerProvider {
    /// A provider for the mirror fed by `link`. The link is attached to the mirror so the
    /// mount can read the leader's capabilities.
    #[must_use]
    pub fn new(link: PeerLinkHandle, mirror: Arc<PeerMirror>) -> Arc<Self> {
        mirror.attach_link(link);
        Arc::new(Self { mirror })
    }
}

impl DeviceProvider for PeerProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if kind != DeviceKind::Mount {
                return Ok(Vec::new());
            }
            let leader = self.mirror.leader();
            let mut descriptor =
                DeviceDescriptor::new(MOUNT_ID, "Leader mount", BACKEND, DeviceKind::Mount);
            descriptor.display_name = if leader.is_empty() {
                "Leader mount (read-only)".to_owned()
            } else {
                format!("Mount of {leader} (read-only)")
            };
            "The group leader's mount, mirrored read-only over the peer link."
                .clone_into(&mut descriptor.description);
            descriptor.read_only = true;
            Ok(vec![descriptor])
        })
    }

    fn open(&self, mut ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            ctx.descriptor.read_only = true;
            Ok(spawn_mount(PeerMount::new(self.mirror.clone()), ctx).into())
        })
    }
}
