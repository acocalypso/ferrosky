// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::test_window::RunCtx;
use ferrosky_client::SequenceEditResult;
use ferrosky_sequencer::{
    editor::{self, ChildList},
    registry::{ItemCategory, ItemTraits},
};
use model::DropZone;
use serde_json::json;

fn item(kind: &str, category: ItemCategory, available: bool) -> ItemType {
    ItemType {
        kind: kind.into(),
        category,
        display_name: kind.rsplit('.').next().unwrap_or(kind).into(),
        params_schema: match kind {
            "utility.wait" => json!({"type": "object", "properties": {
                "durationS": {"oneOf": [
                    {"type": "number", "minimum": 0},
                    {"type": "object", "properties": {"expr": {"type": "string", "minLength": 1}}, "required": ["expr"], "additionalProperties": false}
                ]}
            }, "required": ["durationS"], "additionalProperties": false}),
            _ => json!({"type": "object"}),
        },
        availability: if available {
            Availability::Available
        } else {
            Availability::Unavailable {
                reason: "No runtime yet".into(),
            }
        },
        traits: ItemTraits {
            container: category == ItemCategory::Container,
            ..ItemTraits::default()
        },
        group: String::new(),
        group_name: String::new(),
        expression_params: Vec::new(),
    }
    .with_derived_metadata()
}

#[test]
fn fresh_daemon_has_no_runnable_sequence_until_an_item_is_enabled() {
    let mut root = Node::new("container.sequential");
    assert!(
        ready_panel(&SequenceDoc::new(root.clone()))
            .start_request()
            .is_none()
    );
    let mut wait = Node::new("utility.wait");
    wait.enabled = false;
    root.items.push(wait);
    assert!(!Summary::build(&root, None).active_items);
    root.items[0].enabled = true;
    assert!(
        ready_panel(&SequenceDoc::new(root))
            .start_request()
            .is_some()
    );
    assert!(Summary::build(&Node::new("utility.wait"), None).active_items);
}

fn types() -> HashMap<String, ItemType> {
    [
        item("container.root", ItemCategory::Container, true),
        item("container.startArea", ItemCategory::Container, true),
        item("container.targetArea", ItemCategory::Container, true),
        item("container.endArea", ItemCategory::Container, true),
        item("container.sequential", ItemCategory::Container, true),
        item("container.deepSkyObject", ItemCategory::Container, true),
        item("utility.wait", ItemCategory::Instruction, true),
        item("imaging.takeExposure", ItemCategory::Instruction, true),
        item("mount.park", ItemCategory::Instruction, true),
        item("dome.slewDomeAzimuth", ItemCategory::Instruction, false),
        item("condition.loopCount", ItemCategory::Condition, true),
        item("trigger.ditherAfterExposures", ItemCategory::Trigger, true),
        item("plugin.example.flash", ItemCategory::Instruction, true),
    ]
    .into_iter()
    .map(|item| (item.kind.clone(), item))
    .collect()
}

/// Root with start, target and end areas; the target area holds a block with three waits.
fn document() -> (SequenceDoc, Uuid, [Uuid; 3]) {
    let mut doc = model::empty_document();
    let mut block = Node::new("container.sequential");
    let waits = [
        Node::new("utility.wait"),
        Node::new("utility.wait"),
        Node::new("mount.park"),
    ];
    let ids = [waits[0].id, waits[1].id, waits[2].id];
    block.items.extend(waits);
    let block_id = block.id;
    doc.root.items[1].items.push(block);
    (doc, block_id, ids)
}

fn versioned(doc: &SequenceDoc) -> Box<VersionedSequence<SequenceDoc>> {
    Box::new(VersionedSequence {
        value: doc.clone(),
        etag: format!("\"{}\"", doc.revision().unwrap()),
    })
}

fn ready_panel(doc: &SequenceDoc) -> Panel {
    let mut panel = Panel::default();
    panel.apply(Update::Refresh {
        active: Ok(net::Active {
            state: State {
                status: RunStatus::Ready,
                structure_revision: doc.revision().unwrap(),
                error: None,
            },
            tree: Ok(Some(versioned(doc))),
            startup: Ok(net::Startup::default()),
            statuses: Vec::new(),
            resume: None,
            advice: Vec::new(),
        }),
        library: Some(Ok(Library::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            types().into_values().collect(),
            Vec::new(),
        ))),
    });
    panel.rebuild_rows();
    panel
}

/// Execute an edit request like the daemon would, including the revision check.
fn daemon(doc: &mut SequenceDoc, request: Request) -> Update {
    let Request::Edit { edit, etag, step } = request else {
        panic!("expected an edit request");
    };
    let expected = unquote(&etag).unwrap().to_owned();
    let result = match editor::apply(doc, Some(&expected), edit) {
        Ok((id, structure_revision)) => Ok(net::Edited {
            result: SequenceEditResult {
                id,
                structure_revision,
            },
            tree: versioned(doc),
        }),
        Err(editor::EditError::Stale) => Err(EditFailure::Stale(Some(versioned(doc)))),
        Err(error) => Err(EditFailure::Invalid(error.to_string())),
    };
    Update::Edited { step, result }
}

fn ids(node: &Node) -> Vec<Uuid> {
    node.items.iter().map(|child| child.id).collect()
}

#[test]
fn rows_flatten_areas_containers_and_collapse() {
    let (doc, block, _) = document();
    let types = types();
    let rows = model::rows(&doc, &types, &HashSet::new(), Language::English);
    let names: Vec<_> = rows
        .iter()
        .map(|row| (row.depth, row.kind.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            (0, "container.startArea"),
            (0, "container.targetArea"),
            (1, "container.sequential"),
            (2, "utility.wait"),
            (2, "utility.wait"),
            (2, "mount.park"),
            (0, "container.endArea"),
        ]
    );
    assert!(rows[0].structural && !rows[2].structural);
    assert_eq!(rows[2].guides & (1 << 1), 0);
    assert_ne!(rows[3].guides & (1 << 2), 0);
    assert_eq!(rows[5].guides & (1 << 2), 0);
    let collapsed = model::rows(&doc, &types, &HashSet::from([block]), Language::English);
    assert_eq!(collapsed.len(), 4);
    assert!(collapsed[2].collapsed);
}

#[test]
fn move_commands_compute_daemon_destinations() {
    let (mut doc, block, [first, second, park]) = document();
    let types = types();
    let root = &doc.root;
    assert!(model::move_up(root, first).is_none());
    assert!(model::move_down(root, park).is_none());
    // Areas never move.
    assert!(model::movable(root, root.items[0].id).is_none());
    assert!(
        model::move_out(root, block).is_none(),
        "items do not leave the areas"
    );

    let down = model::move_down(root, first).unwrap();
    history::apply_local(&mut doc.root, &Edit::Move(first, down)).unwrap();
    assert_eq!(ids(doc.root.find(block).unwrap()), [second, first, park]);

    // Put the park into a new block, then move it back out after that block.
    let inner_id = history::apply_local(
        &mut doc.root,
        &Edit::Insert(
            Destination {
                parent: block,
                list: ChildList::Items,
                index: Some(2),
            },
            Node::new("container.sequential"),
        ),
    )
    .unwrap();
    let into = model::move_into(&doc.root, park, &types).unwrap();
    assert_eq!(into.parent, inner_id);
    history::apply_local(&mut doc.root, &Edit::Move(park, into)).unwrap();
    assert_eq!(ids(doc.root.find(inner_id).unwrap()), [park]);
    let out = model::move_out(&doc.root, park).unwrap();
    history::apply_local(&mut doc.root, &Edit::Move(park, out)).unwrap();
    assert_eq!(
        ids(doc.root.find(block).unwrap()),
        [second, first, inner_id, park]
    );
}

#[test]
fn insertion_and_drop_follow_the_selection_and_the_item_role() {
    let (doc, block, [first, second, park]) = document();
    let types = types();
    let root = &doc.root;
    let target_area = root.items[1].id;
    // Nothing selected: items go to the target area, triggers to the root.
    let items = model::insertion(root, None, Role::Instruction, &types).unwrap();
    assert_eq!((items.parent, items.list), (target_area, ChildList::Items));
    let trigger = model::insertion(root, None, Role::Trigger, &types).unwrap();
    assert_eq!(
        (trigger.parent, trigger.list),
        (root.id, ChildList::Triggers)
    );
    // A selected leaf: right after it; a condition goes to its container.
    let after = model::insertion(root, Some(first), Role::Instruction, &types).unwrap();
    assert_eq!((after.parent, after.index), (block, Some(1)));
    let condition = model::insertion(root, Some(first), Role::Condition, &types).unwrap();
    assert_eq!(
        (condition.parent, condition.list),
        (block, ChildList::Conditions)
    );

    // Dropping the first wait after the park counts the index after removal.
    let drop = model::drop_destination(
        root,
        park,
        DropZone::After,
        Role::Instruction,
        Some(first),
        &types,
    )
    .unwrap();
    assert_eq!(drop.index, Some(2));
    let mut moved = doc.clone();
    history::apply_local(&mut moved.root, &Edit::Move(first, drop)).unwrap();
    assert_eq!(ids(moved.root.find(block).unwrap()), [second, park, first]);
    // A block cannot be dropped into itself, and leaves cannot take children.
    assert!(
        model::drop_destination(
            root,
            first,
            DropZone::Into,
            Role::Container,
            Some(block),
            &types
        )
        .is_none()
    );
    assert!(
        model::drop_destination(root, first, DropZone::Into, Role::Instruction, None, &types)
            .is_none()
    );
    // A palette item dropped on an area goes into it.
    let area = model::drop_destination(
        root,
        root.items[2].id,
        DropZone::Before,
        Role::Instruction,
        None,
        &types,
    )
    .unwrap();
    assert_eq!(area.parent, root.items[2].id);
}

#[test]
fn containers_go_into_a_trigger_with_stages_and_missing_plugins_keep_their_place() {
    let (mut doc, _, _) = document();
    let mut types = types();
    let mut due = item("plugin.demo.due", ItemCategory::Trigger, true);
    due.traits.stages = ferrosky_sequencer::registry::Stages::Around;
    types.insert(due.kind.clone(), due);
    let trigger = Node::new("plugin.demo.due");
    let missing = Node::new("plugin.gone.due");
    let (id, gone) = (trigger.id, missing.id);
    doc.root.triggers = vec![trigger, missing];
    let root = &doc.root;
    let into = model::insertion(root, Some(id), Role::Container, &types).unwrap();
    assert_eq!((into.parent, into.list), (id, ChildList::Items));
    let beside = model::insertion(root, Some(id), Role::Trigger, &types).unwrap();
    assert_eq!((beside.parent, beside.index), (root.id, Some(1)));
    let drop = |role| model::drop_destination(root, id, DropZone::Into, role, None, &types);
    assert_eq!(drop(Role::Container).unwrap().parent, id);
    assert_eq!(drop(Role::Trigger).unwrap().parent, root.id);
    assert_eq!(
        model::role_in_place(root, gone, &types),
        Some(Role::Trigger)
    );
    let rows = model::rows(&doc, &types, &HashSet::new(), Language::English);
    let row = rows.iter().find(|row| row.id == gone).unwrap();
    assert!(row.unavailable.as_ref().unwrap().contains("`gone`"));
}

#[test]
fn undo_redo_round_trips_through_the_editor_api_and_remaps_fresh_ids() {
    let (mut doc, block, [first, second, park]) = document();
    let mut panel = ready_panel(&doc);
    let original = doc.clone();

    // Delete the block with its three children.
    panel.selection = Some(block);
    let request = panel.command(block, TreeCommand::Delete).unwrap();
    assert!(
        panel.editing && panel.can_edit().is_err(),
        "one edit at a time"
    );
    let update = daemon(&mut doc, request);
    panel.apply(update);
    assert!(doc.root.find(block).is_none());
    assert!(panel.history.can_undo());

    // Undo re-inserts it: the daemon assigns fresh IDs, the stack follows them.
    let update = daemon(&mut doc, panel.undo().unwrap());
    panel.apply(update);
    let restored = doc.root.items[1].items[0].clone();
    assert_eq!(restored.items.len(), 3);
    assert_ne!(restored.id, block);
    assert_eq!(panel.selection, Some(restored.id));
    // Same shape and parameters as before.
    let strip = |node: &Node| {
        serde_json::to_value(
            model::rows(
                &SequenceDoc::new(node.clone()),
                &types(),
                &HashSet::new(),
                Language::English,
            )
            .iter()
            .map(|row| row.kind.clone())
            .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    assert_eq!(strip(&doc.root), strip(&original.root));

    // Redo deletes the re-created block (by its new ID), undo restores it again.
    let update = daemon(&mut doc, panel.redo().unwrap());
    panel.apply(update);
    assert_eq!(doc.root.items[1].items.len(), 0);
    let update = daemon(&mut doc, panel.undo().unwrap());
    panel.apply(update);
    assert_eq!(doc.root.items[1].items.len(), 1);
    let _ = (first, second, park);

    // A parameter edit is undone with a narrow inverse patch.
    let wait = doc.root.items[1].items[0].items[0].id;
    let request = panel
        .edit(
            Edit::Patch(
                wait,
                NodePatch {
                    params: Some(
                        json!({"durationS": {"expr": "camera.temperatureC + 2"}})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                    ..NodePatch::default()
                },
            ),
            "Edit wait".into(),
        )
        .unwrap();
    let update = daemon(&mut doc, request);
    panel.apply(update);
    assert_eq!(
        doc.root.find(wait).unwrap().params["durationS"]["expr"],
        "camera.temperatureC + 2"
    );
    let update = daemon(&mut doc, panel.undo().unwrap());
    panel.apply(update);
    assert!(
        doc.root
            .find(wait)
            .unwrap()
            .params
            .get("durationS")
            .is_none()
    );
    assert!(panel.history.can_redo());
}

#[test]
fn stale_revision_reloads_with_a_message_and_clears_history() {
    let (mut doc, _, [first, ..]) = document();
    let mut panel = ready_panel(&doc);
    let update = daemon(
        &mut doc,
        panel.command(first, TreeCommand::MoveDown).unwrap(),
    );
    panel.apply(update);
    assert!(panel.history.can_undo());

    // Another client edits the definition; the panel has not polled yet.
    let other = doc.root.items[0].id;
    editor::apply(
        &mut doc,
        None,
        Edit::Insert(history::append(other), Node::new("mount.park")),
    )
    .unwrap();
    let request = panel.command(first, TreeCommand::ToggleEnabled).unwrap();
    let update = daemon(&mut doc, request);
    assert!(matches!(
        update,
        Update::Edited {
            result: Err(EditFailure::Stale(_)),
            ..
        }
    ));
    panel.apply(update);
    assert!(!panel.history.can_undo() && !panel.history.can_redo());
    assert!(
        panel
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("not applied"))
    );
    // The shown definition is the daemon's current one and can be edited again.
    assert_eq!(
        panel.current_tree().unwrap().value.root.items[0]
            .items
            .len(),
        1
    );
    assert!(panel.can_edit().is_ok());
    assert!(
        doc.root.find(first).unwrap().enabled,
        "the stale edit was not applied"
    );
}

#[test]
fn external_changes_clear_undo_and_running_nodes_are_protected() {
    let (mut doc, block, [first, second, _]) = document();
    let mut panel = ready_panel(&doc);
    let update = daemon(
        &mut doc,
        panel.command(first, TreeCommand::MoveDown).unwrap(),
    );
    panel.apply(update);

    // A run starts; the block and its first item are running.
    for id in [block, second] {
        panel.apply(Update::NodeEvent(NodeEvent {
            id,
            state: NodeState::new(NodeStatus::Running, 1),
        }));
    }
    panel.apply(Update::Refresh {
        active: Ok(net::Active {
            state: State {
                status: RunStatus::Running,
                structure_revision: doc.revision().unwrap(),
                error: None,
            },
            tree: Ok(None),
            startup: Ok(net::Startup::default()),
            statuses: Vec::new(),
            resume: None,
            advice: Vec::new(),
        }),
        library: None,
    });
    // The new run cleared old results; the events after it count.
    panel.apply(Update::NodeEvent(NodeEvent {
        id: second,
        state: NodeState::new(NodeStatus::Running, 1),
    }));
    assert_eq!(panel.commands(second).unwrap(), [TreeCommand::Skip]);
    assert!(panel.node_editable(second).is_err());
    assert!(
        panel
            .commands(first)
            .unwrap()
            .contains(&TreeCommand::Delete)
    );
    assert!(
        panel.can_replace().is_err(),
        "no load or import while running"
    );
    assert!(panel.start_request().is_none());

    // Another client edits: the undo history no longer applies.
    editor::apply(&mut doc, None, Edit::Remove(first)).unwrap();
    panel.apply(Update::Refresh {
        active: Ok(net::Active {
            state: State {
                status: RunStatus::Running,
                structure_revision: doc.revision().unwrap(),
                error: None,
            },
            tree: Ok(Some(versioned(&doc))),
            startup: Ok(net::Startup::default()),
            statuses: Vec::new(),
            resume: None,
            advice: Vec::new(),
        }),
        library: None,
    });
    assert!(!panel.history.can_undo());
    assert!(panel.selection.is_none() || panel.selection != Some(first));

    // A protected definition answers 409: editing locks until the run ends.
    panel.apply(Update::Edited {
        step: Step::Undo,
        result: Err(EditFailure::Locked("in use".into())),
    });
    assert!(panel.can_edit().is_err());
}

#[test]
fn palette_lists_registry_types_and_explains_unavailable_ones() {
    let types = types();
    let all = palette::filter(&types, "", Language::English);
    assert!(all.iter().all(|choice| !model::structural(&choice.kind)));
    assert!(
        all.iter()
            .any(|choice| choice.kind == "plugin.example.flash"),
        "plugin types appear"
    );
    let dome = all
        .iter()
        .find(|choice| choice.kind == "dome.slewDomeAzimuth")
        .unwrap();
    assert_eq!(dome.unavailable.as_deref(), Some("No runtime yet"));
    // Registry groups become sections; available types come first inside a section.
    assert_eq!(dome.group, types["dome.slewDomeAzimuth"].group_name);
    assert!(all.windows(2).all(|pair| {
        let same = (pair[0].category, &pair[0].group) == (pair[1].category, &pair[1].group);
        !same || pair[0].unavailable.is_some() <= pair[1].unavailable.is_some()
    }));
    assert_eq!(all[0].category, ItemCategory::Instruction);
    let sections: Vec<_> = all
        .iter()
        .map(|choice| (choice.category, &choice.group))
        .collect();
    let mut seen = Vec::new();
    for section in sections {
        if seen.last() != Some(&section) {
            assert!(!seen.contains(&section), "each section is contiguous");
            seen.push(section);
        }
    }

    let filtered = palette::filter(&types, "  WAIT ", Language::English);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].kind, "utility.wait");
    assert_eq!(
        palette::filter(&types, "trigger dither", Language::English).len(),
        1
    );
    assert_eq!(
        palette::filter(&types, "conditions", Language::English).len(),
        1,
        "category names match"
    );
    assert_eq!(
        palette::filter(&types, "nothing like this", Language::English).len(),
        0
    );
}

#[test]
fn parameter_form_supports_expressions_and_optional_members() {
    let types = types();
    let schema = &types["utility.wait"].params_schema;
    let mut node = Node::new("utility.wait");
    node.params
        .insert("durationS".into(), json!({"expr": "astro.sunAltDeg"}));
    let inspector = inspector::Inspector::new(&node, types.get("utility.wait"));
    assert!(!inspector.dirty());
    assert!(
        inspector
            .patch(crate::ui_preferences::Language::English)
            .unwrap()
            .params
            .is_none()
    );
    let form = crate::settings_panel::form::Form::for_params(schema, &json!({"durationS": 30}));
    assert!(!form.is_empty() && !form.dirty());
}

#[test]
fn coordinates_parse_in_common_notations() {
    let close = |a: Option<f64>, b: f64| (a.unwrap() - b).abs() < 1e-6;
    assert!(close(
        model::parse_ra("05 35 17.3"),
        (5.0 + 35.0 / 60.0 + 17.3 / 3600.0) * 15.0
    ));
    assert!(close(
        model::parse_ra("5h35m17.3s"),
        (5.0 + 35.0 / 60.0 + 17.3 / 3600.0) * 15.0
    ));
    assert!(close(model::parse_ra("83.82d"), 83.82));
    assert!(close(
        model::parse_dec("-05 23 28"),
        -(5.0 + 23.0 / 60.0 + 28.0 / 3600.0)
    ));
    assert!(close(
        model::parse_dec("+41°16'09\""),
        41.0 + 16.0 / 60.0 + 9.0 / 3600.0
    ));
    assert!(model::parse_ra("25 00 00").is_none());
    assert!(model::parse_dec("-95").is_none());
    assert!(model::parse_dec("12 75 00").is_none());
    let ra = model::parse_ra(&model::format_ra(83.8221)).unwrap();
    assert!((ra - 83.8221).abs() < 0.01);
    let dec = model::parse_dec(&model::format_dec(-5.3911)).unwrap();
    assert!((dec + 5.3911).abs() < 0.001);

    let draft = inspector::TargetDraft {
        imported: None,
        name: "M 42".into(),
        ra: "05 35 17".into(),
        dec: "-05 23 28".into(),
        rotation: String::new(),
    };
    let params = draft.params(Language::English).unwrap();
    assert_eq!(params["name"], "M 42");
    assert_eq!(params["target"]["epoch"], "j2000");
    assert_eq!(params.len(), 2, "the rotation belongs to the rotate step");
    assert_eq!(draft.rotation(Language::English), Ok(None));
    let rotated = inspector::TargetDraft {
        rotation: "400".into(),
        ..draft.clone()
    };
    assert!(
        rotated.rotation(Language::English).is_err() && rotated.block(Language::English).is_err()
    );
    // The library keeps the builder's target shape and reads it back.
    let spec = inspector::TargetDraft {
        rotation: "90".into(),
        ..draft
    }
    .spec(
        ferrosky_sequencer::build::ExposurePlan::default(),
        Language::English,
    )
    .unwrap();
    let data = serde_json::to_value(&spec).unwrap();
    assert_eq!(data["rotationDeg"], 90.0);
    let back = inspector::TargetDraft::from_library(&data);
    assert_eq!((back.name.as_str(), back.rotation.as_str()), ("M 42", "90"));
    assert!((model::parse_ra(&back.ra).unwrap() - spec.coordinates.unwrap().ra_deg).abs() < 0.01);
}

#[test]
fn target_is_added_as_a_target_block_in_the_target_area() {
    let (mut doc, ..) = document();
    let mut panel = ready_panel(&doc);
    let draft = inspector::TargetDraft {
        imported: None,
        name: "M 31".into(),
        ra: "00 42 44".into(),
        dec: "+41 16 09".into(),
        rotation: "12.5".into(),
    };
    let destination = panel.target_destination();
    let request = panel
        .add(draft.block(Language::English).unwrap(), destination)
        .unwrap();
    let update = daemon(&mut doc, request);
    panel.apply(update);
    let area = &doc.root.items[1];
    let target = area.items.last().unwrap();
    assert_eq!(target.kind, model::TARGET_KIND);
    assert_eq!(target.params["name"], "M 31");
    assert_eq!(target.items[0].kind, "plateSolve.centerAndRotate");
    assert_eq!(target.items[0].params["positionAngleDeg"], 12.5);
    assert_eq!(panel.selection, Some(target.id));
    assert_eq!(panel.history.undo_label(), Some("Add M 31"));
}

/// A target block with a centering step, a step with its own copy of the position and an exposure.
fn existing_target(position: bool) -> Node {
    let mut block = Node::new(model::TARGET_KIND);
    block.params.insert("name".into(), json!("M 42"));
    let target = json!({"raDeg": 83.8, "decDeg": -5.4, "epoch": "j2000"});
    let mut slew = Node::new("mount.slew");
    if position {
        block.params.insert("target".into(), target.clone());
        slew.params.insert("target".into(), target);
    }
    let mut exposure = Node::new("imaging.takeExposure");
    exposure.params.insert("exposureS".into(), json!(120));
    block
        .items
        .extend([slew, Node::new("plateSolve.center"), exposure]);
    block
}

#[test]
fn existing_target_is_updated_in_one_undoable_step_and_keeps_its_exposures() {
    let (mut doc, ..) = document();
    let block = existing_target(true);
    let id = block.id;
    let steps = ids(&block);
    doc.root.items[1].items.push(block);
    let original = doc.clone();
    let mut panel = ready_panel(&doc);
    let params = inspector::TargetDraft {
        imported: None,
        name: "M 31".into(),
        ra: "00 42 44".into(),
        dec: "+41 16 09".into(),
        rotation: String::new(),
    }
    .params(Language::English)
    .unwrap();
    let change = targets::Change {
        params,
        rotation: Some(12.5),
    };
    let request = panel.update_target(id, &change).unwrap();
    let update = daemon(&mut doc, request);
    panel.apply(update);

    let updated = doc.root.find(id).unwrap();
    assert_eq!(doc.root.items[1].items.len(), 2, "no new target block");
    assert_eq!(updated.params["name"], "M 31");
    assert_eq!(ids(updated), steps);
    assert!(!updated.items[0].params.contains_key("target"));
    assert_eq!(updated.items[1].kind, "plateSolve.centerAndRotate");
    assert_eq!(updated.items[1].params["positionAngleDeg"], 12.5);
    assert_eq!(updated.items[2].params["exposureS"], 120);
    assert_eq!(panel.selection, Some(id));
    assert_eq!(panel.history.undo_label(), Some("Update target M 31"));

    // Without a new angle the rotating step keeps the one it has.
    assert_eq!(
        model::rotation_slot(updated),
        model::RotationSlot::Step(Some(12.5))
    );
    let kept = model::retarget(updated, &change.params, None);
    assert_eq!(kept.items[1].params["positionAngleDeg"], 12.5);

    let request = panel.undo().unwrap();
    let update = daemon(&mut doc, request);
    panel.apply(update);
    assert_eq!(doc, original);
}

#[test]
fn running_target_cannot_be_updated() {
    let (mut doc, ..) = document();
    let block = existing_target(true);
    let id = block.id;
    doc.root.items[1].items.push(block);
    let mut panel = ready_panel(&doc);
    panel.active.as_mut().unwrap().status = RunStatus::Running;
    panel
        .statuses
        .insert(id, NodeState::new(NodeStatus::Running, 1));
    let change = targets::Change {
        params: serde_json::Map::new(),
        rotation: None,
    };
    assert!(panel.update_target(id, &change).is_none());
    panel.targets.open();
    assert!(panel.target_blocks()[0].editable.is_err());
}

#[test]
fn saved_targets_include_the_profile_and_the_sequence_library() {
    let (doc, ..) = document();
    let mut panel = ready_panel(&doc);
    panel.set_favourites(&[ferrosky_client::TargetFavorite {
        id: Uuid::from_u128(7),
        name: "NGC 7000".into(),
        ra_deg: 314.7,
        dec_deg: 44.3,
        rotation_deg: Some(30.0),
        notes: None,
        catalog_object_id: None,
    }]);
    let saved = panel.saved_targets();
    assert_eq!(saved.len(), 1);
    let draft = inspector::TargetDraft::from_library(&saved[0].data);
    assert_eq!(
        (draft.name.as_str(), draft.rotation.as_str()),
        ("NGC 7000", "30")
    );
}

/// Render the editor headless in every theme and state, and drive it with the keyboard.
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through every state")]
fn every_state_renders_in_all_themes_and_keyboard_navigation_works() {
    let (doc, block, [first, ..]) = document();
    let ctx = egui::Context::default();
    let frame = |ctx: &egui::Context,
                 panel: &mut Panel,
                 theme: Theme,
                 events: Vec<egui::Event>,
                 connected: bool| {
        theme.apply(ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..egui::RawInput::default()
        };
        let mut requests = Vec::new();
        let _ = ctx.run_ctx(input, |ctx| {
            egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                requests = panel.show(ui, theme, connected, true, Language::German);
            });
        });
        requests
    };
    for theme in [Theme::Day, Theme::Dark, Theme::Night] {
        // Disconnected, loading, populated, empty, running and error states.
        let mut loading = Panel::default();
        assert!(frame(&ctx, &mut loading, theme, Vec::new(), false).is_empty());
        let requests = frame(&ctx, &mut loading, theme, Vec::new(), true);
        assert!(matches!(
            requests.as_slice(),
            [Request::Refresh { library: true, .. }]
        ));
        let mut empty = ready_panel(&model::empty_document());
        frame(&ctx, &mut empty, theme, Vec::new(), true);
        let mut populated = ready_panel(&doc);
        populated.action_error = Some("Daemon refused".into());
        populated.notice = Some("Reloaded".into());
        populated
            .statuses
            .insert(first, NodeState::new(NodeStatus::Failed, 2));
        populated.selection = Some(first);
        frame(&ctx, &mut populated, theme, Vec::new(), true);
        populated.targets.open();
        frame(&ctx, &mut populated, theme, Vec::new(), true);
        populated.targets.open = false;
        populated.documents.open(documents::Page::Import);
        frame(&ctx, &mut populated, theme, Vec::new(), true);
        populated.documents.open = false;
        populated.wizard.open();
        frame(&ctx, &mut populated, theme, Vec::new(), true);
        populated.wizard.open = false;
        // Let egui release the safe action's focus after removing the modal.
        frame(&ctx, &mut populated, theme, Vec::new(), true);
    }

    // Keyboard: Down selects the first row, then walk into the block and collapse it.
    let mut panel = ready_panel(&doc);
    let key = |key: egui::Key, modifiers: egui::Modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(
        &ctx,
        &mut panel,
        Theme::Dark,
        vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        true,
    );
    assert_eq!(panel.selection, Some(doc.root.items[0].id));
    frame(
        &ctx,
        &mut panel,
        Theme::Dark,
        vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        true,
    );
    frame(
        &ctx,
        &mut panel,
        Theme::Dark,
        vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)],
        true,
    );
    assert_eq!(panel.selection, Some(block));
    frame(
        &ctx,
        &mut panel,
        Theme::Dark,
        vec![key(egui::Key::ArrowLeft, egui::Modifiers::NONE)],
        true,
    );
    assert!(panel.collapsed.contains(&block));
    // Delete on a fixed area does nothing; on the block it sends a revision-checked edit.
    let requests = frame(
        &ctx,
        &mut panel,
        Theme::Dark,
        vec![key(egui::Key::Delete, egui::Modifiers::NONE)],
        true,
    );
    let edit = requests.into_iter().find_map(|request| match request {
        Request::Edit { edit, etag, .. } => Some((edit, etag)),
        _ => None,
    });
    let (edit, etag) = edit.expect("delete request");
    assert!(matches!(edit, Edit::Remove(id) if id == block));
    assert_eq!(etag, format!("\"{}\"", doc.revision().unwrap()));
}

#[test]
fn registry_lint_marks_missing_parameters_inline() {
    let (doc, _, [first, _, park]) = document();
    let panel = ready_panel(&doc);
    let issues = panel.lint.get(&first).expect("a wait needs its duration");
    assert!(
        issues
            .iter()
            .any(|issue| issue.param.as_deref() == Some("durationS"))
    );
    assert!(!panel.lint.contains_key(&park));
}

#[test]
fn new_sequence_flow_builds_a_spec_for_every_target() {
    let mut flow = wizard::Wizard::default();
    assert!(
        flow.spec(Language::English).is_err(),
        "a target is required"
    );
    for (name, ra, dec) in [
        ("M 31", "00 42 44", "+41 16 09"),
        ("M 33", "01 33 51", "+30 39 37"),
    ] {
        flow.targets.push(inspector::TargetDraft {
            imported: None,
            name: name.into(),
            ra: ra.into(),
            dec: dec.into(),
            rotation: String::new(),
        });
    }
    flow.rows = ["L", "R", "G", "B"]
        .into_iter()
        .map(|filter| wizard::RowDraft {
            filter: filter.into(),
            exposure: "120".into(),
            count: "20".into(),
            ..wizard::RowDraft::default()
        })
        .collect();
    let spec = flow.spec(Language::English).unwrap();
    assert_eq!(spec.targets.len(), 2);
    assert_eq!(spec.targets[1].plan.rows.len(), 4);
    assert_eq!(spec.targets[0].plan.rows[2].filter.as_deref(), Some("G"));
    assert_eq!(
        spec.targets[0].plan.rows[0].gain, None,
        "empty keeps the camera value"
    );
    assert!(spec.options.meridian_flip && spec.options.park_at_end);
    flow.rows[1].count = "0".into();
    assert!(flow.spec(Language::English).unwrap_err().contains("Row 2"));
}

#[test]
fn language_switch_preserves_user_and_plugin_labels() {
    let mut root = Node::new("container.sequential");
    let mut named = Node::new("imaging.takeExposure");
    named.params.insert("name".into(), json!("Take exposure"));
    root.items.push(named);
    root.items.push(Node::new("imaging.takeExposure"));
    root.items.push(Node::new("plugin.example.flash"));
    let mut panel = ready_panel(&SequenceDoc::new(root));
    let ctx = egui::Context::default();
    Theme::Dark.apply(&ctx);
    for lang in [Language::German, Language::English] {
        let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                panel.show(ui, Theme::Dark, true, false, lang);
            });
        });
        assert_eq!(panel.rows[0].name, "Take exposure");
        assert_eq!(
            panel.rows[1].name,
            lang.t("sequence-item-imaging-takeExposure")
        );
        assert_eq!(panel.rows[2].name, "flash");
    }
}

#[test]
fn german_palette_accepts_localized_terms_and_registry_ids() {
    let types = types();
    for query in [
        "einzelaufnahme",
        "Aufnahme Anweisungen einzel",
        "imaging.takeExposure",
    ] {
        let matches = palette::filter(&types, query, Language::German);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].name, "Einzelaufnahme");
        assert_eq!(matches[0].group, "Aufnahme");
    }
}

#[test]
fn atlas_mosaic_stages_exact_pointings_and_rotation() {
    let mut panel = Panel::default();
    let panels = [83.818_666_666_666_64, 84.25].map(|ra_deg| ferrosky_proto::framing::Pointing {
        name: format!("Orion {ra_deg}"),
        ra_deg,
        dec_deg: -5.389_666_666_666_667,
        rotation_deg: 32.5,
    });
    panel.stage_mosaic("Orion", &panels);
    assert!(panel.wizard.open);
    let spec = panel.wizard.spec(Language::German).unwrap();
    assert_eq!(spec.targets.len(), panels.len());
    for (target, source) in spec.targets.iter().zip(panels) {
        let coords = target.coordinates.as_ref().unwrap();
        assert_eq!(coords.ra_deg.to_bits(), source.ra_deg.to_bits());
        assert_eq!(coords.dec_deg.to_bits(), source.dec_deg.to_bits());
        assert_eq!(serde_json::to_value(target).unwrap()["rotationDeg"], 32.5);
    }
}

impl Panel {
    pub(crate) async fn exercise_atlas_mosaic(&mut self, client: &ferrosky_client::Client) {
        use ferrosky_proto::{DeviceKindDto, JobState, framing::MosaicRequest};
        let wait = std::time::Duration::from_secs(120);
        client
            .connect_and_wait(DeviceKindDto::Rotator, Some("sim:rotator"), wait)
            .await
            .unwrap();
        let mosaic = client
            .framing_mosaic(&MosaicRequest {
                name: "Orion".into(),
                ra_deg: 83.818_666_666_666_64,
                dec_deg: -5.389_666_666_666_667,
                rotation_deg: 6.,
                columns: 2,
                rows: 2,
                overlap: 0.15,
                train: None,
            })
            .await
            .unwrap();
        assert_eq!(mosaic.panels.len(), 4);
        self.stage_mosaic("Orion", &mosaic.panels);
        self.wizard.rows = vec![wizard::RowDraft {
            exposure: "0.1".into(),
            count: "1".into(),
            ..Default::default()
        }];
        self.wizard.options = ferrosky_sequencer::build::BuildOptions {
            solve_exposure_s: Some(0.1),
            ..Default::default()
        };
        let spec = self.wizard.spec(Language::English).unwrap();
        let built = client.sequence_build(&spec).await.unwrap();
        let rev = client.sequencer_tree().await.unwrap().etag;
        client.sequencer_load(&built, Some(&rev)).await.unwrap();
        let tree = client.sequencer_tree().await.unwrap();
        assert_eq!(tree.value.root.items[1].items.len(), 4);
        let job = client.sequencer_start(false, None).await.unwrap();
        let done = client.wait_job(job.id, wait).await.unwrap();
        assert_eq!(done.state, JobState::Succeeded, "{:?}", done.error);
        let mut current = tree.value;
        let old = current.root.items.clone();
        let extra = client.sequence_build(&spec).await.unwrap();
        net::append_targets(&mut current, extra).unwrap();
        assert_eq!(current.root.items[1].items.len(), 8);
        for (area, original) in current.root.items.iter().zip(old) {
            assert_eq!(area.id, original.id);
            for (node, other) in area.items.iter().zip(original.items) {
                assert_eq!(node.id, other.id);
            }
        }
        let rev = client.sequencer_tree().await.unwrap().etag;
        client.sequencer_load(&current, Some(&rev)).await.unwrap();
        assert_eq!(
            client.sequencer_tree().await.unwrap().value.root.items[1]
                .items
                .len(),
            8
        );
    }
}

#[test]
fn disclosure_stays_in_its_row_and_drag_reorders_siblings() {
    use crate::test_window::BuildCtx;
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut doc, block, [first, second, ..]) = document();
    let mut init = true;
    let panel = ready_panel(&doc);
    let name = panel
        .rows
        .iter()
        .find(|r| r.id == first)
        .unwrap()
        .name
        .clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(540., 480.))
        .build_ctx_state(
            move |ctx, (panel, sent): &mut (Panel, Vec<Request>)| {
                if std::mem::take(&mut init) {
                    Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                panel.rebuild_rows();
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    sent.extend(panel.tree_ui(ui, Theme::Dark, Language::English));
                });
            },
            (panel, Vec::new()),
        );
    h.run_steps(4);
    let toggle = Language::English.t("sequence-collapse-left");
    let arrow = h.query_all_by_label(toggle).last().unwrap().rect();
    let slot = crate::theme::tokens(&h.ctx).size.tree_row;
    assert_eq!(arrow.height(), slot);
    h.query_all_by_label(toggle).last().unwrap().click();
    h.run_steps(3);
    assert!(h.state().0.collapsed.contains(&block));
    h.get_by_label(Language::English.t("sequence-expand-right"))
        .click();
    h.run_steps(3);
    let waits = h
        .query_all_by_label(&name)
        .map(|node| node.rect())
        .filter(|r| r.width() > 300.)
        .collect::<Vec<_>>();
    assert_eq!(waits.len(), 2);
    assert!(waits[0].top() >= arrow.bottom());
    assert!(waits[1].top() >= waits[0].bottom());
    let from = waits[0].center();
    let to = waits[1].center_bottom() - egui::vec2(0., 2.);
    h.hover_at(from);
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(to);
    h.run_steps(2);
    h.drop_at(to);
    h.run_steps(3);
    let request = h.state_mut().1.pop().expect("move edit");
    daemon(&mut doc, request);
    let children = &doc.root.items[1].items[0].items;
    assert_eq!([children[0].id, children[1].id], [second, first]);
}

#[test]
fn an_interrupted_run_is_offered_and_discarded_only_after_a_question() {
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::{SequenceResumeItem, SequenceResumeOffer, Timestamp};

    let (doc, ..) = document();
    let mut panel = ready_panel(&doc);
    panel.resume.offer = Some(SequenceResumeOffer {
        started_at: Timestamp::now(),
        saved_at: Timestamp::now(),
        earlier_night: true,
        done: 1,
        total: 3,
        next: Some(SequenceResumeItem {
            id: Uuid::now_v7(),
            kind: "imaging.takeExposure".into(),
            completed: 2,
            count: Some(6),
        }),
        target_name: Some("M 31".into()),
        moves_mount: true,
        needs_admin: false,
        job_id: None,
        error: None,
    });
    let theme = Theme::Dark;
    let mut first = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(460., 620.))
        .build_ui_state(
            |ui, (panel, requests): &mut (Panel, Vec<Request>)| {
                if std::mem::take(&mut first) {
                    theme.apply(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                requests.extend(panel.resume_banner(ui, Language::English));
            },
            (panel, Vec::new()),
        );
    h.run_steps(4);
    for text in ["3 of 6 (M 31)", "earlier night", "slews the telescope"] {
        assert!(h.get_by_label_contains(text).rect().right() <= 460.);
    }
    h.get_by_label("Discard").click();
    h.run_steps(3);
    assert!(h.state().1.is_empty(), "the first press only asks");
    h.get_by_label("Keep").click();
    h.run_steps(3);
    h.get_by_label("Continue sequence").click();
    h.run_steps(3);
    assert!(matches!(h.state().1.as_slice(), [Request::Resume]));

    // The daemon connects the equipment: the only choice left is to stop.
    let (panel, requests) = h.state_mut();
    panel.commanding = false;
    panel.resume.offer.as_mut().unwrap().job_id = Some(Uuid::now_v7());
    requests.clear();
    h.run_steps(3);
    assert!(h.query_by_label("Continue sequence").is_none());
    h.get_by_label("Stop").click();
    h.run_steps(3);
    assert!(matches!(h.state().1.as_slice(), [Request::Stop]));
}
