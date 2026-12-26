// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What MCP offers for every REST operation, and for every tool of the PINS `NINA.Mcp` server.
//!
//! [`COVERAGE`] classifies each `operationId` of the daemon's `OpenAPI` document as a curated
//! [tool](Class::Tool), a [resource](Class::Resource), [generic](Class::Generic) (reachable
//! through `list_operations` and `call_operation`, and as `api_*` tools in the `operations`
//! toolset) or a [waiver](Class::Waiver) with the reason it cannot be a tool. The integration test
//! `tests/coverage.rs` fails for a route that has no entry, so a new operation forces a decision.
//!
//! The table is data. It does not decide anything at run time.

use crate::spec::{Plan, Step, ToolSpec};
use std::collections::BTreeSet;

/// How MCP covers one operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A curated tool runs it (the first tool that does).
    Tool(&'static str),
    /// A resource reads it (the URI or URI template).
    Resource(&'static str),
    /// Only through `call_operation` and the `operations` toolset.
    Generic,
    /// It cannot be a tool, for the reason given.
    Waiver(&'static str),
}

/// `(operationId, class)` for every operation of the API, sorted by `operationId`.
pub const COVERAGE: &[(&str, Class)] = crate::coverage_table::TABLE;

/// The 48 tools of the PINS `NINA.Mcp` server, in the order of its source.
pub const PINS_TOOLS: [&str; 48] = [
    "move_rotator",
    "control_flat_device",
    "control_dome",
    "capture_image",
    "cool_camera",
    "warm_camera",
    "find_targets",
    "connect_device",
    "disconnect_device",
    "get_events",
    "move_focuser",
    "run_autofocus",
    "change_filter",
    "get_guider_report",
    "get_guiding_coach_report",
    "list_guide_incidents",
    "get_guide_incident",
    "start_guiding",
    "stop_guiding",
    "set_switch",
    "get_job",
    "list_jobs",
    "cancel_job",
    "read_log",
    "slew_mount",
    "park_mount",
    "unpark_mount",
    "home_mount",
    "set_tracking",
    "plan_targets",
    "plate_solve",
    "center_target",
    "secure_observatory",
    "get_sequence",
    "list_saved_sequences",
    "list_target_templates",
    "load_sequence",
    "add_target",
    "clear_targets",
    "save_sequence",
    "start_sequence",
    "stop_sequence",
    "reset_sequence",
    "get_session_summary",
    "get_status",
    "get_recent_images",
    "stop_all",
    "get_system_health",
];

/// The class of an operation, if the table has it.
#[must_use]
pub fn class_of(operation_id: &str) -> Option<Class> {
    COVERAGE
        .binary_search_by_key(&operation_id, |(id, _)| id)
        .ok()
        .map(|i| COVERAGE[i].1)
}

fn steps(plan: &Plan, out: &mut Vec<&'static str>) {
    let mut one = |step: &Step| out.push(step.op);
    match plan {
        Plan::One(step) => one(step),
        Plan::Switch { cases, default, .. } => {
            for (_, step) in cases {
                one(step);
            }
            default.iter().for_each(&mut one);
        }
        Plan::Merge(parts) => parts.iter().for_each(|(_, step)| one(step)),
        Plan::Chain(list) => list.iter().for_each(one),
        Plan::Capture => out.extend(["startCapture", "getImage", "getImagePreview"]),
        Plan::Image => out.extend(["listImages", "getImage", "getImagePreview"]),
        Plan::Guide(step) => {
            out.extend(["getGuider", "connectGuider", step.op]);
        }
        Plan::Job => out.push("get_job"),
    }
}

/// The operations a curated tool calls, with the sequence guard's `getSequencerState`.
#[must_use]
pub fn operations_of(spec: &ToolSpec) -> BTreeSet<&'static str> {
    let mut out = Vec::new();
    steps(&spec.plan, &mut out);
    if spec.guard == crate::spec::Guard::Sequence {
        out.push("getSequencerState");
    }
    out.into_iter().collect()
}

/// The operations the `sequencer` toolset calls.
pub const SEQUENCER_TOOL_OPERATIONS: [&str; 3] = [
    "listSequenceItemTypes",
    "getSequencerTree",
    "insertSequenceNode",
];

/// The operations a resource read calls, by URI or URI template.
#[must_use]
pub fn operations_of_resource(uri: &str) -> BTreeSet<&'static str> {
    use crate::resources::{Resolved, resolve};
    let uri = uri.replace("{id}", "x");
    let Some(resolved) = resolve(&uri) else {
        return BTreeSet::new();
    };
    match resolved {
        Resolved::Tool(name) => crate::core_tools::specs()
            .iter()
            .find(|s| s.name == name)
            .map_or_else(BTreeSet::new, operations_of),
        Resolved::Site => ["get_site"].into(),
        Resolved::LatestImage | Resolved::Image(_) => {
            ["listImages", "getImage", "getImagePreview"].into()
        }
        Resolved::Job(_) => ["get_job"].into(),
        Resolved::Report(_) => ["getSessionReport"].into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_and_free_of_duplicates() {
        assert!(COVERAGE.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn pins_has_48_tools_and_one_waiver() {
        let unique: BTreeSet<_> = PINS_TOOLS.iter().collect();
        assert_eq!(unique.len(), 48);
        let names: BTreeSet<&str> = crate::core_tools::specs().iter().map(|s| s.name).collect();
        let mapped = PINS_TOOLS.iter().filter(|t| names.contains(**t)).count();
        assert_eq!(mapped, 47);
        assert_eq!(
            crate::UNMAPPED_PINS_TOOLS
                .iter()
                .map(|(n, _)| *n)
                .collect::<Vec<_>>(),
            ["plan_targets"]
        );
    }
}
