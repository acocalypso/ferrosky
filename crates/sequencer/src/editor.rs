// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Conditional edits on a loaded sequence definition.

use crate::{DocumentError, ErrorBehavior, Node, SequenceDoc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

/// Child collection addressed by an insert or move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ChildList {
    /// Ordered executable items.
    #[default]
    Items,
    /// Container conditions.
    Conditions,
    /// Container triggers.
    Triggers,
}

/// Location of a new child in the resulting document.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    /// ID of the new parent.
    pub parent: Uuid,
    /// Which child collection in the parent to modify.
    #[serde(default)]
    pub list: ChildList,
    /// Zero-based index after removal of a moved item. Omit to append.
    pub index: Option<usize>,
}

/// Editable metadata of an existing node. A patch never changes IDs or child lists.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct NodePatch {
    /// Enable or disable this definition.
    pub enabled: Option<bool>,
    /// Total attempts.
    pub attempts: Option<u16>,
    /// Action after the final failed attempt.
    pub error_behavior: Option<ErrorBehavior>,
    /// JSON Merge Patch for the registry-defined parameters.
    pub params: Option<Map<String, Value>>,
}

/// One atomic edit of a sequence definition.
#[derive(Clone, Debug)]
pub enum Edit {
    /// Patch the settings of an existing node.
    Patch(Uuid, NodePatch),
    /// Replace a definition and its descendants in place.
    ///
    /// The node keeps the addressed ID and its position. Descendants keep the IDs they are sent
    /// with, so that unchanged steps stay the same nodes.
    Replace(Uuid, Node),
    /// Insert a definition with a fresh stable ID.
    Insert(Destination, Node),
    /// Relocate a definition, keeping its ID and descendants.
    Move(Uuid, Destination),
    /// Clone a definition and assign all its descendants fresh IDs.
    Duplicate(Uuid, Destination),
    /// Remove an item and descendants from the definition.
    Remove(Uuid),
}

/// Rejected edit. The original definition is intact.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// Definition was modified since the requested revision.
    #[error("the sequence definition was modified")]
    Stale,
    /// No item has this ID.
    #[error("unknown sequence node {0}")]
    Unknown(Uuid),
    /// The root cannot be moved, replaced or removed.
    #[error("the sequence root cannot be moved, replaced or removed")]
    Root,
    /// A parent cannot become its own descendant.
    #[error("cannot move a sequence node below itself")]
    Cycle,
    /// Position does not exist in the requested list.
    #[error("destination index {0} is outside the child list")]
    Index(usize),
    /// Result would not be a valid native sequence.
    #[error(transparent)]
    Document(#[from] DocumentError),
}

/// Apply an edit only if the optional revision is still current.
///
/// The returned ID is the affected item, including the fresh ID for a duplicate.
///
/// # Errors
/// The requested revision, item, destination or resulting definition is invalid.
pub fn apply(
    doc: &mut SequenceDoc,
    expected: Option<&str>,
    edit: Edit,
) -> Result<(Uuid, String), EditError> {
    if let Some(expected) = expected
        && expected != doc.revision()?
    {
        return Err(EditError::Stale);
    }
    let mut candidate = doc.clone();
    let id = apply_unrevisioned(&mut candidate, edit)?;
    let revision = candidate.revision()?;
    *doc = candidate;
    Ok((id, revision))
}

/// Apply an edit to a candidate copy and check the native document contract.
///
/// The caller owns revision checks and must discard the candidate on error, because a
/// rejected edit can leave it partly changed.
///
/// # Errors
/// The item or destination is invalid, or the result is not a valid native sequence.
pub fn apply_unrevisioned(candidate: &mut SequenceDoc, edit: Edit) -> Result<Uuid, EditError> {
    let id = execute(&mut candidate.root, edit)?;
    candidate.validate()?;
    Ok(id)
}

fn execute(root: &mut Node, edit: Edit) -> Result<Uuid, EditError> {
    match edit {
        Edit::Patch(id, patch) => {
            let node = root.find_mut(id).ok_or(EditError::Unknown(id))?;
            if let Some(enabled) = patch.enabled {
                node.enabled = enabled;
            }
            if let Some(attempts) = patch.attempts {
                node.attempts = attempts;
            }
            if let Some(behavior) = patch.error_behavior {
                node.error_behavior = behavior;
            }
            if let Some(params) = patch.params {
                merge_params(&mut node.params, params);
            }
            Ok(id)
        }
        Edit::Replace(id, mut node) => {
            if root.id == id {
                return Err(EditError::Root);
            }
            node.id = id;
            *root.find_mut(id).ok_or(EditError::Unknown(id))? = node;
            Ok(id)
        }
        Edit::Insert(destination, mut node) => {
            assign_ids(&mut node);
            insert(root, destination, node)
        }
        Edit::Move(id, destination) => {
            if root
                .find(id)
                .is_some_and(|node| node.find(destination.parent).is_some())
            {
                return Err(EditError::Cycle);
            }
            let node = remove(root, id)?;
            insert(root, destination, node)
        }
        Edit::Duplicate(id, destination) => {
            let mut clone = root.find(id).ok_or(EditError::Unknown(id))?.clone();
            assign_ids(&mut clone);
            insert(root, destination, clone)
        }
        Edit::Remove(id) => remove(root, id).map(|node| node.id),
    }
}

fn assign_ids(node: &mut Node) {
    node.id = Uuid::now_v7();
    node.children_mut().for_each(assign_ids);
}

fn insert(root: &mut Node, destination: Destination, node: Node) -> Result<Uuid, EditError> {
    let parent = root
        .find_mut(destination.parent)
        .ok_or(EditError::Unknown(destination.parent))?;
    let children = match destination.list {
        ChildList::Items => &mut parent.items,
        ChildList::Conditions => &mut parent.conditions,
        ChildList::Triggers => &mut parent.triggers,
    };
    let position = destination.index.unwrap_or(children.len());
    if position > children.len() {
        return Err(EditError::Index(position));
    }
    let id = node.id;
    children.insert(position, node);
    Ok(id)
}

fn remove(root: &mut Node, id: Uuid) -> Result<Node, EditError> {
    if root.id == id {
        return Err(EditError::Root);
    }
    remove_descendant(root, id).ok_or(EditError::Unknown(id))
}

fn remove_descendant(node: &mut Node, id: Uuid) -> Option<Node> {
    for list in [&mut node.items, &mut node.conditions, &mut node.triggers] {
        if let Some(index) = list.iter().position(|child| child.id == id) {
            return Some(list.remove(index));
        }
        if let Some(child) = list
            .iter_mut()
            .find_map(|child| remove_descendant(child, id))
        {
            return Some(child);
        }
    }
    None
}

fn merge_params(params: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (key, value) in patch {
        match value {
            Value::Null => {
                params.remove(&key);
            }
            Value::Object(object) => {
                let mut target = params
                    .remove(&key)
                    .and_then(|value| match value {
                        Value::Object(target) => Some(target),
                        _ => None,
                    })
                    .unwrap_or_default();
                merge_params(&mut target, object);
                params.insert(key, Value::Object(target));
            }
            value => {
                params.insert(key, value);
            }
        }
    }
}
