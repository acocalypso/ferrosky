// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Host-driven scheduler containers and native document generation.

use super::*;
use ferrosky_sequencer::build::{
    BuildOptions, ExposurePlan, SchedulerContainerParams, TargetSpec, build_scheduler, build_target,
};

impl Rig {
    fn script(&self, parent: Uuid, children: Vec<Node>) {
        self.host
            .script
            .lock()
            .unwrap()
            .insert(parent, children.into());
    }
}

#[tokio::test]
async fn dynamic_container_runs_children_until_none() {
    let root = Node::new("container.scheduler");
    let id = root.id;
    let rig = rig(root);
    rig.script(id, vec![record("one"), record("two")]);
    assert_eq!(rig.run().await, RunStatus::Finished);
    rig.script(id, vec![record("three")]);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["one", "two", "three"]);
}

#[tokio::test]
async fn emitted_children_are_in_the_tree_and_revision_changes() {
    let root = Node::new("container.scheduler");
    let id = root.id;
    let mut rig = rig(root);
    let initial = rig.engine.state().structure_revision;
    let hold = Node::new("test.hold");
    let child = hold.id;
    rig.script(id, vec![hold]);
    let task = rig.spawn();
    rig.reached("test.hold").await;
    assert_ne!(rig.engine.state().structure_revision, initial);
    assert_eq!(rig.engine.tree().root.items[0].id, child);
    assert_eq!(rig.status(child), Some(NodeStatus::Running));
    rig.engine.stop();
    assert_eq!(task.await.unwrap(), RunStatus::Stopped);
}

#[tokio::test]
async fn retain_children_prunes_finished_only() {
    let mut root = node("container.scheduler", json!({"retainChildren":10}));
    let id = root.id;
    root.items.push(record("authored"));
    let rig = rig(root);
    let children = (0..15).map(|i| record(&i.to_string())).collect::<Vec<_>>();
    let first = children[0].id;
    rig.script(id, children);
    assert_eq!(rig.run().await, RunStatus::Finished);
    let tree = rig.engine.tree();
    assert_eq!(tree.root.items.len(), 11);
    let authored = rig.engine.authored_tree();
    assert_eq!(authored.root.items.len(), 1);
    assert_eq!(name(&authored.root.items[0]), "authored");
    assert_eq!(name(&tree.root.items[0]), "authored");
    assert_eq!(name(&tree.root.items[1]), "5");
    assert_eq!(rig.status(first), None);
    assert_eq!(rig.host.log().len(), 16);
}

#[tokio::test]
async fn stop_cancels_a_pending_next_child() {
    let mut rig = rig(node("container.scheduler", json!({"pending":true})));
    let task = rig.spawn();
    rig.reached("pending").await;
    rig.engine.stop();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        RunStatus::Stopped
    );
}

#[tokio::test]
async fn nested_dynamic_containers_alternate() {
    let outer = Node::new("container.scheduler");
    let id = outer.id;
    let rig = rig(outer);
    let mut inner = Node::new("container.schedulerVisit");
    inner.conditions.push(Node::new("condition.schedulerVisit"));
    rig.script(inner.id, vec![record("first"), record("second")]);
    rig.script(id, vec![inner, record("next visit")]);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["first", "second", "next visit"]);
}

#[tokio::test]
async fn end_area_runs_after_the_dynamic_container() {
    let outer = Node::new("container.scheduler");
    let id = outer.id;
    let rig = rig(areas(vec![outer], vec![record("park")]).0);
    rig.script(id, vec![record("capture")]);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["capture", "park"]);
}

#[tokio::test]
async fn bad_emission_is_rejected_without_changing_the_tree() {
    let root = Node::new("container.scheduler");
    let id = root.id;
    let rig = rig(root);
    let revision = rig.engine.state().structure_revision;
    rig.script(id, vec![Node::new("test.invalid")]);
    assert_eq!(rig.run().await, RunStatus::Failed);
    assert_eq!(revision, rig.engine.state().structure_revision);
    assert_eq!(rig.host.log(), Vec::<String>::new());
}

#[test]
fn build_scheduler_has_start_dynamic_and_end_areas() {
    let options = BuildOptions {
        park_at_end: true,
        ..Default::default()
    };
    let mut params = SchedulerContainerParams::default();
    params.target_options.start_guiding = true;
    let doc = build_scheduler(&options, &params).unwrap();
    doc.validate().unwrap();
    let triggers: Vec<_> = doc.root.triggers.iter().map(|node| &*node.kind).collect();
    assert_eq!(
        triggers,
        [
            "trigger.reconnect",
            "trigger.reconnectOnDownloadFailure",
            "trigger.triggerOnUnsafe"
        ]
    );
    let areas = &doc.root.items;
    assert_eq!(areas[0].items[0].kind, "mount.unpark");
    assert_eq!(areas[1].items[0].kind, "container.scheduler");
    assert_eq!(areas[2].items[0].kind, "guider.stop");
    assert_eq!(areas[2].items[1].kind, "mount.park");
    let registry = Registry::builtin();
    assert_eq!(registry.lint(&doc.root), Vec::new());
    for kind in [
        "container.scheduler",
        "container.schedulerVisit",
        "condition.schedulerVisit",
    ] {
        let item = registry.get(kind).unwrap();
        assert_eq!(item.group_name, "Scheduler");
        assert_eq!(item.traits.dynamic_children, kind.starts_with("container."));
        assert_eq!(item.params_schema["additionalProperties"], false);
    }
    params.retain_children = Some(9);
    assert!(build_scheduler(&options, &params).is_err());
}

#[test]
fn build_target_wraps_the_body() {
    let target = TargetSpec {
        name: "M31".into(),
        coordinates: None,
        rotation_deg: None,
        plan: ExposurePlan::default(),
    };
    let body = Node::new("container.schedulerVisit");
    let node = build_target(&target, &BuildOptions::default(), body.clone()).unwrap();
    assert_eq!(node.kind, "container.deepSkyObject");
    assert_eq!(node.params["name"], "M31");
    assert_eq!(node.items.last(), Some(&body));
    assert!(node.items.len() > 1);
}
