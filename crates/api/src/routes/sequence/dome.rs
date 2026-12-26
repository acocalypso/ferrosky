// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The dome steps of a sequence, on the follower of the daemon (`ferrosky_app::dome_follow`).

use std::sync::atomic::{AtomicBool, Ordering};

use ferrosky_app::CoreHandle;
use ferrosky_core::CancellationToken;
use ferrosky_sequencer::Node;

/// What the running sequence did to the dome follower.
#[derive(Default)]
pub(super) struct RunFollower {
    /// This run switched following on, so its end switches it off. Following that a person
    /// switched on stays.
    started: AtomicBool,
}

/// Item that lets the dome follow the mount.
pub(super) const ENABLE: &str = "dome.enableDomeSynchronization";

pub(super) fn supports(kind: &str) -> bool {
    matches!(
        kind,
        "dome.enableDomeSynchronization"
            | "dome.disableDomeSynchronization"
            | "dome.synchronizeDome"
    )
}

pub(super) fn validate(node: &Node) -> Result<(), String> {
    if node.params.is_empty() {
        Ok(())
    } else {
        Err("dome synchronization uses the active profile geometry and takes no parameters".into())
    }
}

impl RunFollower {
    /// Execute enable, disable or explicit alignment.
    pub(super) async fn execute(
        &self,
        core: &CoreHandle,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        validate(node)?;
        let follower = core.dome_follower();
        match node.kind.as_str() {
            ENABLE => {
                if follower.start(core).map_err(|error| error.to_string())? {
                    self.started.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            "dome.disableDomeSynchronization" => {
                self.started.store(false, Ordering::Relaxed);
                follower.stop(core, cancel).await
            }
            "dome.synchronizeDome" => follower.align_once(core, cancel).await,
            _ => Err(format!("unknown dome instruction {}", node.kind)),
        }
    }

    /// Confirm alignment before a light frame while the dome follows the mount.
    pub(super) async fn before_capture(
        &self,
        core: &CoreHandle,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let required = self.started.load(Ordering::Relaxed);
        core.dome_follower()
            .before_capture(core, required, cancel)
            .await
    }

    /// Whether this run let the dome follow the mount.
    pub(super) fn started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    /// The sequence reached a terminal state.
    pub(super) fn run_ended(&self, core: &CoreHandle) {
        if self.started.swap(false, Ordering::Relaxed) {
            core.dome_follower().cancel(core);
        }
    }
}
