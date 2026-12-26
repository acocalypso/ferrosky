// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Where a run stands, so that a later process can go on with it.
//!
//! The run records what it has completed while it works. An item that was interrupted is not
//! recorded, so a continued run starts it from its beginning. Generated children of dynamic
//! containers are left out: their source decides again what comes next.

use super::{
    ErrorBehavior, Failure, Live, NodeState, NodeStatus, Registry, Sequencer, subtree_items,
    target_scope,
};
use crate::{Node, SequenceDoc};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

/// A definition with the progress of its last run.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    /// The authored definition, with the live edits of the run.
    pub document: SequenceDoc,
    /// Whether the run was started without the preliminary checks.
    pub skip_validation: bool,
    /// Progress of the nodes that the run reached.
    pub progress: BTreeMap<Uuid, NodeProgress>,
}

/// Progress of one node.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NodeProgress {
    /// Final status, once the node is done.
    pub done: Option<NodeState>,
    /// What the parent does about the failure of a node that is done.
    pub behavior: ErrorBehavior,
    /// Loop iteration that a container is in, from 0.
    pub iteration: u64,
    /// Time a container has run, without the time the daemon was not running.
    pub elapsed_s: f64,
    /// Completed repetitions of an item with a count.
    pub repetitions: u32,
    /// Failure of an earlier repetition that did not end the item.
    pub repetition_error: Option<String>,
    /// When this process entered the container. `elapsed_s` is the time before.
    #[serde(skip)]
    pub(super) entered: Option<Instant>,
}

/// The item that a continued run starts with.
#[derive(Clone, Copy, Debug)]
pub struct Next<'a> {
    /// The item, or a container that generates its items.
    pub node: &'a Node,
    /// The enclosing deep-sky target.
    pub target: Option<&'a Node>,
    /// Whether it belongs to the end area.
    pub end_area: bool,
    /// Its completed repetitions.
    pub repetitions: u32,
}

/// Time a container has run, across restarts of the daemon.
#[derive(Clone, Copy)]
pub(super) struct Runtime {
    before: Duration,
    entered: Instant,
}

impl Runtime {
    pub(super) fn elapsed(self) -> Duration {
        self.before.saturating_add(self.entered.elapsed())
    }
}

impl NodeProgress {
    fn before(&self) -> Duration {
        Duration::try_from_secs_f64(self.elapsed_s).unwrap_or_default()
    }
}

impl Checkpoint {
    /// Completed and total enabled items, without containers.
    #[must_use]
    pub fn counts(&self, registry: &Registry) -> (usize, usize) {
        fn count(
            node: &Node,
            done: bool,
            checkpoint: &Checkpoint,
            registry: &Registry,
            sum: &mut (usize, usize),
        ) {
            if !node.enabled {
                return;
            }
            let done = done || checkpoint.done(node.id).is_some();
            let traits = registry.traits(&node.kind);
            if traits.container && !traits.dynamic_children {
                for item in &node.items {
                    count(item, done, checkpoint, registry, sum);
                }
            } else {
                sum.0 += usize::from(done);
                sum.1 += 1;
            }
        }
        let mut sum = (0, 0);
        count(&self.document.root, false, self, registry, &mut sum);
        sum
    }

    /// The first item that a continued run works on.
    #[must_use]
    pub fn next(&self, registry: &Registry) -> Option<Next<'_>> {
        let root = &self.document.root;
        // A failure ends the run in the end area, and nothing else runs after it.
        let failed = self.done(root.id).is_some() || self.aborted(root);
        self.next_in(root, None, (false, failed, false), registry)
    }

    /// Whether a failure is on its way up to the root.
    fn aborted(&self, node: &Node) -> bool {
        node.items.iter().any(|item| {
            self.progress.get(&item.id).is_some_and(|progress| {
                progress
                    .done
                    .as_ref()
                    .is_some_and(|state| state.status == NodeStatus::Failed)
                    && matches!(
                        progress.behavior,
                        ErrorBehavior::Abort | ErrorBehavior::SkipToEnd
                    )
            }) && node.kind != "container.endArea"
                || self.done(item.id).is_none() && self.aborted(item)
        })
    }

    fn done(&self, id: Uuid) -> Option<&NodeState> {
        self.progress.get(&id)?.done.as_ref()
    }

    fn next_in<'a>(
        &'a self,
        node: &'a Node,
        target: Option<&'a Node>,
        // In the end area, only the end area is left, everything runs once more.
        (end_area, only_end, again): (bool, bool, bool),
        registry: &Registry,
    ) -> Option<Next<'a>> {
        let end_area = end_area || node.kind == "container.endArea";
        let root = node.id == self.document.root.id;
        if !node.enabled || (!root && !again && self.done(node.id).is_some()) {
            return None;
        }
        let target = target_scope(node, target);
        let traits = registry.traits(&node.kind);
        if !traits.container || traits.dynamic_children {
            return (end_area || !only_end).then(|| Next {
                node,
                target,
                end_area,
                repetitions: self
                    .progress
                    .get(&node.id)
                    .map_or(0, |progress| progress.repetitions),
            });
        }
        let first = |again| {
            node.items
                .iter()
                .find_map(|item| self.next_in(item, target, (end_area, only_end, again), registry))
        };
        // A loop whose items are all done is about to start over.
        first(again).or_else(|| {
            let repeats = node.conditions.iter().any(|condition| condition.enabled);
            (repeats && !again && !only_end).then(|| first(true))?
        })
    }
}

impl Live {
    /// Forget the progress of a node's items, before they run again.
    pub(super) fn forget_children(&mut self, parent: Uuid) {
        for (id, _) in subtree_items(self, parent) {
            self.progress.remove(&id);
        }
    }

    pub(super) fn record(&mut self, id: Uuid, change: impl FnOnce(&mut NodeProgress)) {
        // An interrupted run keeps its last progress: what is cancelled now is not done.
        if !self.cancel.is_cancelled() {
            change(self.progress.entry(id).or_default());
            self.progress_version = self.progress_version.wrapping_add(1);
        }
    }
}

impl Sequencer {
    /// The definition with the progress of the current or last run.
    #[must_use]
    pub fn checkpoint(&self) -> Checkpoint {
        let live = self.live.read();
        let document = live.authored();
        let progress = live
            .progress
            .iter()
            .filter(|(id, _)| {
                // Generated branches are not part of the authored definition.
                live.emitted.is_empty() || document.root.find(**id).is_some()
            })
            .map(|(id, progress)| {
                let mut progress = progress.clone();
                if let Some(entered) = progress.entered.take() {
                    progress.elapsed_s = (progress.before() + entered.elapsed()).as_secs_f64();
                }
                (*id, progress)
            })
            .collect();
        let skip_validation = !live.validate_edits;
        drop(live);
        Checkpoint {
            document: SequenceDoc::clone(&document),
            skip_validation,
            progress,
        }
    }

    /// Changes whenever [`Self::checkpoint`] has something new to save.
    #[must_use]
    pub fn checkpoint_version(&self) -> (u64, u64) {
        let live = self.live.read();
        (live.generation, live.progress_version)
    }

    /// The outcome of a node that was done before the daemon restarted.
    pub(super) fn done_before(live: &Live, id: Uuid) -> Option<Result<NodeStatus, Failure>> {
        let progress = live.progress.get(&id)?;
        let state = progress.done.as_ref()?;
        Some(if state.status == NodeStatus::Failed {
            Err(Failure {
                message: state.error.clone().unwrap_or_default(),
                behavior: progress.behavior,
            })
        } else {
            Ok(state.status)
        })
    }

    pub(super) fn record_done(&self, id: Uuid, result: &Result<NodeStatus, Failure>) {
        let mut live = self.live.write();
        let (status, behavior) = match result {
            Ok(status) => (*status, ErrorBehavior::default()),
            Err(failure) => (NodeStatus::Failed, failure.behavior),
        };
        let mut state = NodeState::new(status, live.nodes.get(&id).map_or(0, |s| s.attempt));
        state.error = result.as_ref().err().map(|failure| failure.message.clone());
        live.record(id, |progress| {
            progress.done = Some(state);
            progress.behavior = behavior;
        });
    }

    /// Enter a container: its loop iteration and running time, and whether it goes on with an
    /// iteration that was interrupted.
    pub(super) fn enter(&self, id: Uuid) -> (u64, Runtime, bool) {
        let mut live = self.live.write();
        let entered = Instant::now();
        let known = live.progress.get(&id);
        let resumed = known.is_some_and(|progress| progress.entered.is_none());
        let (iteration, before) = known
            .filter(|_| resumed)
            .map_or((0, Duration::ZERO), |p| (p.iteration, p.before()));
        if !resumed {
            // Another attempt runs all items again.
            live.forget_children(id);
        }
        live.record(id, |progress| {
            progress.iteration = iteration;
            progress.elapsed_s = before.as_secs_f64();
            progress.entered = Some(entered);
        });
        (iteration, Runtime { before, entered }, resumed)
    }

    pub(super) fn record_iteration(&self, id: Uuid, iteration: u64) {
        self.live
            .write()
            .record(id, |progress| progress.iteration = iteration);
    }

    pub(super) fn repetitions(&self, id: Uuid) -> (u32, Option<String>) {
        self.live
            .read()
            .progress
            .get(&id)
            .map_or((0, None), |progress| {
                (progress.repetitions, progress.repetition_error.clone())
            })
    }

    pub(super) fn record_repetition(&self, id: Uuid, error: Option<&str>) {
        self.live.write().record(id, |progress| {
            progress.repetitions = progress.repetitions.saturating_add(1);
            if let Some(error) = error {
                progress.repetition_error = Some(error.to_owned());
            }
        });
    }
}

#[cfg(test)]
mod tests;
