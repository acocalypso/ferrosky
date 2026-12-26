// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Engine behaviour with a scripted host: triggers, stages, end area, live edits and pacing.

use ferrosky_sequencer::{
    ErrorBehavior, Node, SequenceDoc,
    editor::{ChildList, Destination, Edit},
    registry::{Availability, ItemCategory, ItemTraits, ItemType, Registry},
    runtime::{Error, Host, NodeState, NodeStatus, Phase, RunStatus, Sequencer},
};
use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Barrier, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Behaviour comes from node parameters so each test reads as a document.
struct Mock {
    log: Mutex<Vec<String>>,
    started: mpsc::UnboundedSender<String>,
    runs: Mutex<Vec<RunStatus>>,
    nodes: Mutex<Vec<(Uuid, NodeStatus)>>,
    due_calls: Mutex<HashMap<Uuid, u64>>,
    barrier: Barrier,
    unclean: Mutex<HashMap<Uuid, String>>,
    script: Mutex<HashMap<Uuid, std::collections::VecDeque<Node>>>,
}

fn name(node: &Node) -> String {
    node.params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&node.kind)
        .to_owned()
}

fn flag(node: &Node, key: &str) -> bool {
    node.params.get(key).and_then(Value::as_bool) == Some(true)
}

impl Mock {
    fn record(&self, entry: String) {
        self.log.lock().unwrap().push(entry.clone());
        let _ = self.started.send(entry);
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn due(&self, node: &Node, phase: Phase) -> bool {
        let mut calls = self.due_calls.lock().unwrap();
        let count = calls.entry(node.id).or_default();
        *count += 1;
        let after = node.params.get("dueAfter").and_then(Value::as_u64);
        phase == Phase::Before && (flag(node, "due") || after.is_some_and(|after| *count > after))
    }
}

impl Host for Mock {
    fn next_child<'a>(
        &'a self,
        container: &'a Node,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Node>, String>> {
        Box::pin(async move {
            if flag(container, "pending") {
                self.record("pending".into());
                return std::future::pending().await;
            }
            Ok(self
                .script
                .lock()
                .unwrap()
                .entry(container.id)
                .or_default()
                .pop_front())
        })
    }

    fn instruction<'a>(
        &'a self,
        node: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.record(name(node));
            match node.kind.as_str() {
                "test.hold" => cancel.cancelled().await,
                "test.fail" => return Err(format!("{} failed", name(node))),
                "test.barrier" => {
                    tokio::select! {
                        _ = self.barrier.wait() => {}
                        () = cancel.cancelled() => {}
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    fn condition<'a>(&'a self, node: &'a Node) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move { Ok(!flag(node, "false")) })
    }

    fn trigger<'a>(
        &'a self,
        trigger: &'a Node,
        _item: &'a Node,
        phase: Phase,
        _flip: Option<&'a Node>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if phase != Phase::Before {
                return Ok(());
            }
            self.record(name(trigger));
            if flag(trigger, "fail") {
                return Err(format!("{} failed", name(trigger)));
            }
            Ok(())
        })
    }

    fn workflow_due<'a>(
        &'a self,
        trigger: &'a Node,
        _item: &'a Node,
        phase: Phase,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            if let Some(source) = trigger.triggers.first() {
                return Ok(self.due(source, phase));
            }
            if let Some(expression) = trigger.params.get("expression") {
                let configured = trigger
                    .params
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or("before");
                let active = match phase {
                    Phase::Before => "before",
                    Phase::After => "after",
                    Phase::Failed => "failed",
                };
                return Ok(configured == active && expression == "true");
            }
            Ok(self.due(trigger, phase))
        })
    }

    fn staged_action<'a>(
        &'a self,
        trigger: &'a Node,
        _item: &'a Node,
        _phase: Phase,
        _flip: Option<&'a Node>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.record(format!("{}:action", name(trigger)));
            if flag(trigger, "fail") {
                return Err(format!("{} gave up", name(trigger)));
            }
            Ok(!flag(trigger, "noop"))
        })
    }

    fn validate(&self, node: &Node) -> Result<(), String> {
        if node.kind == "test.invalid" {
            Err("rejected by the host".into())
        } else {
            Ok(())
        }
    }

    fn unclean_cancel(&self, id: Uuid) -> Option<String> {
        self.unclean.lock().unwrap().remove(&id)
    }

    fn node_changed(&self, id: Uuid, state: &NodeState) {
        self.nodes.lock().unwrap().push((id, state.status));
    }

    fn run_changed(&self, status: RunStatus) {
        self.runs.lock().unwrap().push(status);
    }
}

fn node(kind: &str, params: Value) -> Node {
    let mut node = Node::new(kind);
    node.params = serde_json::from_value(params).unwrap();
    node
}

fn record(label: &str) -> Node {
    node("test.record", json!({ "name": label }))
}

fn stage(items: Vec<Node>) -> Node {
    let mut stage = Node::new("container.sequential");
    stage.items = items;
    stage
}

fn registry() -> Arc<Registry> {
    let mut registry = Registry::default();
    for (kind, traits) in [
        (
            "test.source",
            ItemTraits {
                custom_source: true,
                ..ItemTraits::default()
            },
        ),
        (
            "test.critical",
            ItemTraits {
                critical: true,
                ..ItemTraits::default()
            },
        ),
    ] {
        registry
            .register(ItemType {
                kind: kind.into(),
                category: ItemCategory::Trigger,
                display_name: kind.into(),
                params_schema: json!({"type": "object"}),
                availability: Availability::Available,
                traits,
                group: String::new(),
                group_name: String::new(),
                expression_params: Vec::new(),
            })
            .unwrap();
    }
    Arc::new(registry)
}

struct Rig {
    engine: Arc<Sequencer>,
    host: Arc<Mock>,
    started: mpsc::UnboundedReceiver<String>,
}

fn rig(root: Node) -> Rig {
    let (sender, started) = mpsc::unbounded_channel();
    let host = Arc::new(Mock {
        log: Mutex::default(),
        started: sender,
        runs: Mutex::default(),
        nodes: Mutex::default(),
        due_calls: Mutex::default(),
        barrier: Barrier::new(2),
        unclean: Mutex::default(),
        script: Mutex::default(),
    });
    let engine = Sequencer::new(SequenceDoc::new(root), host.clone())
        .unwrap()
        .with_registry(registry());
    Rig {
        engine: Arc::new(engine),
        host,
        started,
    }
}

impl Rig {
    async fn run(&self) -> RunStatus {
        tokio::time::timeout(
            Duration::from_secs(10),
            self.engine.run(false, &CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap()
    }

    fn spawn(&self) -> tokio::task::JoinHandle<RunStatus> {
        let engine = Arc::clone(&self.engine);
        tokio::spawn(async move { engine.run(false, &CancellationToken::new()).await.unwrap() })
    }

    async fn reached(&mut self, label: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.started.recv().await.unwrap() != label {}
        })
        .await
        .unwrap();
    }

    fn status(&self, id: Uuid) -> Option<NodeStatus> {
        self.engine.node_state(id).map(|state| state.status)
    }
}

/// Root with a target area holding `target` and an end area holding `end`.
fn areas(target: Vec<Node>, end: Vec<Node>) -> (Node, Uuid) {
    let mut root = Node::new("container.root");
    let mut area = Node::new("container.targetArea");
    area.items = target;
    let area_id = area.id;
    let mut finish = Node::new("container.endArea");
    finish.items = end;
    root.items.extend([area, finish]);
    (root, area_id)
}

#[tokio::test]
async fn a_failing_critical_trigger_still_runs_the_end_area() {
    let (mut root, _) = areas(vec![record("light")], vec![record("park")]);
    let trigger = node("test.critical", json!({"name": "monitor", "fail": true}));
    let trigger_id = trigger.id;
    root.items[0].triggers.push(trigger);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Failed);
    assert_eq!(rig.host.log(), ["monitor", "park"]);
    assert_eq!(rig.status(trigger_id), Some(NodeStatus::Failed));
    assert_eq!(rig.engine.state().error.as_deref(), Some("monitor failed"));
}

#[tokio::test]
async fn an_ordinary_trigger_failure_is_recorded_and_the_item_continues() {
    let (mut root, _) = areas(vec![record("light")], vec![record("park")]);
    let trigger = node("test.trigger", json!({"name": "focus", "fail": true}));
    let trigger_id = trigger.id;
    root.items[0].triggers.push(trigger);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["focus", "light", "park"]);
    let state = rig.engine.node_state(trigger_id).unwrap();
    assert_eq!(state.status, NodeStatus::Failed);
    assert_eq!(state.error.as_deref(), Some("focus failed"));
}

#[tokio::test]
async fn an_abort_in_nested_blocks_skips_acquisition_and_runs_the_end_area() {
    let mut inner = Node::new("container.sequential");
    inner.error_behavior = ErrorBehavior::Continue;
    inner.items.extend([
        node("test.fail", json!({"name": "slew"})),
        record("skipped"),
    ]);
    let mut outer = Node::new("container.sequential");
    outer.error_behavior = ErrorBehavior::Continue;
    outer.items.extend([inner, record("later")]);
    let (root, area) = areas(vec![outer], vec![record("park")]);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Failed);
    assert_eq!(rig.host.log(), ["slew", "park"]);
    assert_eq!(rig.status(area), Some(NodeStatus::Failed));
    assert_eq!(rig.engine.state().error.as_deref(), Some("slew failed"));
}

#[tokio::test]
async fn skip_to_end_inside_the_end_area_continues_with_the_end_area() {
    let mut failing = node("test.fail", json!({"name": "warm"}));
    failing.error_behavior = ErrorBehavior::SkipToEnd;
    let failing_id = failing.id;
    let (root, _) = areas(vec![record("light")], vec![failing, record("park")]);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["light", "warm", "park"]);
    assert_eq!(rig.status(failing_id), Some(NodeStatus::Failed));
}

#[tokio::test]
async fn stopping_the_run_does_not_execute_the_end_area() {
    let (root, _) = areas(
        vec![node("test.hold", json!({"name": "hold"}))],
        vec![record("park")],
    );
    let mut rig = rig(root);
    let task = rig.spawn();
    rig.reached("hold").await;
    rig.engine.stop();
    assert_eq!(task.await.unwrap(), RunStatus::Stopped);
    assert_eq!(rig.host.log(), ["hold"]);
}

#[tokio::test]
async fn custom_trigger_runs_its_stage_for_a_due_source() {
    let mut custom = Node::new("trigger.customTrigger");
    custom
        .triggers
        .push(node("test.source", json!({"due": true})));
    custom.items.push(stage(vec![record("stage")]));
    let mut root = Node::new("container.sequential");
    root.triggers.push(custom);
    root.items.extend([record("one"), record("two")]);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["stage", "one", "stage", "two"]);
}

#[tokio::test]
async fn custom_trigger_expression_runs_in_its_configured_phase() {
    let mut custom = node(
        "trigger.customTrigger",
        json!({"expression": "true", "phase": "after"}),
    );
    custom.items.push(stage(vec![record("stage")]));
    let custom_id = custom.id;
    let mut root = Node::new("container.sequential");
    root.triggers.push(custom);
    root.items.push(record("light"));
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["light", "stage"]);
    assert_eq!(rig.status(custom_id), Some(NodeStatus::Finished));
}

#[tokio::test]
async fn custom_trigger_sources_must_be_declared_by_their_descriptor() {
    let mut custom = Node::new("trigger.customTrigger");
    custom
        .triggers
        .push(node("trigger.ditherAfterExposures", json!({})));
    custom.items.push(stage(vec![record("stage")]));
    let mut root = Node::new("container.sequential");
    root.triggers.push(custom);
    let rig = rig(root);
    let error = rig.engine.validate_start().unwrap_err().to_string();
    assert!(
        error.contains("cannot be used as a custom trigger source"),
        "{error}"
    );
}

#[tokio::test]
async fn staged_flip_runs_each_stage_once_around_an_actual_flip() {
    let mut flip = node(
        "trigger.programmableMeridianFlip",
        json!({"name": "flip", "due": true}),
    );
    flip.items
        .extend([stage(vec![record("before")]), stage(vec![record("after")])]);
    let mut root = Node::new("container.sequential");
    root.triggers.extend([
        node("test.trigger", json!({"name": "autofocus"})),
        flip,
        node("trigger.triggerOnUnsafe", json!({"name": "unsafe"})),
    ]);
    root.items.push(record("light"));
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(
        rig.host.log(),
        ["before", "flip:action", "after", "autofocus", "light"]
    );
}

#[tokio::test]
async fn staged_flip_skips_the_after_stage_when_no_flip_happened() {
    let mut flip = node(
        "trigger.programmableMeridianFlip",
        json!({"name": "flip", "due": true, "noop": true}),
    );
    let after = stage(vec![record("after")]);
    let after_id = after.id;
    flip.items.extend([stage(vec![record("before")]), after]);
    let mut root = Node::new("container.sequential");
    root.triggers.push(flip);
    root.items.push(record("light"));
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(rig.host.log(), ["before", "flip:action", "light"]);
    assert_eq!(rig.status(after_id), Some(NodeStatus::Skipped));
}

#[tokio::test]
async fn staged_flip_due_only_in_the_second_pass_runs_once_after_other_triggers() {
    let mut flip = node(
        "trigger.programmableMeridianFlip",
        json!({"name": "flip", "dueAfter": 1}),
    );
    flip.items
        .extend([stage(vec![record("before")]), stage(vec![record("after")])]);
    let mut root = Node::new("container.sequential");
    root.triggers
        .extend([node("test.trigger", json!({"name": "center"})), flip]);
    root.items.push(record("light"));
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(
        rig.host.log(),
        ["center", "before", "flip:action", "after", "light"]
    );
}

#[tokio::test]
async fn unsafe_trigger_that_gives_up_ends_in_the_end_area() {
    let mut guard = node(
        "trigger.triggerOnUnsafe",
        json!({"name": "unsafe", "due": true, "fail": true}),
    );
    guard
        .items
        .extend([stage(vec![record("close")]), stage(vec![record("reopen")])]);
    let (mut root, _) = areas(vec![record("light")], vec![record("park")]);
    root.items[0].triggers.push(guard);
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Failed);
    assert_eq!(rig.host.log(), ["close", "unsafe:action", "park"]);
    assert_eq!(rig.engine.state().error.as_deref(), Some("unsafe gave up"));
}

#[tokio::test]
async fn invalid_live_edits_are_rejected_without_affecting_the_run() {
    let hold = node("test.hold", json!({"name": "hold"}));
    let hold_id = hold.id;
    let mut root = Node::new("container.sequential");
    let root_id = root.id;
    root.items.push(hold);
    let mut rig = rig(root);
    let task = rig.spawn();
    rig.reached("hold").await;
    let before = rig.engine.state().structure_revision;
    let append = Destination {
        parent: root_id,
        list: ChildList::Items,
        index: None,
    };
    let error = rig
        .engine
        .edit(
            Some(&before),
            Edit::Insert(append, Node::new("test.invalid")),
        )
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
    let broken = Node::new("trigger.customTrigger");
    let triggers = Destination {
        list: ChildList::Triggers,
        ..append
    };
    assert!(matches!(
        rig.engine
            .edit(Some(&before), Edit::Insert(triggers, broken)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(rig.engine.state().structure_revision, before);
    rig.engine
        .edit(Some(&before), Edit::Insert(append, record("added")))
        .unwrap();
    rig.engine.skip(hold_id).unwrap();
    assert_eq!(task.await.unwrap(), RunStatus::Finished);
    assert_eq!(rig.host.log(), ["hold", "added"]);
    // Idle edits are checked at the next start instead.
    rig.engine
        .edit(None, Edit::Insert(append, Node::new("test.invalid")))
        .unwrap();
    assert!(matches!(
        rig.engine.validate_start(),
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn a_dropped_run_publishes_a_terminal_status() {
    let hold = node("test.hold", json!({"name": "hold"}));
    let hold_id = hold.id;
    let mut root = Node::new("container.sequential");
    root.items.push(hold);
    let mut rig = rig(root);
    let task = rig.spawn();
    rig.reached("hold").await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        *rig.host.runs.lock().unwrap(),
        [RunStatus::Running, RunStatus::Failed]
    );
    assert_eq!(rig.engine.state().status, RunStatus::Failed);
    assert_eq!(rig.status(hold_id), Some(NodeStatus::Skipped));
    assert!(
        rig.host
            .nodes
            .lock()
            .unwrap()
            .contains(&(hold_id, NodeStatus::Skipped))
    );
    // The engine is idle again and can start a new run.
    rig.engine.reset().unwrap();
}

#[tokio::test]
async fn rapid_repeats_are_paced_after_ten_fast_iterations() {
    let mut root = Node::new("container.sequential");
    root.conditions
        .push(node("condition.loopCount", json!({"count": 13})));
    root.items.push(record("tick"));
    let rig = rig(root);
    let started = std::time::Instant::now();
    assert_eq!(rig.run().await, RunStatus::Finished);
    let elapsed = started.elapsed();
    assert_eq!(rig.host.log().len(), 13);
    // Iterations 11 to 13 each wait until 250 ms have passed since the previous start.
    assert!(elapsed >= Duration::from_millis(700), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[tokio::test]
async fn parallel_children_run_concurrently_and_a_failure_cancels_siblings() {
    let mut together = Node::new("container.parallel");
    together.items.extend([
        node("test.barrier", json!({"name": "a"})),
        node("test.barrier", json!({"name": "b"})),
    ]);
    let rig_ok = rig(together);
    assert_eq!(rig_ok.run().await, RunStatus::Finished);

    let mut racing = Node::new("container.parallel");
    let hold = node("test.hold", json!({"name": "hold"}));
    let hold_id = hold.id;
    racing
        .items
        .extend([hold, node("test.fail", json!({"name": "fail"}))]);
    let rig_fail = rig(racing);
    assert_eq!(rig_fail.run().await, RunStatus::Failed);
    assert_eq!(rig_fail.status(hold_id), Some(NodeStatus::Skipped));
}

mod scheduler;

#[tokio::test]
async fn triggers_run_around_every_exposure_of_a_row() {
    let lights = node(
        "imaging.takeManyExposures",
        json!({"name": "light", "count": 3}),
    );
    let lights_id = lights.id;
    let mut root = stage(vec![lights, record("next")]);
    root.triggers = vec![node("test.source", json!({"name": "dither"}))];
    let rig = rig(root);
    assert_eq!(rig.run().await, RunStatus::Finished);
    assert_eq!(
        rig.host.log(),
        [
            "dither", "light", "dither", "light", "dither", "light", "dither", "next"
        ]
    );
    // The row finishes once, after its last exposure.
    let finished = rig.host.nodes.lock().unwrap().clone();
    assert_eq!(
        finished
            .iter()
            .filter(|entry| **entry == (lights_id, NodeStatus::Finished))
            .count(),
        1
    );
}

#[tokio::test]
async fn skipping_a_row_ends_all_its_remaining_exposures() {
    let mut registry = registry().as_ref().clone();
    registry
        .register(ItemType {
            kind: "test.hold".into(),
            category: ItemCategory::Instruction,
            display_name: "hold".into(),
            params_schema: json!({"type": "object"}),
            availability: Availability::Available,
            traits: ItemTraits {
                repeats: true,
                ..ItemTraits::default()
            },
            group: String::new(),
            group_name: String::new(),
            expression_params: Vec::new(),
        })
        .unwrap();
    let row = node("test.hold", json!({"name": "row", "count": 5}));
    let row_id = row.id;
    let mut rig = rig(stage(vec![row, record("next")]));
    rig.engine = Arc::new(
        Sequencer::new(rig.engine.tree(), rig.host.clone())
            .unwrap()
            .with_registry(Arc::new(registry)),
    );
    let run = rig.spawn();
    rig.reached("row").await;
    rig.engine.skip(row_id).unwrap();
    assert_eq!(run.await.unwrap(), RunStatus::Finished);
    assert_eq!(rig.host.log(), ["row", "next"]);
    assert_eq!(rig.status(row_id), Some(NodeStatus::Skipped));
}

#[tokio::test]
async fn a_plugin_kind_registers_at_run_time_and_an_unclean_cancel_fails_the_item() {
    let mut target = node(
        "container.deepSkyObject",
        json!({"name": "M31", "target": {"raDeg": 10.7, "decDeg": 41.3}}),
    );
    let hold = node("test.hold", json!({"name": "hold"}));
    let (target_id, hold_id) = (target.id, hold.id);
    target.items = vec![hold];
    let mut rig = rig(stage(vec![target]));
    assert!(rig.engine.registry().get("plugin.demo.go").is_none());
    let mut registry = Registry::clone(&rig.engine.registry());
    registry
        .register(ItemType {
            kind: "plugin.demo.go".into(),
            category: ItemCategory::Instruction,
            display_name: "Go".into(),
            params_schema: json!({"type": "object"}),
            availability: Availability::Available,
            traits: ItemTraits::default(),
            group: String::new(),
            group_name: String::new(),
            expression_params: Vec::new(),
        })
        .unwrap();
    rig.engine.set_registry(Arc::new(registry));
    assert!(rig.engine.registry().get("plugin.demo.go").is_some());

    let scope = rig.engine.scope(hold_id).unwrap();
    assert_eq!(scope.container, Some(target_id));
    assert_eq!(scope.target.unwrap()["name"], "M31");
    assert_eq!(rig.engine.scope(Uuid::nil()), None);

    rig.host
        .unclean
        .lock()
        .unwrap()
        .insert(hold_id, "no answer".into());
    let run = rig.spawn();
    rig.reached("hold").await;
    rig.engine.set_detail(hold_id, Some("half way".into()));
    let state = rig.engine.node_state(hold_id).unwrap();
    assert_eq!(state.detail.as_deref(), Some("half way"));
    rig.engine.stop();
    assert_eq!(run.await.unwrap(), RunStatus::Stopped);
    let state = rig.engine.node_state(hold_id).unwrap();
    assert_eq!(state.status, NodeStatus::Failed);
    assert_eq!(state.error.as_deref(), Some("no answer"));
    // Only running nodes have a progress note.
    rig.engine.set_detail(hold_id, Some("late".into()));
    assert_eq!(rig.engine.node_state(hold_id).unwrap().detail, None);
}

#[test]
fn an_item_of_a_missing_plugin_keeps_its_content_and_names_the_plugin() {
    let source = json!({"format": "ferrosky.sequence", "version": 1, "root": {
        "id": Uuid::new_v4(), "kind": "container.sequential",
        "items": [{"id": Uuid::new_v4(), "kind": "plugin.gone.do-it",
                   "params": {"z": [1, {"b": null}], "a": 1.50}}]
    }});
    let Ok(doc) = serde_json::from_value::<SequenceDoc>(source.clone()) else {
        panic!("the document loads")
    };
    doc.validate().unwrap();
    let saved = serde_json::to_value(&doc).unwrap();
    assert_eq!(
        saved["root"]["items"][0]["params"],
        source["root"]["items"][0]["params"]
    );
    let issues = Registry::builtin().lint(&doc.root);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].message, "plugin `gone` is not installed");
}
