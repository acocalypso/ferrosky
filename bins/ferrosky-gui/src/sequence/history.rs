// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Undo and redo as a command stack over the daemon's editor API.
//!
//! Every user change is one editor [`Edit`] plus its inverse, both computed from the reviewed
//! tree before the request is sent. Undo and redo send those edits with the current revision, so
//! a change made elsewhere is detected by the daemon (412) instead of being overwritten.
//!
//! Insert and duplicate create fresh node IDs on every execution. After such an edit the new
//! subtree is matched with the previous one by position and every stored ID is rewritten.

use std::collections::HashMap;

use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    Node,
    editor::{Edit, NodePatch},
};
use serde_json::{Map, Value};

use super::model;

/// Most undo steps kept; older ones are dropped.
const LIMIT: usize = 100;

/// One reversible change.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// Short description for the undo and redo buttons.
    pub(super) label: String,
    forward: Edit,
    inverse: Edit,
    /// IDs of the subtree that the creating direction produced last (pre-order), so that the
    /// next execution can map them to the fresh IDs.
    incarnation: Vec<Uuid>,
}

impl Entry {
    /// Whether applying the change creates nodes with fresh IDs.
    pub(super) fn creates(&self) -> bool {
        matches!(self.forward, Edit::Insert(..) | Edit::Duplicate(..))
    }
}

/// Which stack an in-flight edit belongs to.
#[derive(Clone, Debug)]
pub(crate) enum Step {
    /// A new user change; becomes the top undo entry on success.
    New(Box<Entry>),
    /// The top undo entry is being reverted.
    Undo,
    /// The top redo entry is being applied again.
    Redo,
}

/// Undo and redo stacks for the loaded definition.
#[derive(Default)]
pub(super) struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}

impl History {
    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(super) fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|entry| entry.label.as_str())
    }

    pub(super) fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|entry| entry.label.as_str())
    }

    /// Whether undoing the newest change re-creates nodes (it reverts a delete).
    pub(super) fn undo_creates(&self) -> bool {
        self.undo
            .last()
            .is_some_and(|entry| matches!(entry.inverse, Edit::Insert(..)))
    }

    /// Whether redoing the newest reverted change creates nodes.
    pub(super) fn redo_creates(&self) -> bool {
        self.redo.last().is_some_and(Entry::creates)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.undo.is_empty() && self.redo.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// The edit that reverts the newest change.
    pub(super) fn undo_edit(&self) -> Option<Edit> {
        self.undo.last().map(|entry| entry.inverse.clone())
    }

    /// The edit that repeats the newest reverted change.
    pub(super) fn redo_edit(&self) -> Option<Edit> {
        self.redo.last().map(|entry| entry.forward.clone())
    }

    /// Record a confirmed edit. `result` is the ID the daemon returned and `tree` the root of the
    /// definition after the edit.
    ///
    /// Returns `false` when the stored IDs could not be matched with the new tree; the history
    /// is then cleared because it no longer describes the definition.
    pub(super) fn commit(&mut self, step: Step, result: Uuid, tree: &Node) -> bool {
        match step {
            Step::New(mut entry) => {
                if entry.creates() {
                    entry.inverse = Edit::Remove(result);
                    entry.incarnation = tree.find(result).map_or_default(model::preorder);
                }
                self.undo.push(*entry);
                if self.undo.len() > LIMIT {
                    self.undo.remove(0);
                }
                self.redo.clear();
                true
            }
            Step::Undo => {
                let Some(mut entry) = self.undo.pop() else {
                    return true;
                };
                let creates = matches!(entry.inverse, Edit::Insert(..));
                let map = if creates {
                    reincarnate(&mut entry, result, tree)
                } else {
                    Some(HashMap::new())
                };
                self.redo.push(entry);
                self.finish(map)
            }
            Step::Redo => {
                let Some(mut entry) = self.redo.pop() else {
                    return true;
                };
                let creates = matches!(entry.forward, Edit::Insert(..) | Edit::Duplicate(..));
                let map = if creates {
                    reincarnate(&mut entry, result, tree)
                } else {
                    Some(HashMap::new())
                };
                self.undo.push(entry);
                self.finish(map)
            }
        }
    }

    fn finish(&mut self, map: Option<HashMap<Uuid, Uuid>>) -> bool {
        let Some(map) = map else {
            self.clear();
            return false;
        };
        if map.is_empty() {
            return true;
        }
        for entry in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            remap_edit(&mut entry.forward, &map);
            remap_edit(&mut entry.inverse, &map);
            for id in &mut entry.incarnation {
                if let Some(new) = map.get(id) {
                    *id = *new;
                }
            }
        }
        true
    }
}

/// Map the entry's previous subtree IDs to the subtree the daemon just created.
fn reincarnate(entry: &mut Entry, result: Uuid, tree: &Node) -> Option<HashMap<Uuid, Uuid>> {
    let created = model::preorder(tree.find(result)?);
    if created.len() != entry.incarnation.len() {
        return None;
    }
    let map = entry
        .incarnation
        .iter()
        .copied()
        .zip(created.iter().copied())
        .collect();
    entry.incarnation = created;
    Some(map)
}

fn remap_edit(edit: &mut Edit, map: &HashMap<Uuid, Uuid>) {
    let swap = |id: &mut Uuid| {
        if let Some(new) = map.get(id) {
            *id = *new;
        }
    };
    match edit {
        Edit::Patch(id, _) | Edit::Remove(id) => swap(id),
        Edit::Replace(id, node) => {
            swap(id);
            remap_node(node, map);
        }
        Edit::Insert(destination, _) => swap(&mut destination.parent),
        Edit::Move(id, destination) | Edit::Duplicate(id, destination) => {
            swap(id);
            swap(&mut destination.parent);
        }
    }
}

fn remap_node(node: &mut Node, map: &HashMap<Uuid, Uuid>) {
    if let Some(new) = map.get(&node.id) {
        node.id = *new;
    }
    for child in node
        .items
        .iter_mut()
        .chain(&mut node.conditions)
        .chain(&mut node.triggers)
    {
        remap_node(child, map);
    }
}

/// Build the entry for a new change against the reviewed tree, or `None` when the edit does not
/// apply to it (unknown node, fixed area).
pub(super) fn entry(root: &Node, edit: Edit, label: String) -> Option<Entry> {
    let (inverse, incarnation) = match &edit {
        Edit::Patch(id, patch) => (
            Edit::Patch(*id, invert_patch(root.find(*id)?, patch)),
            Vec::new(),
        ),
        Edit::Replace(id, _) => (Edit::Replace(*id, root.find(*id)?.clone()), Vec::new()),
        // Replaced with `Remove(new ID)` once the daemon has assigned the ID.
        Edit::Insert(..) | Edit::Duplicate(..) => (Edit::Remove(Uuid::nil()), Vec::new()),
        Edit::Move(id, _) => {
            let location = model::movable(root, *id)?;
            (Edit::Move(*id, location.destination()), Vec::new())
        }
        Edit::Remove(id) => {
            let location = model::movable(root, *id)?;
            let node = root.find(*id)?;
            (
                Edit::Insert(location.destination(), node.clone()),
                model::preorder(node),
            )
        }
    };
    Some(Entry {
        label,
        forward: edit,
        inverse,
        incarnation,
    })
}

/// The patch that restores `node` after `patch` was applied to it.
pub(super) fn invert_patch(node: &Node, patch: &NodePatch) -> NodePatch {
    NodePatch {
        enabled: patch.enabled.map(|_| node.enabled),
        attempts: patch.attempts.map(|_| node.attempts),
        error_behavior: patch.error_behavior.map(|_| node.error_behavior),
        params: patch.params.as_ref().map(|params| {
            let before = Value::Object(node.params.clone());
            let mut after = before.clone();
            merge(&mut after, &Value::Object(params.clone()));
            match crate::settings_panel::patch::difference(&after, &before) {
                Some(Value::Object(inverse)) => inverse,
                _ => Map::new(),
            }
        }),
    }
}

/// RFC 7396 merge, as the daemon applies parameter patches.
pub(super) fn merge(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Value::Object(object) = target {
        for (key, value) in patch {
            if value.is_null() {
                object.remove(key);
            } else {
                merge(object.entry(key.clone()).or_insert(Value::Null), value);
            }
        }
    }
}

/// Apply an edit to a local copy, for tests and for checking an edit before it is sent.
#[cfg(test)]
pub(super) fn apply_local(root: &mut Node, edit: &Edit) -> Option<Uuid> {
    let mut doc = ferrosky_sequencer::SequenceDoc::new(root.clone());
    let id = ferrosky_sequencer::editor::apply_unrevisioned(&mut doc, edit.clone()).ok()?;
    *root = doc.root;
    Some(id)
}

/// A destination that keeps the same parent and list but appends.
#[cfg(test)]
pub(super) fn append(parent: Uuid) -> ferrosky_sequencer::editor::Destination {
    ferrosky_sequencer::editor::Destination {
        parent,
        list: ferrosky_sequencer::editor::ChildList::Items,
        index: None,
    }
}
