// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Admin-authorized equipment profile changes from a running sequence.

use ferrosky_core::CancellationToken;
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

use super::host::AppHost;

#[derive(Default)]
pub(super) struct RunAuthorization(Mutex<BTreeMap<Uuid, Map<String, Value>>>);

impl RunAuthorization {
    pub(super) fn set(&self, switches: BTreeMap<Uuid, Map<String, Value>>) {
        *self.0.lock() = switches;
    }

    pub(super) fn clear(&self) {
        self.0.lock().clear();
    }

    pub(super) fn protects_definition(&self) -> bool {
        !self.0.lock().is_empty()
    }

    /// Whether `node` is a switch that was authorized at start with these exact parameters.
    fn permits(&self, node: &Node) -> bool {
        self.0.lock().get(&node.id) == Some(&node.params)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inputs {
    profile_id: Uuid,
    #[serde(default = "reconnect_by_default")]
    reconnect: bool,
}

fn reconnect_by_default() -> bool {
    true
}

pub(super) fn switches(root: &Node) -> BTreeMap<Uuid, Map<String, Value>> {
    let mut result = BTreeMap::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if !node.enabled {
            continue;
        }
        if node.kind == "equipment.switchProfile" {
            result.insert(node.id, node.params.clone());
        }
        pending.extend(
            node.items
                .iter()
                .chain(&node.conditions)
                .chain(&node.triggers),
        );
    }
    result
}

pub(super) fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    let input: Inputs = host.params(node)?;
    if host.core.profiles().get(input.profile_id).is_none() {
        return Err("select an existing Ferrosky equipment profile".into());
    }
    Ok(())
}

/// Run the authorized profile switch as an equipment job.
///
/// The job disconnects every slot, activates the profile and, with `reconnect`, connects the
/// new profile's devices; see `CoreHandle::switch_equipment_profile_job`. A cooled camera is
/// disconnected without warming, as in N.I.N.A.; add a warm-camera step before the switch
/// when that matters.
pub(super) async fn execute(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if !host.profile_authorization.permits(node) {
        return Err("the profile switch was not authorized when this run started".into());
    }
    let input: Inputs = host.params(node)?;
    let job = host
        .core
        .switch_equipment_profile_job(input.profile_id, input.reconnect)
        .map_err(|error| error.to_string())?;
    host.wait(job, cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn switch(profile: Uuid, reconnect: bool) -> Node {
        let mut node = Node::new("equipment.switchProfile");
        node.params.insert("profileId".into(), json!(profile));
        node.params.insert("reconnect".into(), json!(reconnect));
        node
    }

    #[test]
    fn only_switches_with_the_authorized_parameters_may_run() {
        let profile = Uuid::now_v7();
        let authorized = switch(profile, true);
        let mut disabled = switch(Uuid::now_v7(), true);
        disabled.enabled = false;
        let mut root = Node::new("container.sequential");
        root.items = vec![authorized.clone(), disabled.clone()];
        let run = RunAuthorization::default();
        assert!(!run.protects_definition());
        run.set(switches(&root));
        assert!(run.protects_definition());
        assert!(run.permits(&authorized));
        // Disabled switches are not authorized, and changed parameters invalidate the grant.
        assert!(!run.permits(&disabled));
        let mut edited = authorized.clone();
        edited.params.insert("reconnect".into(), json!(false));
        assert!(!run.permits(&edited));
        let mut retargeted = authorized.clone();
        retargeted
            .params
            .insert("profileId".into(), json!(Uuid::now_v7()));
        assert!(!run.permits(&retargeted));
        run.clear();
        assert!(!run.permits(&authorized) && !run.protects_definition());
    }
}
