// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pure tree logic of the sequence editor: flattening for display, locating nodes, and the
//! destinations of move, insert and drop operations. Nothing here touches the network or egui.

use std::collections::{HashMap, HashSet};

use crate::ui_preferences::Language;
use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    Node, SequenceDoc,
    editor::{ChildList, Destination},
    registry::{ItemCategory, ItemType},
};
use serde_json::{Map, Value};

/// Kinds that form the fixed frame of a sequence. They cannot be moved, duplicated or deleted
/// and are not offered in the palette.
pub(super) const STRUCTURAL: [&str; 4] = [
    "container.root",
    "container.startArea",
    "container.targetArea",
    "container.endArea",
];

/// Kind of a target container created by "Add target".
pub(super) const TARGET_KIND: &str = "container.deepSkyObject";

/// Whether `kind` is part of the fixed sequence frame.
pub(super) fn structural(kind: &str) -> bool {
    STRUCTURAL.contains(&kind)
}

/// Where a node sits in its parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Location {
    pub(super) parent: Uuid,
    pub(super) list: ChildList,
    pub(super) index: usize,
    /// Number of siblings in the same list, including the node.
    pub(super) len: usize,
}

impl Location {
    pub(super) fn destination(self) -> Destination {
        Destination {
            parent: self.parent,
            list: self.list,
            index: Some(self.index),
        }
    }
}

/// Location of `id` below `root`, or `None` for the root and unknown IDs.
pub(super) fn locate(root: &Node, id: Uuid) -> Option<Location> {
    for (list, children) in lists(root) {
        if let Some(index) = children.iter().position(|child| child.id == id) {
            return Some(Location {
                parent: root.id,
                list,
                index,
                len: children.len(),
            });
        }
        if let Some(found) = children.iter().find_map(|child| locate(child, id)) {
            return Some(found);
        }
    }
    None
}

/// The three child lists of a node in display order: conditions, triggers, then items.
pub(super) fn lists(node: &Node) -> [(ChildList, &Vec<Node>); 3] {
    [
        (ChildList::Conditions, &node.conditions),
        (ChildList::Triggers, &node.triggers),
        (ChildList::Items, &node.items),
    ]
}

/// IDs of `id` and its ancestors, from the node up to (and including) the root.
pub(super) fn ancestry(root: &Node, id: Uuid) -> Vec<Uuid> {
    fn walk(node: &Node, id: Uuid, path: &mut Vec<Uuid>) -> bool {
        path.push(node.id);
        if node.id == id {
            return true;
        }
        for (_, children) in lists(node) {
            for child in children {
                if walk(child, id, path) {
                    return true;
                }
            }
        }
        path.pop();
        false
    }
    let mut path = Vec::new();
    walk(root, id, &mut path);
    path.reverse();
    path
}

/// IDs of a subtree in the editor's creation order (node, items, conditions, triggers), which is
/// the order in which the daemon assigns fresh IDs on insert and duplicate.
pub(super) fn preorder(node: &Node) -> Vec<Uuid> {
    fn walk(node: &Node, out: &mut Vec<Uuid>) {
        out.push(node.id);
        for child in node
            .items
            .iter()
            .chain(&node.conditions)
            .chain(&node.triggers)
        {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(node, &mut out);
    out
}

/// How a registry item behaves in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Container,
    Instruction,
    Condition,
    Trigger,
}

impl Role {
    /// Role of a node from its registry entry, with a fallback from the kind prefix for types
    /// the daemon does not know.
    pub(super) fn of(kind: &str, types: &HashMap<String, ItemType>) -> Self {
        match types.get(kind) {
            Some(item) if item.traits.container => Self::Container,
            Some(item) => match item.category {
                ItemCategory::Container => Self::Container,
                ItemCategory::Instruction => Self::Instruction,
                ItemCategory::Condition => Self::Condition,
                ItemCategory::Trigger => Self::Trigger,
            },
            None if kind.starts_with("container.") => Self::Container,
            None if kind.starts_with("condition.") => Self::Condition,
            None if kind.starts_with("trigger.") => Self::Trigger,
            None => Self::Instruction,
        }
    }

    /// Whether a node of this role can be a child of `parent`: containers take everything, a
    /// trigger with stages takes containers.
    fn fits_into(self, parent: &str, types: &HashMap<String, ItemType>) -> bool {
        Self::of(parent, types) == Self::Container
            || (self == Self::Container && staged(parent, types))
    }

    /// Child list in which a node of this role lives.
    pub(super) fn list(self) -> ChildList {
        match self {
            Self::Container | Self::Instruction => ChildList::Items,
            Self::Condition => ChildList::Conditions,
            Self::Trigger => ChildList::Triggers,
        }
    }
}

/// Whether the kind is a trigger that runs containers of the user.
fn staged(kind: &str, types: &HashMap<String, ItemType>) -> bool {
    types
        .get(kind)
        .is_some_and(|item| item.traits.stages != ferrosky_sequencer::registry::Stages::None)
}

/// Role of a node of the tree. The type of a missing plugin is unknown, but its place tells.
pub(super) fn role_in_place(
    root: &Node,
    id: Uuid,
    types: &HashMap<String, ItemType>,
) -> Option<Role> {
    let kind = &root.find(id)?.kind;
    let role = Role::of(kind, types);
    if types.contains_key(kind) {
        return Some(role);
    }
    Some(match locate(root, id).map(|location| location.list) {
        Some(ChildList::Conditions) => Role::Condition,
        Some(ChildList::Triggers) => Role::Trigger,
        Some(ChildList::Items) | None => role,
    })
}

/// One visible line of the tree.
#[derive(Clone, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent display facts of one row"
)]
pub(super) struct Row {
    pub(super) id: Uuid,
    pub(super) depth: usize,
    /// Bit d is set if another visible sibling follows at depth d.
    pub(super) guides: u32,
    pub(super) role: Role,
    /// A trigger that takes containers as its stages.
    pub(super) staged: bool,
    pub(super) kind: String,
    pub(super) name: String,
    /// The kind's display name when the row shows a user-given name instead.
    pub(super) kind_name: Option<String>,
    pub(super) enabled: bool,
    /// Enabled and every ancestor is enabled.
    pub(super) effective: bool,
    pub(super) structural: bool,
    pub(super) has_children: bool,
    pub(super) collapsed: bool,
    /// Short parameter summary, such as "300 s" or "M 42".
    pub(super) summary: String,
    /// Why the daemon cannot run this item, if it cannot.
    pub(super) unavailable: Option<String>,
}

/// Display name of a node: its `name` parameter, else the registry display name, else the kind.
pub(super) fn display_name(
    node: &Node,
    types: &HashMap<String, ItemType>,
    language: Language,
) -> String {
    node.params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| kind_name(&node.kind, types, language), str::to_owned)
}

/// Registry display name of a kind, or the kind itself.
pub(super) fn kind_name(
    kind: &str,
    types: &HashMap<String, ItemType>,
    language: Language,
) -> String {
    types.get(kind).map_or_else(
        || kind.to_owned(),
        |item| super::labels::item(item, language).to_owned(),
    )
}

/// A short, language-neutral summary of the most telling parameters.
pub(super) fn summary(node: &Node) -> String {
    let value = |key: &str| -> Option<String> {
        let value = node.params.get(key)?;
        if let Some(expr) = value.get("expr").and_then(serde_json::Value::as_str) {
            return Some(format!("= {expr}"));
        }
        if let Some(number) = value.as_f64() {
            return Some(format_number(number));
        }
        value.as_str().map(str::to_owned)
    };
    let mut parts = Vec::new();
    if let Some(exposure) = value("exposureS") {
        parts.push(format!("{exposure} s"));
    }
    if let Some(count) = value("count") {
        parts.push(format!("x{count}"));
    }
    if let Some(filter) = value("filter") {
        parts.push(filter);
    }
    if let Some(duration) = value("durationS") {
        parts.push(format!("{duration} s"));
    }
    if let Some(time) = value("time") {
        parts.push(time);
    }
    if let Some(expression) = value("expression") {
        parts.push(expression);
    }
    if let Some(target) = node.params.get("target")
        && let (Some(ra), Some(dec)) = (
            target.get("raDeg").and_then(serde_json::Value::as_f64),
            target.get("decDeg").and_then(serde_json::Value::as_f64),
        )
    {
        parts.push(format!("{} {}", format_ra(ra), format_dec(dec)));
    }
    parts.join("  ")
}

fn format_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e12 {
        format!("{number:.0}")
    } else {
        format!("{number}")
    }
}

/// Flatten the visible part of the tree. The root is not a row; it is the document title.
pub(super) fn rows(
    doc: &SequenceDoc,
    types: &HashMap<String, ItemType>,
    collapsed: &HashSet<Uuid>,
    language: Language,
) -> Vec<Row> {
    fn walk(
        node: &Node,
        depth: usize,
        parent_effective: bool,
        types: &HashMap<String, ItemType>,
        collapsed: &HashSet<Uuid>,
        language: Language,
        out: &mut Vec<Row>,
    ) {
        let effective = parent_effective && node.enabled;
        let has_children = lists(node).iter().any(|(_, children)| !children.is_empty());
        let is_collapsed = has_children && collapsed.contains(&node.id);
        let name = display_name(node, types, language);
        let known = kind_name(&node.kind, types, language);
        let unavailable = match types.get(&node.kind) {
            Some(item) => match &item.availability {
                ferrosky_sequencer::registry::Availability::Available => None,
                ferrosky_sequencer::registry::Availability::Unavailable { reason } => {
                    Some(reason.clone())
                }
            },
            None if types.is_empty() => None,
            None if node.kind.starts_with("plugin.") => {
                ferrosky_sequencer::registry::plugin_kind(&node.kind)
                    .map(|(plugin, _)| format!("Plugin `{plugin}` is not installed."))
            }
            None => Some("This item type is unknown to the daemon.".to_owned()),
        };
        out.push(Row {
            id: node.id,
            depth,
            guides: 0,
            role: Role::of(&node.kind, types),
            staged: staged(&node.kind, types),
            kind: node.kind.clone(),
            kind_name: (name != known).then_some(known),
            name,
            enabled: node.enabled,
            effective,
            structural: structural(&node.kind),
            has_children,
            collapsed: is_collapsed,
            summary: summary(node),
            unavailable,
        });
        if !is_collapsed {
            for (_, children) in lists(node) {
                for child in children {
                    walk(child, depth + 1, effective, types, collapsed, language, out);
                }
            }
        }
    }
    let root = &doc.root;
    let mut out = Vec::new();
    for (_, children) in lists(root) {
        for child in children {
            walk(child, 0, root.enabled, types, collapsed, language, &mut out);
        }
    }
    // Resolve continuation lines once per rebuild so a virtual viewport
    // can start in the middle of any branch without scanning its siblings.
    let mut following = 0_u32;
    for row in out.iter_mut().rev() {
        let bit = 1_u32 << row.depth.min(30);
        following &= bit * 2 - 1;
        row.guides = following;
        following |= bit;
    }
    out
}

/// Destination one place earlier among the same siblings.
pub(super) fn move_up(root: &Node, id: Uuid) -> Option<Destination> {
    let location = movable(root, id)?;
    (location.index > 0).then(|| Destination {
        index: Some(location.index - 1),
        ..location.destination()
    })
}

/// Destination one place later among the same siblings.
pub(super) fn move_down(root: &Node, id: Uuid) -> Option<Destination> {
    let location = movable(root, id)?;
    (location.index + 1 < location.len).then(|| Destination {
        index: Some(location.index + 1),
        ..location.destination()
    })
}

/// Destination at the end of the previous sibling container ("indent").
pub(super) fn move_into(
    root: &Node,
    id: Uuid,
    types: &HashMap<String, ItemType>,
) -> Option<Destination> {
    let location = movable(root, id)?;
    if location.list != ChildList::Items || location.index == 0 {
        return None;
    }
    let parent = root.find(location.parent)?;
    let previous = parent.items.get(location.index - 1)?;
    (Role::of(&previous.kind, types) == Role::Container).then_some(Destination {
        parent: previous.id,
        list: ChildList::Items,
        index: None,
    })
}

/// Destination right after the parent container ("outdent"). Items never leave the areas.
pub(super) fn move_out(root: &Node, id: Uuid) -> Option<Destination> {
    let location = movable(root, id)?;
    let parent = root.find(location.parent)?;
    if structural(&parent.kind) {
        return None;
    }
    let outer = locate(root, parent.id)?;
    if outer.list != ChildList::Items || location.list != ChildList::Items {
        return None;
    }
    Some(Destination {
        parent: outer.parent,
        list: ChildList::Items,
        index: Some(outer.index + 1),
    })
}

/// Location of a node the editor may move, delete or duplicate.
pub(super) fn movable(root: &Node, id: Uuid) -> Option<Location> {
    let node = root.find(id)?;
    if structural(&node.kind) {
        return None;
    }
    locate(root, id)
}

/// Where a new item of `role` goes, given the current selection.
///
/// A selected container receives it at the end of the matching list. A selected leaf gets it
/// right after itself (or, for conditions and triggers, in its container). Without a selection,
/// items go to the target area and conditions and triggers to the root.
pub(super) fn insertion(
    root: &Node,
    selection: Option<Uuid>,
    role: Role,
    types: &HashMap<String, ItemType>,
) -> Option<Destination> {
    let list = role.list();
    let fallback = || {
        let parent = if list == ChildList::Items {
            root.items
                .iter()
                .find(|area| area.kind == "container.targetArea")
                .map_or(root.id, |area| area.id)
        } else {
            root.id
        };
        Destination {
            parent,
            list,
            index: None,
        }
    };
    let Some(selected) = selection.and_then(|id| root.find(id)) else {
        return Some(fallback());
    };
    if role.fits_into(&selected.kind, types) {
        return Some(Destination {
            parent: selected.id,
            list,
            index: None,
        });
    }
    let location = locate(root, selected.id)?;
    if location.list == list {
        return Some(Destination {
            index: Some(location.index + 1),
            ..location.destination()
        });
    }
    Some(Destination {
        parent: location.parent,
        list,
        index: None,
    })
}

/// Part of a row the pointer is over while dragging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DropZone {
    Before,
    Into,
    After,
}

/// Destination of a drop of a node with `role` on the row of `target`.
///
/// `moving` is the dragged node when it already exists, so that a drop on itself or inside its
/// own subtree is refused.
pub(super) fn drop_destination(
    root: &Node,
    target: Uuid,
    zone: DropZone,
    role: Role,
    moving: Option<Uuid>,
    types: &HashMap<String, ItemType>,
) -> Option<Destination> {
    if let Some(moving) = moving
        && (moving == target || ancestry(root, target).contains(&moving))
    {
        return None;
    }
    let node = root.find(target)?;
    let list = role.list();
    let into = || Destination {
        parent: target,
        list,
        index: if list == ChildList::Items {
            None
        } else {
            Some(0)
        },
    };
    let fits = role.fits_into(&node.kind, types);
    // The middle of a trigger with stages takes containers; anything else goes next to it.
    let zone = if zone == DropZone::Into && !fits && staged(&node.kind, types) {
        DropZone::After
    } else {
        zone
    };
    if zone == DropZone::Into || structural(&node.kind) {
        return fits.then(into);
    }
    let location = locate(root, target)?;
    if location.list != list {
        // A condition dropped next to an instruction lands in the same container.
        return Some(Destination {
            parent: location.parent,
            list,
            index: None,
        });
    }
    let mut index = location.index + usize::from(zone == DropZone::After);
    // The daemon counts the index after removing the moved node from its old place.
    if let Some(moving) = moving
        && let Some(from) = locate(root, moving)
        && from.parent == location.parent
        && from.list == location.list
        && from.index < index
    {
        index -= 1;
    }
    Some(Destination {
        parent: location.parent,
        list,
        index: Some(index),
    })
}

/// Parse a right ascension given as decimal hours, `HH MM SS.s`, `HH:MM:SS` or `5h35m17s`, or
/// in degrees with a trailing `d` or `°`. Returns degrees in `[0, 360)`.
pub(super) fn parse_ra(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if let Some(degrees) = trimmed
        .strip_suffix('°')
        .or_else(|| trimmed.strip_suffix('d'))
    {
        let value: f64 = degrees.trim().parse().ok()?;
        return (0.0..360.0).contains(&value).then_some(value);
    }
    let hours = sexagesimal(trimmed, &['h', 'm', 's'])?;
    let degrees = hours * 15.0;
    (0.0..360.0).contains(&degrees).then_some(degrees)
}

/// Parse a declination given as decimal degrees, `+DD MM SS`, `-DD:MM:SS` or `-5d23m28s`.
pub(super) fn parse_dec(text: &str) -> Option<f64> {
    let value = sexagesimal(text.trim(), &['d', '°', '\'', '"', 'm', 's'])?;
    (-90.0..=90.0).contains(&value).then_some(value)
}

fn sexagesimal(text: &str, separators: &[char]) -> Option<f64> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let parts: Vec<f64> = body
        .split(|c: char| c.is_whitespace() || c == ':' || separators.contains(&c))
        .filter(|part| !part.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|part| !part.is_finite()) {
        return None;
    }
    if parts.iter().skip(1).any(|part| !(0.0..60.0).contains(part)) {
        return None;
    }
    let value = parts
        .iter()
        .zip([1.0, 60.0, 3600.0])
        .map(|(part, scale)| part.abs() / scale)
        .sum::<f64>();
    Some(if negative { -value } else { value })
}

/// Right ascension in degrees as `05h 35m 17s`.
pub(crate) fn format_ra(degrees: f64) -> String {
    // Round before splitting so 59.999 seconds carries into the next minute.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = (degrees.rem_euclid(360.0) * 24_000.0).round() as u32 % 8_640_000;
    format!(
        "{:02}h {:02}m {:02}.{:02}s",
        total / 360_000,
        total / 6000 % 60,
        total / 100 % 60,
        total % 100
    )
}

/// Declination in signed degrees, minutes and seconds.
pub(crate) fn format_dec(degrees: f64) -> String {
    let sign = if degrees < 0.0 { '-' } else { '+' };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = (degrees.abs().min(90.0) * 360_000.0).round() as u32;
    format!(
        "{sign}{:02}° {:02}' {:02}.{:02}\"",
        total / 360_000,
        total / 6000 % 60,
        total / 100 % 60,
        total % 100
    )
}

/// A new, empty sequence with the three fixed areas.
pub(super) fn empty_document() -> SequenceDoc {
    let mut root = Node::new("container.root");
    for area in [
        "container.startArea",
        "container.targetArea",
        "container.endArea",
    ] {
        root.items.push(Node::new(area));
    }
    SequenceDoc::new(root)
}

/// Where the sky position angle of a target block lives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RotationSlot {
    /// A step already rotates the camera to this angle (unknown for an expression).
    Step(Option<f64>),
    /// A plain centering step, which can also rotate.
    Center,
    /// No step can take an angle.
    Missing,
}

/// Steps in the target block itself, without those of nested target blocks.
fn visit_steps<'a>(node: &'a Node, visit: &mut impl FnMut(&'a Node)) {
    for item in node.items.iter().filter(|item| item.kind != TARGET_KIND) {
        visit(item);
        visit_steps(item, visit);
    }
}

fn visit_steps_mut(node: &mut Node, visit: &mut impl FnMut(&mut Node)) {
    for item in node
        .items
        .iter_mut()
        .filter(|item| item.kind != TARGET_KIND)
    {
        visit(item);
        visit_steps_mut(item, visit);
    }
}

fn rotates(node: &Node) -> bool {
    matches!(
        node.kind.as_str(),
        "plateSolve.centerAndRotate" | "plateSolve.solveAndRotate"
    )
}

/// Find the step that holds the rotation of a target block.
pub(super) fn rotation_slot(block: &Node) -> RotationSlot {
    let mut slot = RotationSlot::Missing;
    visit_steps(block, &mut |step| {
        if rotates(step) && !matches!(slot, RotationSlot::Step(_)) {
            slot = RotationSlot::Step(step.params.get("positionAngleDeg").and_then(Value::as_f64));
        } else if step.kind == "plateSolve.center" && slot == RotationSlot::Missing {
            slot = RotationSlot::Center;
        }
    });
    slot
}

/// `block` pointed at another object: new name and coordinates, and the angle on the steps that
/// rotate. Every other setting, exposure, condition and node ID stays.
pub(super) fn retarget(block: &Node, params: &Map<String, Value>, rotation: Option<f64>) -> Node {
    let mut updated = block.clone();
    let before = block.params.get("target");
    let mut convert = rotation.is_some() && rotation_slot(block) == RotationSlot::Center;
    visit_steps_mut(&mut updated, &mut |step| {
        // A step with its own copy of the old position would still point there.
        if before.is_some() && step.params.get("target") == before {
            step.params.remove("target");
        }
        if convert && step.kind == "plateSolve.center" {
            "plateSolve.centerAndRotate".clone_into(&mut step.kind);
            convert = false;
        }
        if let Some(angle) = rotation
            && rotates(step)
        {
            step.params.insert("positionAngleDeg".into(), angle.into());
        }
    });
    updated.params.extend(
        params
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    updated
}
