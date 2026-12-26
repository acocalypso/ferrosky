// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Built-in sequence type catalogue and explicit registration for extensions.

mod inventory;
mod schemas;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, LazyLock},
};
use thiserror::Error;
use utoipa::ToSchema;

/// Solar event provider identifiers and their display names.
pub const SOLAR_TIME_PROVIDERS: [(&str, &str); 8] = [
    ("sunrise", "Sunrise"),
    ("sunset", "Sunset"),
    ("civilDawn", "Civil dawn"),
    ("civilDusk", "Civil dusk"),
    ("nauticalDawn", "Nautical dawn"),
    ("nauticalDusk", "Nautical dusk"),
    ("astronomicalDawn", "Astronomical dawn"),
    ("astronomicalDusk", "Astronomical dusk"),
];

/// Slot in a sequence tree where the registry item can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ItemCategory {
    /// Holds ordered child items, conditions and triggers.
    Container,
    /// Performs an action when visited.
    Instruction,
    /// Controls whether a container runs or continues.
    Condition,
    /// Runs an action when a watched event or criterion is met.
    Trigger,
}

/// Whether the sequence runner supports the registered type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Availability {
    /// Executable with the required devices and settings.
    Available,
    /// Recognized for editing and import, with execution support still missing.
    Unavailable {
        /// User-facing explanation of the missing capability.
        reason: String,
    },
}

/// How a trigger arranges its child containers around its own action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Stages {
    /// The trigger has no user-defined stages.
    #[default]
    None,
    /// Up to two containers. The first runs before the trigger's own action, the second only
    /// after the action reports that it actually happened.
    Around,
    /// Exactly one container and no own action. It runs when the single attached source
    /// trigger is due, or when the `expression` parameter is true in the configured `phase`.
    Custom,
}

/// Execution properties the generic engine reads instead of matching on kind strings.
///
/// Extensions describe their types with these properties when they register them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent descriptor flags of a serialized registry contract"
)]
pub struct ItemTraits {
    /// The item executes its `items` as a block.
    pub container: bool,
    /// Ask the host for another child after the current list is exhausted.
    #[serde(default)]
    pub dynamic_children: bool,
    /// Order among the triggers evaluated before an item. Lower values run first.
    pub trigger_rank: u8,
    /// Child-container layout of a trigger.
    pub stages: Stages,
    /// The trigger may be the source of a custom trigger.
    pub custom_source: bool,
    /// The trigger performs a meridian flip. Other pre-capture actions account for its window.
    pub meridian_flip: bool,
    /// A failure of this trigger ends acquisition and runs the end area. Other trigger
    /// failures are recorded on the trigger and the item continues.
    pub critical: bool,
    /// The item takes the enclosing deep-sky target's `target` coordinates when it has none.
    pub inherits_target: bool,
    /// The item takes the enclosing deep-sky target's name as `targetName` when it has none.
    pub inherits_target_name: bool,
    /// The item repeats `count` times, with the surrounding triggers around every repetition.
    #[serde(default)]
    pub repeats: bool,
}

/// Rank of triggers that do not declare an order.
pub const DEFAULT_TRIGGER_RANK: u8 = 100;

impl Default for ItemTraits {
    fn default() -> Self {
        Self {
            container: false,
            dynamic_children: false,
            trigger_rank: DEFAULT_TRIGGER_RANK,
            stages: Stages::None,
            custom_source: false,
            meridian_flip: false,
            critical: false,
            inherits_target: false,
            inherits_target_name: false,
            repeats: false,
        }
    }
}

/// User-facing metadata and parameter contract for a stable sequence type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemType {
    /// Stable, namespaced discriminator used in sequence documents.
    pub kind: String,
    /// Slot in the sequence tree.
    pub category: ItemCategory,
    /// Name shown in editors and validation messages.
    pub display_name: String,
    /// JSON Schema for the node's parameter object.
    pub params_schema: Value,
    /// Whether this build has sequence execution support.
    pub availability: Availability,
    /// Execution properties used by the engine.
    #[serde(default)]
    pub traits: ItemTraits,
    /// Palette group: the kind's namespace, such as `imaging` or `trigger`. Filled from the
    /// kind on registration when empty.
    #[serde(default)]
    pub group: String,
    /// Display name of the palette group. Filled on registration when empty.
    #[serde(default)]
    pub group_name: String,
    /// Top-level parameters that accept a `{"expr": "..."}` object instead of a literal,
    /// in schema order. Derived from `params_schema` on registration.
    #[serde(default)]
    pub expression_params: Vec<String>,
}

impl ItemType {
    /// Fill the derived palette metadata (`group`, `group_name`, `expression_params`).
    #[must_use]
    pub fn with_derived_metadata(mut self) -> Self {
        if self.group.is_empty() {
            self.group = self
                .kind
                .split_once('.')
                .map_or(self.kind.as_str(), |(group, _)| group)
                .to_owned();
        }
        if self.group_name.is_empty() {
            self.group_name = group_name(&self.group);
        }
        if self.expression_params.is_empty() {
            self.expression_params = expression_params(&self.params_schema);
        }
        self
    }
}

/// Split a kind `plugin.<id>.<name>` into the plugin id and the plugin's own name for it.
/// Plugin ids have no dots.
#[must_use]
pub fn plugin_kind(kind: &str) -> Option<(&str, &str)> {
    kind.strip_prefix("plugin.")?.split_once('.')
}

/// A structural problem a registry finds in a sequence tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LintIssue {
    /// Node the problem belongs to.
    pub node: uuid::Uuid,
    /// Parameter name, when the problem concerns one parameter.
    pub param: Option<String>,
    /// User-facing description.
    pub message: String,
}

/// A registration failure. Existing entries are preserved on error.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RegistryError {
    /// A registration already owns this discriminator.
    #[error("sequence type `{0}` is already registered")]
    DuplicateKind(String),
}

/// Explicit catalogue of sequence item types, ordered by case-sensitive kind.
#[derive(Clone, Debug)]
pub struct Registry {
    // Shared, so that a catalogue with extensions is a cheap copy.
    items: BTreeMap<String, Arc<ItemType>>,
}

impl Registry {
    /// Construct a registry without built-ins, for extensions or tests.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            items: BTreeMap::new(),
        }
    }

    /// Add a type without replacing an earlier registration.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::DuplicateKind`] when the kind is already registered.
    /// Derived palette metadata is filled in, see [`ItemType::with_derived_metadata`].
    pub fn register(&mut self, item: ItemType) -> Result<(), RegistryError> {
        let item = item.with_derived_metadata();
        match self.items.entry(item.kind.clone()) {
            Entry::Occupied(entry) => Err(RegistryError::DuplicateKind(entry.key().clone())),
            Entry::Vacant(entry) => {
                entry.insert(Arc::new(item));
                Ok(())
            }
        }
    }

    /// Find a type by its exact discriminator.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<&ItemType> {
        self.items.get(kind).map(Arc::as_ref)
    }

    /// List all registered types in stable kind order.
    pub fn list(&self) -> impl ExactSizeIterator<Item = &ItemType> {
        self.items.values().map(Arc::as_ref)
    }

    /// Execution properties of a kind. Unregistered kinds get the defaults of a plain item.
    #[must_use]
    pub fn traits(&self, kind: &str) -> ItemTraits {
        self.items
            .get(kind)
            .map_or_else(ItemTraits::default, |item| item.traits)
    }

    /// Check a tree against the catalogue without running it: unknown or unavailable kinds,
    /// items in the wrong list (for example an instruction among the triggers), unknown
    /// parameters of closed schemas and missing required parameters. Parameters that the
    /// runtime takes from the enclosing deep-sky target are not required. Devices, ranges
    /// and expressions are checked by the daemon's start validation.
    #[must_use]
    pub fn lint(&self, root: &crate::Node) -> Vec<LintIssue> {
        let mut issues = Vec::new();
        let mut pending = vec![(root, None)];
        while let Some((node, slot)) = pending.pop() {
            self.lint_node(node, slot, &mut issues);
            if let Some(item) = self.get(&node.kind)
                && item.traits.stages != Stages::None
            {
                // Staged triggers hold plain containers as their stages.
                pending.extend(node.items.iter().map(|child| (child, None)));
            } else {
                pending.extend(node.items.iter().map(|child| (child, Some(Slot::Item))));
            }
            pending.extend(
                node.conditions
                    .iter()
                    .map(|child| (child, Some(Slot::Condition))),
            );
            pending.extend(
                node.triggers
                    .iter()
                    .map(|child| (child, Some(Slot::Trigger))),
            );
        }
        issues.reverse();
        issues
    }

    fn lint_node(&self, node: &crate::Node, slot: Option<Slot>, issues: &mut Vec<LintIssue>) {
        let mut issue = |param: Option<&str>, message: String| {
            issues.push(LintIssue {
                node: node.id,
                param: param.map(str::to_owned),
                message,
            });
        };
        let Some(item) = self.get(&node.kind) else {
            let message = match plugin_kind(&node.kind) {
                Some((plugin, _)) => format!("plugin `{plugin}` is not installed"),
                None => format!("unknown item type `{}`", node.kind),
            };
            issue(None, message);
            return;
        };
        if let Availability::Unavailable { reason } = &item.availability {
            issue(None, format!("{} cannot run: {reason}", item.display_name));
        }
        let fits = match slot {
            None => true,
            Some(Slot::Item) => {
                matches!(
                    item.category,
                    ItemCategory::Container | ItemCategory::Instruction
                )
            }
            Some(Slot::Condition) => item.category == ItemCategory::Condition,
            Some(Slot::Trigger) => item.category == ItemCategory::Trigger,
        };
        if !fits {
            issue(
                None,
                format!("{} cannot be placed in this list", item.display_name),
            );
        }
        let schema = &item.params_schema;
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                for key in node
                    .params
                    .keys()
                    .filter(|key| !properties.contains_key(*key))
                {
                    issue(Some(key), format!("unknown parameter `{key}`"));
                }
            }
            let required = schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            for key in required {
                let inherited = (key == "target" && item.traits.inherits_target)
                    || (key == "targetName" && item.traits.inherits_target_name);
                if !inherited && !node.params.contains_key(key) {
                    issue(Some(key), format!("missing parameter `{key}`"));
                }
            }
        }
    }

    /// Shared copy of the built-in catalogue, built once per process.
    #[must_use]
    pub fn builtin() -> Arc<Self> {
        static BUILTIN: LazyLock<Arc<Registry>> = LazyLock::new(|| Arc::new(Registry::default()));
        Arc::clone(&BUILTIN)
    }
}

impl Default for Registry {
    fn default() -> Self {
        let tuples = inventory::entries()
            .map(|(category, (_, kind, name))| (category, kind, name))
            .chain([
                (
                    ItemCategory::Container,
                    "container.scheduler",
                    "Night scheduler",
                ),
                (
                    ItemCategory::Container,
                    "container.schedulerVisit",
                    "Scheduler visit",
                ),
                (
                    ItemCategory::Condition,
                    "condition.schedulerVisit",
                    "Visit still valid",
                ),
                (
                    ItemCategory::Instruction,
                    "polar.alignment",
                    "Three-point polar alignment",
                ),
                // Dual-rig coordination (M11): native, no N.I.N.A. counterpart.
                (
                    ItemCategory::Instruction,
                    "peer.waitForGroup",
                    "Wait for group",
                ),
                (
                    ItemCategory::Instruction,
                    "peer.signal",
                    "Send group signal",
                ),
                (
                    ItemCategory::Instruction,
                    "peer.waitForSignal",
                    "Wait for group signal",
                ),
            ]);
        Self {
            items: tuples
                .map(|(category, kind, name)| {
                    let item = ItemType {
                        kind: kind.to_owned(),
                        category,
                        display_name: name.to_owned(),
                        params_schema: schemas::parameters(kind),
                        availability: availability(kind),
                        traits: traits(category, kind),
                        group: if scheduler_kind(kind) {
                            "scheduler".into()
                        } else {
                            String::new()
                        },
                        group_name: String::new(),
                        expression_params: Vec::new(),
                    }
                    .with_derived_metadata();
                    (item.kind.clone(), Arc::new(item))
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Item,
    Condition,
    Trigger,
}

fn scheduler_kind(kind: &str) -> bool {
    matches!(
        kind,
        "container.scheduler" | "container.schedulerVisit" | "condition.schedulerVisit"
    )
}

fn group_name(group: &str) -> String {
    let name = match group {
        "autofocus" => "Autofocus",
        "camera" => "Camera",
        "condition" => "Conditions",
        "container" => "Containers",
        "scheduler" => "Scheduler",
        "dome" => "Dome",
        "equipment" => "Equipment",
        "filterWheel" => "Filter wheel",
        "flatDevice" => "Flat panel",
        "focuser" => "Focuser",
        "guider" => "Guiding",
        "imaging" => "Imaging",
        "mount" => "Mount",
        "peer" => "Group",
        "plateSolve" => "Plate solving",
        "polar" => "Polar alignment",
        "rotator" => "Rotator",
        "safety" => "Safety",
        "switch" => "Switch",
        "trigger" => "Triggers",
        "utility" => "Utility",
        "variable" => "Variables",
        other => other,
    };
    name.to_owned()
}

/// A property accepts an expression when one of its `oneOf`/`anyOf` alternatives (also
/// inside a nullable wrapper) is the `{expr}` object.
fn expression_params(schema: &Value) -> Vec<String> {
    fn accepts(schema: &Value) -> bool {
        ["oneOf", "anyOf"].into_iter().any(|keyword| {
            schema
                .get(keyword)
                .and_then(Value::as_array)
                .is_some_and(|variants| {
                    variants.iter().any(|variant| {
                        variant
                            .get("required")
                            .is_some_and(|required| *required == serde_json::json!(["expr"]))
                            || accepts(variant)
                    })
                })
        })
    }
    schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, property)| accepts(property))
        .map(|(name, _)| name.clone())
        .collect()
}

/// Resolve a built-in N.I.N.A. serialized type to its native Ferrosky discriminator.
///
/// The name must be fully qualified. An optional assembly name and version may follow it.
#[must_use]
pub fn nina_kind(serialized_type: &str) -> Option<&'static str> {
    let mut parts = serialized_type.split(',');
    let name = parts.next()?.trim().strip_prefix("NINA.Sequencer.")?;
    if parts
        .next()
        .is_some_and(|assembly| assembly.trim() != "NINA.Sequencer")
    {
        return None;
    }
    inventory::entries().find_map(|(_, (source, kind, _))| (source == name).then_some(kind))
}

fn availability(kind: &str) -> Availability {
    if available(kind) {
        Availability::Available
    } else {
        Availability::Unavailable {
            reason: "Sequence execution support for this type is pending.".to_owned(),
        }
    }
}

fn traits(category: ItemCategory, kind: &str) -> ItemTraits {
    let mut traits = ItemTraits {
        dynamic_children: category == ItemCategory::Container && scheduler_kind(kind),
        container: category == ItemCategory::Container || kind == "imaging.smartExposure",
        ..ItemTraits::default()
    };
    match kind {
        "trigger.triggerOnUnsafe" => {
            traits.trigger_rank = 0;
            traits.stages = Stages::Around;
            traits.custom_source = true;
            traits.critical = true;
        }
        "trigger.reconnect" => traits.trigger_rank = 10,
        "trigger.meridianFlip" | "trigger.programmableMeridianFlip" => {
            traits.trigger_rank = 20;
            traits.custom_source = true;
            traits.meridian_flip = true;
            traits.critical = true;
            // Recentering after the flip uses the enclosing deep-sky target.
            traits.inherits_target = true;
            if kind == "trigger.programmableMeridianFlip" {
                traits.stages = Stages::Around;
            }
        }
        "trigger.customTrigger" => traits.stages = Stages::Custom,
        "trigger.restoreGuiding"
        | "trigger.autofocusAfterExposures"
        | "trigger.autofocusAfterFilterChange"
        | "trigger.autofocusAfterHfrIncrease"
        | "trigger.autofocusAfterTime"
        | "trigger.autofocusAfterTemperatureChange" => traits.custom_source = true,
        "mount.slew"
        | "plateSolve.center"
        | "plateSolve.centerAndRotate"
        | "trigger.centerAfterDrift"
        | "condition.altitude"
        | "condition.aboveHorizon"
        | "utility.waitForAltitude"
        | "utility.waitUntilAboveHorizon" => traits.inherits_target = true,
        "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure" => {
            traits.inherits_target_name = true;
            traits.repeats = true;
        }
        _ => {}
    }
    traits
}

fn available(kind: &str) -> bool {
    // Every other built-in kind has an engine or application implementation. The API's
    // handler table test keeps this in step with the executors.
    kind != "utility.loadImagingLayout"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_covers_every_inventory_entry_without_duplicate_kinds() {
        let registry = Registry::default();
        let counts = [
            (ItemCategory::Container, 11),
            (ItemCategory::Instruction, 74),
            (ItemCategory::Condition, 12),
            (ItemCategory::Trigger, 15),
        ];
        for (category, expected) in counts {
            assert_eq!(
                registry
                    .list()
                    .filter(|item| item.category == category)
                    .count(),
                expected
            );
        }
        for (_, (source, kind, _)) in inventory::entries() {
            let source = format!("NINA.Sequencer.{source}, NINA.Sequencer");
            assert_eq!(nina_kind(&source), Some(kind));
        }
        assert!(registry.list().map(|item| &item.kind).is_sorted());
        assert!(registry.get("polar.alignment").is_some());
        assert_eq!(
            nina_kind(
                "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, NINA.Sequencer, Version=3.2.0.0"
            ),
            Some("imaging.takeExposure")
        );
        assert!(nina_kind("NINA.Sequencer.SequenceItem.Imaging.TakeExposure, Plugin").is_none());
        assert!(nina_kind("NINA.Sequencer.Plugins.TakeExposure, Plugin").is_none());
        let unavailable = registry
            .list()
            .filter(|item| item.availability != Availability::Available)
            .map(|item| item.kind.as_str())
            .collect::<Vec<_>>();
        assert_eq!(unavailable, ["utility.loadImagingLayout"]);
    }

    #[test]
    fn engine_properties_come_from_the_descriptors() {
        let registry = Registry::default();
        let rank = |kind| registry.traits(kind).trigger_rank;
        assert!(rank("trigger.triggerOnUnsafe") < rank("trigger.reconnect"));
        assert!(rank("trigger.reconnect") < rank("trigger.meridianFlip"));
        assert_eq!(
            rank("trigger.meridianFlip"),
            rank("trigger.programmableMeridianFlip")
        );
        assert_eq!(rank("trigger.autofocusAfterTime"), DEFAULT_TRIGGER_RANK);
        assert_eq!(rank("example.unregistered"), DEFAULT_TRIGGER_RANK);
        assert_eq!(
            registry.traits("trigger.customTrigger").stages,
            Stages::Custom
        );
        for kind in [
            "trigger.triggerOnUnsafe",
            "trigger.programmableMeridianFlip",
        ] {
            assert_eq!(registry.traits(kind).stages, Stages::Around);
            assert!(registry.traits(kind).critical);
        }
        assert!(
            registry
                .traits("trigger.programmableMeridianFlip")
                .meridian_flip
        );
        assert!(!registry.traits("trigger.customTrigger").custom_source);
        assert!(
            !registry
                .traits("trigger.ditherAfterExposures")
                .custom_source
        );
        assert!(registry.traits("trigger.restoreGuiding").custom_source);
        assert!(registry.traits("imaging.smartExposure").container);
        assert!(registry.traits("container.endArea").container);
        assert!(!registry.traits("imaging.takeExposure").container);
        assert!(registry.traits("imaging.takeExposure").inherits_target_name);
        assert!(registry.traits("mount.slew").inherits_target);
        assert!(registry.traits("trigger.meridianFlip").inherits_target);
    }

    #[test]
    fn palette_metadata_is_derived_from_kind_and_schema() {
        let registry = Registry::default();
        let exposure = registry.get("imaging.takeExposure").unwrap();
        assert_eq!(
            (exposure.group.as_str(), exposure.group_name.as_str()),
            ("imaging", "Imaging")
        );
        for name in ["exposureS", "gain", "binning", "count"] {
            assert!(
                exposure.expression_params.iter().any(|param| param == name),
                "{name}"
            );
        }
        assert!(
            !exposure
                .expression_params
                .iter()
                .any(|param| param == "filter")
        );
        let flip = registry.get("trigger.meridianFlip").unwrap();
        assert_eq!(flip.group_name, "Triggers");
        assert!(registry.list().all(|item| !item.group_name.is_empty()));
    }

    #[test]
    fn lint_reports_slots_parameters_and_unknown_kinds() {
        use crate::Node;
        let registry = Registry::default();
        let mut root = Node::new("container.sequential");
        let mut exposure = Node::new("imaging.takeExposure");
        exposure.params.insert("bogus".into(), serde_json::json!(1));
        let mut slew = Node::new("mount.slew");
        slew.params.clear();
        root.items = vec![exposure, slew, Node::new("example.unknown")];
        root.triggers = vec![Node::new("mount.park")];
        root.conditions = vec![Node::new("utility.loadImagingLayout")];
        let issues = registry.lint(&root);
        let messages: Vec<_> = issues
            .iter()
            .map(|issue| (issue.param.as_deref(), issue.message.as_str()))
            .collect();
        assert!(messages.contains(&(Some("exposureS"), "missing parameter `exposureS`")));
        assert!(messages.contains(&(Some("bogus"), "unknown parameter `bogus`")));
        assert!(messages.contains(&(None, "unknown item type `example.unknown`")));
        assert!(messages.contains(&(None, "Park mount cannot be placed in this list")));
        assert!(
            messages
                .iter()
                .any(|(_, message)| message.starts_with("Load imaging layout cannot run"))
        );
        // The slew takes its target from the enclosing deep-sky target.
        assert!(
            !issues
                .iter()
                .any(|issue| issue.param.as_deref() == Some("target"))
        );
    }

    #[test]
    fn extension_registration_checks_duplicates_and_preserves_order() {
        let mut registry = Registry::default();
        let entry = ItemType {
            kind: "example.customAction".into(),
            category: ItemCategory::Instruction,
            display_name: "Custom action".into(),
            params_schema: serde_json::json!({ "type": "object" }),
            availability: Availability::Available,
            traits: ItemTraits {
                custom_source: true,
                ..ItemTraits::default()
            },
            group: String::new(),
            group_name: String::new(),
            expression_params: Vec::new(),
        };
        registry.register(entry.clone()).unwrap();
        let entry = entry.with_derived_metadata();
        assert_eq!(entry.group, "example");
        let replacement = ItemType {
            display_name: "Replacement".into(),
            ..entry.clone()
        };
        assert_eq!(
            registry.register(replacement),
            Err(RegistryError::DuplicateKind(entry.kind.clone()))
        );
        assert_eq!(registry.get(&entry.kind), Some(&entry));
        assert!(registry.traits(&entry.kind).custom_source);
        assert!(registry.list().map(|item| &item.kind).is_sorted());
    }
}
