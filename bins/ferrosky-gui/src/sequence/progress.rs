// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What a running sequence does now, for the Tonight page: the step, the frames of the current
//! target by filter, the step after it and the time left.

use super::{Panel, labels};
use crate::i18n::tr;
use crate::ui_preferences::Language;
use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    Node,
    runtime::{NodeState, NodeStatus},
};
use serde_json::Value;
use std::collections::HashMap;

/// Light frames of one filter and exposure in the current target.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    /// Filter name; `None` without a filter wheel.
    pub(crate) filter: Option<String>,
    pub(crate) exposure_s: f64,
    pub(crate) done: u32,
    pub(crate) planned: u32,
}

/// The exposure step that runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Exposure {
    /// Frame in progress, from one.
    pub(crate) frame: u32,
    pub(crate) count: u32,
    /// Length of one frame.
    pub(crate) seconds: f64,
    pub(crate) filter: Option<String>,
    /// Seconds left of the frame in progress.
    pub(crate) left_s: f64,
    /// Finished part of the frame in progress.
    pub(crate) fraction: f32,
}

/// The state of a running sequence.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Progress {
    pub(crate) target: Option<String>,
    /// The step that runs, in words.
    pub(crate) step: Option<String>,
    pub(crate) exposure: Option<Exposure>,
    /// The step after it, in words.
    pub(crate) next: Option<String>,
    pub(crate) rows: Vec<Row>,
    /// Exposure time left for this target. `None` when a condition decides how long it runs.
    pub(crate) left_s: Option<f64>,
    /// The sequence flips the mount at the meridian.
    pub(crate) flips: bool,
}

fn takes_frames(kind: &str) -> bool {
    matches!(
        kind,
        "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure"
    )
}

fn text(node: &Node, key: &str) -> Option<String> {
    node.params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn frames(node: &Node) -> u32 {
    if node.kind == "imaging.takeManyExposures" {
        node.params
            .get("count")
            .and_then(Value::as_u64)
            .and_then(|count| u32::try_from(count).ok())
            .unwrap_or(1)
            .max(1)
    } else {
        1
    }
}

fn exposure_s(node: &Node) -> f64 {
    node.params
        .get("exposureS")
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .unwrap_or(0.0)
}

/// The path from the root to the innermost running item.
fn running_path<'a>(node: &'a Node, states: &HashMap<Uuid, NodeState>) -> Option<Vec<&'a Node>> {
    let runs = states
        .get(&node.id)
        .is_some_and(|state| state.status == NodeStatus::Running);
    // Triggers run their containers while the item they belong to waits.
    let inner = node
        .triggers
        .iter()
        .chain(&node.items)
        .find_map(|child| running_path(child, states));
    match inner {
        Some(mut path) => {
            path.insert(0, node);
            Some(path)
        }
        None => runs.then(|| vec![node]),
    }
}

/// The next enabled step after the last node of `path`, looking outwards.
fn following<'a>(path: &[&'a Node]) -> Option<&'a Node> {
    for pair in path.windows(2).rev() {
        let (parent, child) = (pair[0], pair[1]);
        let index = parent.items.iter().position(|item| item.id == child.id);
        if let Some(index) = index
            && let Some(next) = parent.items[index + 1..].iter().find(|item| item.enabled)
        {
            return Some(first_step(next));
        }
        // A repeated container starts over; what follows then is not known.
        if !parent.conditions.is_empty() {
            return None;
        }
    }
    None
}

fn first_step(node: &Node) -> &Node {
    if text(node, "name").is_some() {
        return node;
    }
    node.items
        .iter()
        .find(|item| item.enabled)
        .map_or(node, first_step)
}

/// Collect the light frames below `node`, one row per filter and exposure.
fn collect(
    node: &Node,
    states: &HashMap<Uuid, NodeState>,
    running: Option<(Uuid, u32)>,
    rows: &mut Vec<Row>,
    repeats: &mut bool,
) {
    if !node.enabled {
        return;
    }
    if takes_frames(&node.kind) {
        if text(node, "type").is_some_and(|kind| kind != "light") {
            return;
        }
        let planned = frames(node);
        let done = match states.get(&node.id).map(|state| state.status) {
            Some(NodeStatus::Finished) => planned,
            Some(NodeStatus::Running) => running
                .filter(|(id, _)| *id == node.id)
                .map_or(0, |(_, done)| done.min(planned)),
            _ => 0,
        };
        let (filter, exposure_s) = (text(node, "filter"), exposure_s(node));
        let same = rows
            .iter_mut()
            .find(|row| row.filter == filter && (row.exposure_s - exposure_s).abs() < f64::EPSILON);
        if let Some(row) = same {
            row.done += done;
            row.planned += planned;
        } else {
            rows.push(Row {
                filter,
                exposure_s,
                done,
                planned,
            });
        }
        return;
    }
    *repeats |= !node.conditions.is_empty();
    for item in &node.items {
        collect(item, states, running, rows, repeats);
    }
}

fn has_flip(node: &Node) -> bool {
    node.enabled
        && (matches!(
            node.kind.as_str(),
            "trigger.meridianFlip" | "trigger.programmableMeridianFlip"
        ) || node.triggers.iter().chain(&node.items).any(has_flip))
}

/// Derive the progress. `capture` is the finished fraction of the running capture job.
pub(super) fn progress<'a>(
    root: &'a Node,
    states: &HashMap<Uuid, NodeState>,
    capture: Option<f64>,
    name: impl Fn(&'a Node) -> String,
) -> Progress {
    let path = running_path(root, states).unwrap_or_default();
    let current = path.last().copied().filter(|node| node.id != root.id);
    let target = path
        .iter()
        .rev()
        .find(|node| node.kind == "container.deepSkyObject")
        .copied();
    let exposure = current
        .filter(|node| takes_frames(&node.kind))
        .zip(capture)
        .map(|(node, fraction)| {
            let count = frames(node);
            let passed = fraction.clamp(0.0, 1.0) * f64::from(count);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let done = (passed.floor() as u32).min(count - 1);
            let part = (passed - f64::from(done)).clamp(0.0, 1.0);
            let seconds = exposure_s(node);
            Exposure {
                frame: done + 1,
                count,
                seconds,
                filter: text(node, "filter"),
                left_s: seconds * (1.0 - part),
                #[allow(clippy::cast_possible_truncation)]
                fraction: part as f32,
            }
        });
    let (mut rows, mut repeats) = (Vec::new(), false);
    let running = current
        .zip(exposure.as_ref())
        .map(|(node, exposure)| (node.id, exposure.frame - 1));
    collect(
        target.unwrap_or(root),
        states,
        running,
        &mut rows,
        &mut repeats,
    );
    let started = exposure
        .as_ref()
        .map_or(0.0, |exposure| exposure.seconds - exposure.left_s);
    let left: f64 = rows
        .iter()
        .map(|row| f64::from(row.planned.saturating_sub(row.done)) * row.exposure_s)
        .sum();
    Progress {
        target: target.and_then(|node| text(node, "name")),
        step: current.map(&name),
        exposure,
        next: following(&path).map(&name),
        left_s: (!repeats && !rows.is_empty()).then_some((left - started).max(0.0)),
        rows,
        flips: has_flip(root),
    }
}

impl Panel {
    /// The progress of the running sequence, or `None` while none runs or its definition loads.
    pub(crate) fn progress(&self, capture: Option<f64>, language: Language) -> Option<Progress> {
        if !self.running() {
            return None;
        }
        let tree = self.current_tree()?;
        let types = self.types();
        Some(progress(
            &tree.value.root,
            &self.statuses,
            capture,
            |node| {
                if takes_frames(&node.kind) {
                    let exposure = crate::app::exposure_text(exposure_s(node), language);
                    return match text(node, "filter") {
                        Some(filter) => tr!(
                            language,
                            "tonight-frames-step-filter",
                            filter = filter,
                            count = frames(node),
                            exposure = exposure
                        ),
                        None => tr!(
                            language,
                            "tonight-frames-step",
                            count = frames(node),
                            exposure = exposure
                        ),
                    };
                }
                text(node, "name").unwrap_or_else(|| {
                    types.and_then(|types| types.get(&node.kind)).map_or_else(
                        || node.kind.clone(),
                        |item| labels::item(item, language).to_owned(),
                    )
                })
            },
        ))
    }

    /// Requests that keep the run state fresh while another page shows it.
    pub(crate) fn background(&mut self, ctx: &eframe::egui::Context) -> Option<super::Request> {
        ctx.request_repaint_after(super::POLL);
        (!self.refreshing && !self.commanding && std::time::Instant::now() >= self.next_poll)
            .then(|| self.refresh(self.library.is_none()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shots(filter: &str, count: u32) -> Node {
        let mut node = Node::new("imaging.takeManyExposures");
        node.params =
            json!({"filter": filter, "exposureS": 180.0, "count": count, "type": "light"})
                .as_object()
                .unwrap()
                .clone();
        node
    }

    fn sequence() -> Node {
        let mut root = Node::new("container.sequential");
        let mut target = Node::new("container.deepSkyObject");
        target.params = json!({"name": "M31"}).as_object().unwrap().clone();
        target.triggers = vec![Node::new("trigger.meridianFlip")];
        target.items = vec![
            shots("L", 80),
            Node::new("autofocus.runAutofocus"),
            shots("R", 20),
        ];
        root.items = vec![target];
        root
    }

    fn state(status: NodeStatus) -> NodeState {
        NodeState::new(status, 1)
    }

    #[test]
    fn a_running_exposure_shows_frame_filter_rest_and_the_next_step() {
        let root = sequence();
        let target = &root.items[0];
        let states = HashMap::from([
            (root.id, state(NodeStatus::Running)),
            (target.id, state(NodeStatus::Running)),
            (target.items[0].id, state(NodeStatus::Running)),
        ]);
        let found = progress(&root, &states, Some(42.5 / 80.0), |node| node.kind.clone());
        assert_eq!(found.target.as_deref(), Some("M31"));
        let exposure = found.exposure.unwrap();
        assert_eq!((exposure.frame, exposure.count), (43, 80));
        assert!((exposure.left_s - 90.0).abs() < 1e-6);
        assert_eq!(found.next.as_deref(), Some("autofocus.runAutofocus"));
        assert_eq!((found.rows[0].done, found.rows[0].planned), (42, 80));
        assert_eq!((found.rows[1].done, found.rows[1].planned), (0, 20));
        assert!((found.left_s.unwrap() - (37.5 + 20.0) * 180.0).abs() < 1e-6);
        assert!(found.flips);
    }

    #[test]
    fn repeated_targets_have_no_end_time_and_disabled_steps_do_not_count() {
        let mut root = sequence();
        root.items[0].conditions = vec![Node::new("condition.time")];
        root.items[0].items[2].enabled = false;
        let target = &root.items[0];
        let states = HashMap::from([
            (target.id, state(NodeStatus::Running)),
            (target.items[0].id, state(NodeStatus::Finished)),
            (target.items[1].id, state(NodeStatus::Running)),
        ]);
        let found = progress(&root, &states, None, |node| node.kind.clone());
        assert_eq!(found.step.as_deref(), Some("autofocus.runAutofocus"));
        assert!(found.exposure.is_none() && found.next.is_none() && found.left_s.is_none());
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[0].done, 80);
    }

    #[test]
    fn nothing_is_claimed_before_the_first_step_reports() {
        let found = progress(&sequence(), &HashMap::new(), None, |node| node.kind.clone());
        assert!(found.step.is_none() && found.target.is_none());
        assert_eq!(found.rows.len(), 2);
    }
}
