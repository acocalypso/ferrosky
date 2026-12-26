// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notifications: fire-and-forget messages fanned out to every peer.

use super::{CoordError, Engine, Now, Output, PeerRef};
use ferrosky_proto::coord::{CoordClass, CoordKind, CoordNotificationEvent};
use serde_json::Value;

impl Engine {
    /// Fan a notification out to every peer. The sender receives it too and filters on `from`.
    ///
    /// # Errors
    /// [`CoordError::NoGroup`] without a group and [`CoordError::UnknownKind`] for a kind that
    /// is not a notification.
    pub fn notify(
        &mut self,
        _now: Now,
        from: &PeerRef,
        kind: CoordKind,
        payload: Value,
    ) -> Result<(), CoordError> {
        if self.group.is_empty() {
            return Err(CoordError::NoGroup);
        }
        if kind.class() != CoordClass::Notification {
            return Err(CoordError::UnknownKind(format!("{kind:?}")));
        }
        self.out.push(Output::Notification(CoordNotificationEvent {
            kind,
            from: from.to_instance_ref(),
            payload,
        }));
        Ok(())
    }
}
