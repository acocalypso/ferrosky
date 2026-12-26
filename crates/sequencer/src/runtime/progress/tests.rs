// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::super::{Host, Phase, RunStatus};
use super::*;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;

/// Reports the `name` of every instruction and holds at the one named `hold`, at its n-th run.
struct Mock {
    started: UnboundedSender<String>,
    hold: Option<(&'static str, usize)>,
    seen: parking_lot::Mutex<usize>,
}

impl Host for Mock {
    fn instruction<'a>(
        &'a self,
        node: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let name = node.params["name"].as_str().unwrap().to_owned();
            let _ = self.started.send(name.clone());
            if let Some((hold, nth)) = self.hold
                && hold == name
            {
                let seen = {
                    let mut seen = self.seen.lock();
                    *seen += 1;
                    *seen
                };
                if seen == nth {
                    cancel.cancelled().await;
                }
            }
            if node.kind == "test.fail" {
                return Err("mock failure".into());
            }
            Ok(())
        })
    }

    fn condition<'a>(&'a self, _: &'a Node) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(true) })
    }

    fn trigger<'a>(
        &'a self,
        _: &'a Node,
        _: &'a Node,
        _: Phase,
        _: Option<&'a Node>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn validate(&self, _: &Node) -> Result<(), String> {
        Ok(())
    }

    fn numeric(&self, node: &Node, key: &str) -> Result<f64, String> {
        node.params[key].as_f64().ok_or_else(|| "no number".into())
    }
}

fn item(kind: &str, name: &str) -> Node {
    let mut node = Node::new(kind);
    node.params.insert("name".into(), json!(name));
    node
}

fn group(kind: &str, items: Vec<Node>) -> Node {
    let mut node = Node::new(kind);
    node.items = items;
    node
}

fn sequencer(
    doc: SequenceDoc,
    hold: Option<(&'static str, usize)>,
) -> (Arc<Sequencer>, UnboundedReceiver<String>) {
    let (started, seen) = unbounded_channel();
    let host = Arc::new(Mock {
        started,
        hold,
        seen: parking_lot::Mutex::new(0),
    });
    (Arc::new(Sequencer::new(doc, host).unwrap()), seen)
}

fn names(seen: &mut UnboundedReceiver<String>) -> Vec<String> {
    std::iter::from_fn(|| seen.try_recv().ok()).collect()
}

/// Run until the held item starts for the n-th time, then end the run as a daemon stop does.
/// The checkpoint makes the trip through JSON.
async fn interrupted(root: Node, hold: (&'static str, usize)) -> (Checkpoint, Vec<String>) {
    let (sequencer, mut seen) = sequencer(SequenceDoc::new(root), Some(hold));
    let shutdown = CancellationToken::new();
    let run = tokio::spawn({
        let (sequencer, shutdown) = (Arc::clone(&sequencer), shutdown.clone());
        async move { sequencer.run(false, &shutdown).await }
    });
    let mut started = Vec::new();
    let mut count = 0;
    while count < hold.1 {
        let name = seen.recv().await.unwrap();
        count += usize::from(name == hold.0);
        started.push(name);
    }
    let killed = serde_json::to_value(sequencer.checkpoint().progress).unwrap();
    shutdown.cancel();
    assert_eq!(run.await.unwrap().unwrap(), RunStatus::Stopped);
    let stopped = sequencer.checkpoint();
    // A stop of the daemon leaves the same progress as a crash at that moment.
    let ids = |value: &Value| {
        value
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, progress)| !progress["done"].is_null())
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&killed),
        ids(&serde_json::to_value(&stopped.progress).unwrap())
    );
    let json = serde_json::to_vec(&stopped).unwrap();
    (serde_json::from_slice(&json).unwrap(), started)
}

async fn continued(checkpoint: Checkpoint) -> (RunStatus, Vec<String>, Arc<Sequencer>) {
    let (sequencer, mut seen) =
        sequencer(SequenceDoc::new(Node::new("container.sequential")), None);
    sequencer.load(checkpoint.document).unwrap();
    let status = sequencer
        .run_from(checkpoint.progress, false, &CancellationToken::new())
        .await
        .unwrap();
    (status, names(&mut seen), sequencer)
}

#[tokio::test]
async fn a_loop_goes_on_in_its_iteration_with_the_interrupted_item() {
    let mut body = group(
        "container.sequential",
        vec![item("test.run", "a"), item("test.run", "b")],
    );
    let mut count = Node::new("condition.loopCount");
    count.params.insert("count".into(), json!(3));
    body.conditions.push(count);
    let root = group(
        "container.sequential",
        vec![item("test.run", "first"), body],
    );
    let first = root.items[0].id;

    let (checkpoint, started) = interrupted(root, ("b", 2)).await;
    assert_eq!(started, ["first", "a", "b", "a", "b"]);
    let registry = Registry::builtin();
    assert_eq!(checkpoint.next(&registry).unwrap().node.params["name"], "b");
    assert_eq!(checkpoint.counts(&registry), (2, 3));

    let (status, started, sequencer) = continued(checkpoint).await;
    assert_eq!(status, RunStatus::Finished);
    assert_eq!(started, ["b", "a", "b"]);
    // Items done before the restart show their status.
    assert_eq!(
        sequencer.node_state(first).unwrap().status,
        NodeStatus::Finished
    );
    // The next start is a normal one.
    sequencer
        .run(false, &CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn repetitions_go_on_with_the_remaining_count() {
    let mut frames = item("imaging.takeExposure", "frame");
    frames.params.insert("count".into(), json!(5));
    let root = group("container.sequential", vec![frames]);
    let (checkpoint, started) = interrupted(root, ("frame", 3)).await;
    assert_eq!(started.len(), 3);
    assert_eq!(
        checkpoint.next(&Registry::builtin()).unwrap().repetitions,
        2
    );
    let (status, started, _) = continued(checkpoint).await;
    assert_eq!(status, RunStatus::Finished);
    assert_eq!(started.len(), 3);
}

#[tokio::test]
async fn a_failed_run_goes_on_in_its_end_area_only() {
    let end = group(
        "container.endArea",
        vec![item("test.run", "warm"), item("test.run", "park")],
    );
    let inner = group(
        "container.sequential",
        vec![item("test.fail", "broken"), item("test.run", "never")],
    );
    let root = group("container.sequential", vec![inner, end]);
    let (checkpoint, started) = interrupted(root, ("park", 1)).await;
    assert_eq!(started, ["broken", "warm", "park"]);
    let registry = Registry::builtin();
    let next = checkpoint.next(&registry).unwrap();
    assert!(next.end_area);
    assert_eq!(next.node.params["name"], "park");
    let (status, started, sequencer) = continued(checkpoint).await;
    assert_eq!(status, RunStatus::Failed);
    assert_eq!(started, ["park"]);
    assert_eq!(sequencer.state().error.as_deref(), Some("mock failure"));
}

#[tokio::test]
async fn an_item_that_was_skipped_by_the_user_stays_skipped() {
    let root = group(
        "container.sequential",
        vec![item("test.run", "slow"), item("test.run", "next")],
    );
    let slow = root.items[0].id;
    let (sequencer, mut seen) = sequencer(SequenceDoc::new(root), Some(("slow", 1)));
    let run = tokio::spawn({
        let sequencer = Arc::clone(&sequencer);
        async move { sequencer.run(false, &CancellationToken::new()).await }
    });
    seen.recv().await.unwrap();
    sequencer.skip(slow).unwrap();
    run.await.unwrap().unwrap();
    let mut checkpoint = sequencer.checkpoint();
    // As if the daemon had crashed before the second item was done.
    let next = checkpoint.document.root.items[1].id;
    let root = checkpoint.document.root.id;
    checkpoint.progress.remove(&next);
    checkpoint.progress.get_mut(&root).unwrap().done = None;
    let (_, started, _) = continued(checkpoint).await;
    assert_eq!(started, ["next"]);
}
