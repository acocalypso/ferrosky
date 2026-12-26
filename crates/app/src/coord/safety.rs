// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Watches the application bus for the events the group cares about: the local safety
//! monitor, the leader's guider and the mount (for the motion log).

use super::{Shared, now};
use crate::events::Event;
use crate::guider::GuiderEvent;
use ferrosky_core::kind::DeviceKind;
use ferrosky_guiding::{GuiderNotification, GuiderState};
use ferrosky_proto::coord::CoordKind;
use ferrosky_proto::{InstanceRole, Timestamp};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

/// Edge-detection state of the watchers.
#[derive(Debug, Default)]
pub(super) struct State {
    /// The safety monitor reported unsafe at the last check.
    unsafe_seen: Mutex<bool>,
    /// The guiding notification last sent by the leader (repeated to a peer that comes up).
    pub(super) last_guiding: Mutex<Option<CoordKind>>,
}

/// Start the watcher task.
pub(super) fn spawn(shared: &Arc<Shared>) {
    let shared = shared.clone();
    let mut rx = shared.bus.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shared.shutdown.cancelled() => break,
                event = rx.recv() => match event {
                    Ok(stamped) => shared.watch_event(&stamped.event),
                    Err(RecvError::Lagged(_)) => {
                        shared.check_safety();
                        shared.check_mount();
                    }
                    Err(RecvError::Closed) => break,
                },
            }
        }
    });
}

impl Shared {
    fn watch_event(self: &Arc<Self>, event: &Event) {
        match event {
            Event::DeviceState(DeviceKind::SafetyMonitor) => self.check_safety(),
            Event::DeviceState(DeviceKind::Mount) => self.check_mount(),
            Event::Guider(event) if self.role == InstanceRole::Leader => {
                if let GuiderEvent::Notification(GuiderNotification::StateChanged {
                    state,
                    previous,
                }) = event.as_ref()
                {
                    self.guider_transition(*state, *previous);
                }
            }
            _ => {}
        }
    }

    /// Raise `safetyUnsafe` on the safe-to-unsafe edge of the local safety monitor.
    fn check_safety(self: &Arc<Self>) {
        let unsafe_now = self
            .equipment
            .safety_monitor()
            .map(|handle| handle.state())
            .is_some_and(|state| {
                state.connected
                    && state
                        .status
                        .is_some_and(|status| status.safe == Some(false))
            });
        let rising = {
            let mut seen = self.safety.unsafe_seen.lock();
            let rising = unsafe_now && !*seen;
            *seen = unsafe_now;
            rising
        };
        if rising {
            tracing::warn!("the safety monitor reports unsafe conditions");
            self.raise_unsafe();
        }
    }

    /// Feed the leader's motion log from the mount status.
    fn check_mount(&self) {
        if self.role != InstanceRole::Leader {
            return;
        }
        let Some(status) = self
            .equipment
            .mount()
            .and_then(|mount| mount.state().status)
        else {
            return;
        };
        self.motion.lock().mount(
            Timestamp(jiff::Timestamp::now()),
            status.slewing,
            status.pulse_guiding,
        );
    }

    /// Announce the guiding transitions of the leader's guider to the group.
    fn guider_transition(self: &Arc<Self>, state: GuiderState, previous: GuiderState) {
        let lost = |s: GuiderState| matches!(s, GuiderState::LostLock | GuiderState::Reacquiring);
        let kind = match state {
            GuiderState::Guiding if lost(previous) => Some(CoordKind::GuidingRecovered),
            GuiderState::Guiding => Some(CoordKind::GuidingStarted),
            GuiderState::LostLock if previous == GuiderState::Guiding => {
                Some(CoordKind::GuidingLost)
            }
            GuiderState::LostLock | GuiderState::Reacquiring => None,
            _ if previous == GuiderState::Guiding || lost(previous) => {
                Some(CoordKind::GuidingStopped)
            }
            _ => None,
        };
        let Some(kind) = kind else { return };
        *self.safety.last_guiding.lock() = Some(kind);
        let payload: Value = json!({ "state": state.as_str() });
        let at = now();
        if let Some(engine) = &self.engine
            && let Err(error) = engine.lock().notify(at, &self.me, kind, payload)
        {
            tracing::debug!(%error, ?kind, "guiding notification not sent");
        }
        self.pump();
    }
}
