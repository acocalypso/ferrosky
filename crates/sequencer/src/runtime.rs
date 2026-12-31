// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Runs a live definition with independent, cancellable execution state.
//!
//! The engine reads execution properties such as trigger order, trigger stages and
//! container behaviour from the [`Registry`] descriptors, so an extension can contribute a
//! kind without changes to this module. Application behaviour lives behind [`Host`].

use crate::{
    ErrorBehavior, Node, SequenceDoc, editor,
    registry::{ItemTraits, Registry, Stages},
};
use futures::{StreamExt, future::BoxFuture, stream};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;
use uuid::Uuid;

use progress::Runtime;

mod dynamic;
mod progress;

pub use progress::{Checkpoint, Next, NodeProgress};

const MAX_PARALLEL: usize = 8;
const MAX_WAIT: Duration = Duration::from_hours(24);

/// Sequence lifecycle state. A new run starts with an empty node status map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    /// Definition is loaded and ready.
    #[default]
    Ready,
    /// A run is in progress.
    Running,
    /// All required work is done.
    Finished,
    /// An error terminated the run.
    Failed,
    /// The caller stopped the run.
    Stopped,
}

/// Most recent state for a node that the run reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum NodeStatus {
    /// An attempt is active.
    Running,
    /// Work completed.
    Finished,
    /// All attempts failed.
    Failed,
    /// Execution was skipped or cancelled.
    Skipped,
    /// The item is disabled in the definition.
    Disabled,
}

/// Status and the current attempt, separate from the definition.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NodeState {
    /// Most recent state.
    pub status: NodeStatus,
    /// Current or most recent attempt.
    pub attempt: u16,
    /// Cause of a failure, when available.
    pub error: Option<String>,
    /// What a running node is waiting for, such as safe conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl NodeState {
    /// State without a failure cause or progress note.
    #[must_use]
    pub const fn new(status: NodeStatus, attempt: u16) -> Self {
        Self {
            status,
            attempt,
            error: None,
            detail: None,
        }
    }
}

/// Payload of a sequence lifecycle event.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceRunEvent {
    /// New run status.
    pub status: RunStatus,
}

/// Another definition is loaded, or the loaded one was edited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceChangedEvent {
    /// Revision of the definition, the `ETag` of `GET /sequencer/tree`.
    pub structure_revision: String,
}

/// Payload of an execution event for one sequence node.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceNodeEvent {
    /// Stable definition identity.
    pub id: Uuid,
    /// New execution state.
    pub state: NodeState,
}

/// Summary suitable for polling without fetching the definition.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// Current run lifecycle.
    pub status: RunStatus,
    /// Current definition revision, which may change during the run.
    pub structure_revision: String,
    /// Cause of the terminal run failure, if any.
    pub error: Option<String>,
}

/// Application implementation for instructions, conditions and triggers.
pub trait Host: Send + Sync + 'static {
    /// Prepare run-scoped data needed for preflight checks and execution.
    ///
    /// # Errors
    /// The run-scoped configuration is invalid.
    fn prepare(&self, _root: &Node) -> Result<(), String> {
        Ok(())
    }

    /// Supply the next child of a dynamic container, or finish it with `None`.
    /// The future must be safe to drop when the branch is cancelled.
    fn next_child<'a>(
        &'a self,
        _container: &'a Node,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Node>, String>> {
        Box::pin(async { Ok(None) })
    }

    /// Maximum number of emitted children to keep visible, including the newest.
    fn retain_children(&self, container: &Node) -> usize {
        container
            .params
            .get("retainChildren")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(50)
            .clamp(1, 1000)
    }

    /// Check an item right before it runs, after the critical triggers and before all others. An
    /// error ends the run: its end area still follows, whatever the item's error behavior is.
    fn gate<'a>(
        &'a self,
        _item: &'a Node,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Execute an instruction; release its resources before returning on cancellation.
    fn instruction<'a>(
        &'a self,
        node: &'a Node,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Check an application condition.
    fn condition<'a>(&'a self, node: &'a Node) -> BoxFuture<'a, Result<bool, String>>;

    /// Evaluate a condition with the monotonic time since the containing block started.
    fn scoped_condition<'a>(
        &'a self,
        node: &'a Node,
        _elapsed: Duration,
    ) -> BoxFuture<'a, Result<bool, String>> {
        self.condition(node)
    }

    /// Observe an item before or after a container executes it. The optional meridian
    /// trigger lets other pre-capture actions account for the configured flip window.
    ///
    /// A failure is recorded on the trigger and the item continues, unless the trigger's
    /// descriptor is [`ItemTraits::critical`].
    fn trigger<'a>(
        &'a self,
        trigger: &'a Node,
        item: &'a Node,
        phase: Phase,
        meridian_flip: Option<&'a Node>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Determine whether a trigger with user-defined stages should run.
    fn workflow_due<'a>(
        &'a self,
        _trigger: &'a Node,
        _item: &'a Node,
        _phase: Phase,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    /// Perform the own action of a [`Stages::Around`] trigger between its stages.
    ///
    /// Returns whether the action actually happened. The second stage runs only then.
    fn staged_action<'a>(
        &'a self,
        trigger: &'a Node,
        item: &'a Node,
        phase: Phase,
        meridian_flip: Option<&'a Node>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.trigger(trigger, item, phase, meridian_flip, cancel)
                .await
                .map(|()| true)
        })
    }

    /// Check that the enabled item can run in this application.
    ///
    /// # Errors
    /// The item or its parameters cannot run in this application.
    fn validate(&self, node: &Node) -> Result<(), String>;

    /// Save a snapshot of the editable definition to the application's library.
    fn save_definition<'a>(
        &'a self,
        _node: &'a Node,
        _definition: SequenceDoc,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("saving sequence definitions is unavailable".into()) })
    }

    /// Ask whether to continue this run. A negative answer stops the run.
    fn confirm_continue<'a>(
        &'a self,
        _node: &'a Node,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Err("operator confirmation is unavailable".into()) })
    }

    /// Resolve a numeric parameter. Applications can add an expression context.
    ///
    /// # Errors
    /// The parameter is absent or does not yield a number.
    fn numeric(&self, node: &Node, key: &str) -> Result<f64, String> {
        node.params
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| format!("{} requires a numeric {key}", node.kind))
    }

    /// Take the message of an instruction that did not confirm its cancellation in time. The
    /// item then ends as failed instead of skipped; the run still ends as cancelled.
    fn unclean_cancel(&self, _id: Uuid) -> Option<String> {
        None
    }

    /// Publish a node transition.
    fn node_changed(&self, _id: Uuid, _state: &NodeState) {}

    /// Publish a lifecycle transition.
    fn run_changed(&self, _status: RunStatus) {}
}

/// Surroundings of a node in the definition.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeScope {
    /// The container, or for a stage the trigger, that holds the node.
    pub container: Option<Uuid>,
    /// Parameters of the enclosing deep-sky target.
    pub target: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Trigger phase around a child instruction or container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The child is about to start.
    Before,
    /// The child completed successfully.
    After,
    /// The current attempt failed before its retry policy is applied.
    Failed,
}

/// Failure to load, edit, start or control the run.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A running definition cannot be replaced or reset.
    #[error("a sequence is already running")]
    Running,
    /// There is no active execution of this node.
    #[error("sequence node {0} is not running")]
    Inactive(Uuid),
    /// The item or configuration cannot run.
    #[error("{0}")]
    Invalid(String),
    /// Invalid native document.
    #[error(transparent)]
    Document(#[from] crate::DocumentError),
    /// Rejected tree edit.
    #[error(transparent)]
    Edit(#[from] editor::EditError),
}

struct Live {
    doc: Arc<SequenceDoc>,
    item_paths: BTreeMap<Uuid, Vec<PathStep>>,
    generation: u64,
    state: State,
    nodes: BTreeMap<Uuid, NodeState>,
    active: BTreeMap<Uuid, CancellationToken>,
    first_parent: BTreeMap<Uuid, Option<Uuid>>,
    cancel: CancellationToken,
    validate_edits: bool,
    // Retained history is visible in the tree but never executed on a later run.
    emitted: HashSet<Uuid>,
    /// What the run has completed, kept after its end until the next one.
    progress: BTreeMap<Uuid, NodeProgress>,
    progress_version: u64,
}

/// One loaded definition, with one active run at a time.
pub struct Sequencer {
    live: RwLock<Live>,
    host: Arc<dyn Host>,
    registry: RwLock<Arc<Registry>>,
}

struct ActiveRun<'a> {
    live: &'a RwLock<Live>,
    host: &'a dyn Host,
    settled: bool,
}

impl Drop for ActiveRun<'_> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let skipped = {
            let mut live = self.live.write();
            live.cancel.cancel();
            let active = std::mem::take(&mut live.active);
            let mut skipped = Vec::new();
            for id in active.keys() {
                if let Some(state) = live.nodes.get_mut(id) {
                    state.status = NodeStatus::Skipped;
                    state.detail = None;
                    skipped.push((*id, state.clone()));
                }
            }
            live.state.status = RunStatus::Failed;
            live.state.error = Some("sequence execution task ended unexpectedly".into());
            skipped
        };
        // Subscribers would otherwise keep showing a run that no longer exists.
        for (id, state) in skipped {
            self.host.node_changed(id, &state);
        }
        self.host.run_changed(RunStatus::Failed);
    }
}

/// Inputs shared by all triggers evaluated around one item.
struct TriggerCall<'a> {
    item: &'a Node,
    phase: Phase,
    flip: Option<&'a Node>,
    cancel: &'a CancellationToken,
}

impl Sequencer {
    /// Create an empty, ready tree with a sequential root.
    #[must_use]
    pub fn empty(host: Arc<dyn Host>) -> Self {
        let doc = SequenceDoc::new(Node::new("container.sequential"));
        let structure_revision = doc.revision().unwrap_or_default();
        Self::from_validated(doc, structure_revision, host)
    }

    /// Build a ready sequencer from a validated native document.
    ///
    /// # Errors
    /// The definition does not meet the native document contract.
    pub fn new(doc: SequenceDoc, host: Arc<dyn Host>) -> Result<Self, Error> {
        doc.validate()?;
        let structure_revision = doc.revision()?;
        Ok(Self::from_validated(doc, structure_revision, host))
    }

    /// Use a catalogue with extension kinds instead of the built-in one.
    #[must_use]
    pub fn with_registry(self, registry: Arc<Registry>) -> Self {
        self.set_registry(registry);
        self
    }

    /// Replace the catalogue, for extensions that come and go. A run in progress uses the new
    /// catalogue from its next item on.
    pub fn set_registry(&self, registry: Arc<Registry>) {
        *self.registry.write() = registry;
    }

    /// The current catalogue.
    #[must_use]
    pub fn registry(&self) -> Arc<Registry> {
        Arc::clone(&self.registry.read())
    }

    fn traits(&self, kind: &str) -> ItemTraits {
        self.registry.read().traits(kind)
    }

    fn from_validated(doc: SequenceDoc, structure_revision: String, host: Arc<dyn Host>) -> Self {
        let item_paths = item_paths(&doc.root);
        Self {
            host,
            registry: RwLock::new(Registry::builtin()),
            live: RwLock::new(Live {
                doc: Arc::new(doc),
                item_paths,
                generation: 0,
                state: State {
                    status: RunStatus::Ready,
                    structure_revision,
                    error: None,
                },
                nodes: BTreeMap::new(),
                active: BTreeMap::new(),
                first_parent: BTreeMap::new(),
                cancel: CancellationToken::new(),
                validate_edits: false,
                emitted: HashSet::new(),
                progress: BTreeMap::new(),
                progress_version: 0,
            }),
        }
    }

    /// Replace the loaded definition while idle.
    ///
    /// # Errors
    /// A run is active or the replacement document is invalid.
    pub fn load(&self, doc: SequenceDoc) -> Result<(), Error> {
        self.load_if_match(None, doc)
    }

    /// Replace the idle tree if the expected revision is still current.
    ///
    /// # Errors
    /// A run is active, the revision is stale or the replacement document is invalid.
    pub fn load_if_match(&self, expected: Option<&str>, doc: SequenceDoc) -> Result<(), Error> {
        doc.validate()?;
        let revision = doc.revision()?;
        let paths = item_paths(&doc.root);
        let doc = Arc::new(doc);
        let previous = {
            let mut live = self.live.write();
            ensure_idle(&live)?;
            if expected.is_some_and(|expected| expected != live.state.structure_revision) {
                return Err(editor::EditError::Stale.into());
            }
            live.item_paths = paths;
            live.generation = live.generation.wrapping_add(1);
            live.state.structure_revision = revision;
            live.emitted.clear();
            reset(&mut live);
            std::mem::replace(&mut live.doc, doc)
        };
        // Release a large replaced definition outside the lock.
        drop(previous);
        Ok(())
    }

    /// Return a copy of the current definition, independent of execution.
    #[must_use]
    pub fn tree(&self) -> SequenceDoc {
        let doc = Arc::clone(&self.live.read().doc);
        SequenceDoc::clone(&doc)
    }

    /// Return a reusable definition with all runtime-generated branches removed.
    #[must_use]
    pub fn authored_tree(&self) -> SequenceDoc {
        let doc = self.live.read().authored();
        Arc::unwrap_or_clone(doc)
    }

    /// Return the shared current definition with its revision, without copying it.
    #[must_use]
    pub fn definition(&self) -> (Arc<SequenceDoc>, String) {
        let live = self.live.read();
        (Arc::clone(&live.doc), live.state.structure_revision.clone())
    }

    /// Return lightweight status with the definition revision.
    #[must_use]
    pub fn state(&self) -> State {
        self.live.read().state.clone()
    }

    /// Look up the latest status of one node.
    #[must_use]
    pub fn node_state(&self, id: Uuid) -> Option<NodeState> {
        self.live.read().nodes.get(&id).cloned()
    }

    /// The run state with the latest status of every node the run has reached.
    #[must_use]
    pub fn node_states(&self) -> (State, Vec<SequenceNodeEvent>) {
        let live = self.live.read();
        let nodes = live.nodes.iter().map(|(id, state)| SequenceNodeEvent {
            id: *id,
            state: state.clone(),
        });
        (live.state.clone(), nodes.collect())
    }

    /// Return the current node definition, matching revision and last execution status.
    #[must_use]
    pub fn node(&self, id: Uuid) -> Option<(Node, String, Option<NodeState>)> {
        let (doc, revision, state) = {
            let live = self.live.read();
            (
                Arc::clone(&live.doc),
                live.state.structure_revision.clone(),
                live.nodes.get(&id).cloned(),
            )
        };
        Some((doc.root.find(id)?.clone(), revision, state))
    }

    /// Where a node is in the current definition.
    #[must_use]
    pub fn scope(&self, id: Uuid) -> Option<NodeScope> {
        let live = self.live.read();
        let path = live.item_paths.get(&id)?;
        let located = locate(&live.doc.root, path)?;
        Some(NodeScope {
            container: located.parent,
            target: located.target.map(|target| target.params.clone()),
        })
    }

    /// Replace the progress note of a running node.
    pub fn set_detail(&self, id: Uuid, detail: Option<String>) {
        let state = {
            let mut live = self.live.write();
            let Some(state) = live
                .nodes
                .get_mut(&id)
                .filter(|state| state.status == NodeStatus::Running && state.detail != detail)
            else {
                return;
            };
            state.detail = detail;
            state.clone()
        };
        self.host.node_changed(id, &state);
    }

    /// Apply a revision-checked edit without changing active attempts.
    ///
    /// During a validated run, the edited item is checked like the start-time validation,
    /// and a rejected edit leaves the definition and the run unchanged.
    ///
    /// # Errors
    /// The edit or its expected revision is invalid, or the edited item cannot run.
    pub fn edit(
        &self,
        expected: Option<&str>,
        mut edit: editor::Edit,
    ) -> Result<(Uuid, String), Error> {
        loop {
            let (doc, generation, validate, former_parent) = {
                let live = self.live.read();
                if expected.is_some_and(|expected| expected != live.state.structure_revision) {
                    return Err(editor::EditError::Stale.into());
                }
                let validate = live.validate_edits && live.state.status == RunStatus::Running;
                let former_parent = match &edit {
                    editor::Edit::Remove(id) | editor::Edit::Move(id, _) if validate => {
                        parent_id(&live, *id)
                    }
                    _ => None,
                };
                (
                    Arc::clone(&live.doc),
                    live.generation,
                    validate,
                    former_parent,
                )
            };
            // Copy, check and hash outside the lock so that running nodes are not blocked.
            let mut candidate = SequenceDoc::clone(&doc);
            drop(doc);
            let retry = edit.clone();
            let id = editor::apply_unrevisioned(&mut candidate, edit)?;
            let paths = item_paths(&candidate.root);
            if validate {
                self.validate_edit(&candidate.root, &paths, id, former_parent)
                    .map_err(Error::Invalid)?;
            }
            let revision = candidate.revision()?;
            let candidate = Arc::new(candidate);
            let previous = {
                let mut live = self.live.write();
                if live.generation != generation {
                    if expected.is_some() {
                        return Err(editor::EditError::Stale.into());
                    }
                    edit = retry;
                    continue;
                }
                live.item_paths = paths;
                live.generation = live.generation.wrapping_add(1);
                live.state.structure_revision.clone_from(&revision);
                std::mem::replace(&mut live.doc, candidate)
            };
            drop(previous);
            return Ok((id, revision));
        }
    }

    fn validate_edit(
        &self,
        root: &Node,
        paths: &BTreeMap<Uuid, Vec<PathStep>>,
        edited: Uuid,
        former_parent: Option<Uuid>,
    ) -> Result<(), String> {
        let registry = self.registry();
        for (id, subtree) in [(Some(edited), true), (former_parent, false)] {
            let Some(path) = id.and_then(|id| paths.get(&id)) else {
                continue;
            };
            let mut enabled = true;
            for depth in 0..path.len() {
                let Some(ancestor) = locate(root, &path[..depth]) else {
                    break;
                };
                enabled &= ancestor.node.enabled;
                if enabled {
                    validate_workflow(ancestor.node, &registry)?;
                }
            }
            let Some(located) = locate(root, path) else {
                continue;
            };
            if !enabled || !located.node.enabled {
                continue;
            }
            if subtree {
                self.validate_node(located.node, located.target)?;
            } else {
                validate_workflow(located.node, &registry)?;
            }
        }
        Ok(())
    }

    /// Clear run status while idle, retaining the current tree.
    ///
    /// # Errors
    /// A run is still in progress.
    pub fn reset(&self) -> Result<(), Error> {
        let mut live = self.live.write();
        ensure_idle(&live)?;
        reset(&mut live);
        Ok(())
    }

    /// Clear an item's terminal status.
    ///
    /// # Errors
    /// The item is currently executing.
    pub fn reset_node(&self, id: Uuid) -> Result<(), Error> {
        let mut live = self.live.write();
        if live.active.contains_key(&id) {
            return Err(Error::Running);
        }
        live.nodes.remove(&id);
        Ok(())
    }

    /// Request cancellation of the run and its active jobs. The end area does not run.
    pub fn stop(&self) {
        self.live.read().cancel.cancel();
    }

    /// Skip one active branch and cancel its jobs.
    ///
    /// # Errors
    /// The named node has no active execution.
    pub fn skip(&self, id: Uuid) -> Result<(), Error> {
        let live = self.live.read();
        live.active.get(&id).ok_or(Error::Inactive(id))?.cancel();
        Ok(())
    }

    /// Validate the currently enabled definition before requesting a run.
    ///
    /// # Errors
    /// A run is active, or validation of a required item fails.
    pub fn validate_start(&self) -> Result<(), Error> {
        let doc = {
            let live = self.live.read();
            ensure_idle(&live)?;
            live.authored()
        };
        self.host.prepare(&doc.root).map_err(Error::Invalid)?;
        self.validate_node(&doc.root, None).map_err(Error::Invalid)
    }

    /// Execute the loaded definition until completion or cancellation.
    ///
    /// Any failure outside the end area runs the root end area before the run reports the
    /// original failure. Stopping the run cancels without the end area.
    ///
    /// # Errors
    /// A run is active, or validation of a required item fails.
    pub async fn run(
        &self,
        skip_validation: bool,
        parent: &CancellationToken,
    ) -> Result<RunStatus, Error> {
        self.run_from(BTreeMap::new(), skip_validation, parent)
            .await
    }

    /// Like [`Self::run`], but go on from the progress of an earlier run of the loaded
    /// definition ([`Checkpoint::progress`]).
    ///
    /// # Errors
    /// A run is active, or validation of a required item fails.
    pub async fn run_from(
        &self,
        progress: BTreeMap<Uuid, NodeProgress>,
        skip_validation: bool,
        parent: &CancellationToken,
    ) -> Result<RunStatus, Error> {
        let (root, cancel) = self.begin(progress, skip_validation, parent)?;
        let mut active = ActiveRun {
            live: &self.live,
            host: self.host.as_ref(),
            settled: false,
        };
        self.host.run_changed(RunStatus::Running);
        for event in self.node_states().1 {
            self.host.node_changed(event.id, &event.state);
        }
        let mut result = self.run_node(root, None, false, &cancel).await;
        if let Err(failure) = &mut result
            && !cancel.is_cancelled()
            && let Err(end_error) = self.run_end_area(root, &cancel).await
        {
            failure.message = format!("{}; end area: {}", failure.message, end_error.message);
        }
        let status = if cancel.is_cancelled() {
            RunStatus::Stopped
        } else if result.is_err() {
            RunStatus::Failed
        } else {
            RunStatus::Finished
        };
        {
            let mut live = self.live.write();
            live.state.status = status;
            live.state.error = result.err().map(|failure| failure.message);
        }
        active.settled = true;
        self.host.run_changed(status);
        Ok(status)
    }

    fn begin(
        &self,
        progress: BTreeMap<Uuid, NodeProgress>,
        skip_validation: bool,
        parent: &CancellationToken,
    ) -> Result<(Uuid, CancellationToken), Error> {
        loop {
            let (doc, generation) = {
                let live = self.live.read();
                ensure_idle(&live)?;
                (live.authored(), live.generation)
            };
            self.host.prepare(&doc.root).map_err(Error::Invalid)?;
            if !skip_validation {
                self.validate_node(&doc.root, None)
                    .map_err(Error::Invalid)?;
            }
            let mut live = self.live.write();
            ensure_idle(&live)?;
            if live.generation != generation {
                // The definition changed while it was being checked.
                continue;
            }
            reset(&mut live);
            // Completed items show their earlier status and do not run again.
            live.nodes = progress
                .iter()
                .filter(|(id, _)| live.item_paths.contains_key(id))
                .filter_map(|(id, progress)| Some((*id, progress.done.clone()?)))
                .collect();
            live.progress = progress;
            live.state.status = RunStatus::Running;
            live.validate_edits = !skip_validation;
            live.cancel = parent.child_token();
            return Ok((doc.root.id, live.cancel.clone()));
        }
    }

    async fn run_end_area(&self, root: Uuid, cancel: &CancellationToken) -> Result<(), Failure> {
        let end = {
            let live = self.live.read();
            live.doc
                .root
                .items
                .iter()
                .filter(|node| {
                    node.kind == "container.endArea"
                        && node.enabled
                        && !live.nodes.contains_key(&node.id)
                })
                .map(|node| node.id)
                .collect::<Vec<_>>()
        };
        for id in end {
            self.run_node(id, Some(root), false, cancel).await?;
        }
        Ok(())
    }

    fn validate_node(&self, node: &Node, target: Option<&Node>) -> Result<(), String> {
        let target = target_scope(node, target);
        if node.enabled {
            let registry = self.registry();
            validate_workflow(node, &registry)?;
            if node.kind == "container.linkedTemplate" {
                validate_link(node, node.items.len())?;
            }
            if !self.builtin(&node.kind) {
                self.host
                    .validate(&snapshot(node, target, &registry))
                    .map_err(|error| format!("{} ({}): {error}", node.kind, node.id))?;
            }
            if let Some(predicate) = node.params.get("expression")
                && node.kind == "container.conditional"
            {
                self.host.validate(&predicate_node(node.id, predicate))?;
            }
            for child in node.children() {
                self.validate_node(child, target)?;
            }
        }
        Ok(())
    }

    fn builtin(&self, kind: &str) -> bool {
        self.traits(kind).container || matches!(kind, "utility.wait" | "condition.loopCount")
    }

    fn publish(&self, id: Uuid, status: NodeStatus, attempt: u16, error: Option<String>) {
        let state = NodeState {
            error,
            ..NodeState::new(status, attempt)
        };
        self.publish_state(id, &state);
    }

    fn publish_state(&self, id: Uuid, state: &NodeState) {
        self.live.write().nodes.insert(id, state.clone());
        self.host.node_changed(id, state);
    }

    fn run_node<'a>(
        &'a self,
        id: Uuid,
        owner: Option<Uuid>,
        observe: bool,
        parent: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<NodeStatus, Failure>> {
        Box::pin(async move {
            let cancel = parent.child_token();
            let registry = self.registry();
            let node = {
                let mut live = self.live.write();
                if live.active.contains_key(&id)
                    || cancel.is_cancelled()
                    || live
                        .first_parent
                        .get(&id)
                        .is_some_and(|first| *first != owner)
                {
                    return Ok(NodeStatus::Skipped);
                }
                let Some(located) = live
                    .item_paths
                    .get(&id)
                    .and_then(|path| locate(&live.doc.root, path))
                else {
                    return Ok(NodeStatus::Skipped);
                };
                if located.parent != owner {
                    return Ok(NodeStatus::Skipped);
                }
                let node = snapshot(located.node, located.target, &registry);
                if node.enabled
                    && let Some(outcome) = Self::done_before(&live, id)
                {
                    live.first_parent.insert(id, owner);
                    return outcome;
                }
                if node.enabled {
                    live.first_parent.insert(id, owner);
                    live.active.insert(id, cancel.clone());
                }
                node
            };
            if !node.enabled || cancel.is_cancelled() {
                let status = if node.enabled {
                    NodeStatus::Skipped
                } else {
                    NodeStatus::Disabled
                };
                self.publish(id, status, 0, None);
                self.live.write().active.remove(&id);
                return Ok(status);
            }
            let result = self
                .run_observed(&node, owner.filter(|_| observe), &cancel)
                .await;
            self.record_done(id, &result);
            self.live.write().active.remove(&id);
            result
        })
    }

    async fn run_observed(
        &self,
        node: &Node,
        scope: Option<Uuid>,
        cancel: &CancellationToken,
    ) -> Result<NodeStatus, Failure> {
        if self.traits(&node.kind).repeats && node.params.contains_key("count") {
            let total = self.host.numeric(node, "count").map_err(|message| {
                self.publish(node.id, NodeStatus::Failed, 0, Some(message.clone()));
                Failure {
                    message,
                    behavior: node.error_behavior,
                }
            })?;
            if total > 1.0 {
                return self.repeat(node, scope, total, cancel).await;
            }
        }
        self.run_once(node, scope, None, cancel).await
    }

    /// Run an item `total` times. Flips, dithers and autofocus happen between the repetitions.
    async fn repeat(
        &self,
        node: &Node,
        scope: Option<Uuid>,
        total: f64,
        cancel: &CancellationToken,
    ) -> Result<NodeStatus, Failure> {
        let mut single = node.clone();
        single.params.insert("count".into(), 1.into());
        let (completed, error) = self.repetitions(node.id);
        let mut failure = error.map(|message| Failure {
            message,
            behavior: ErrorBehavior::Continue,
        });
        let mut index = f64::from(completed);
        if index >= total {
            // The daemon stopped between the last repetition and the end of the item.
            self.publish(node.id, NodeStatus::Finished, 1, None);
        }
        while index < total {
            index += 1.0;
            let step = Repetition { index, total };
            match self.run_once(&single, scope, Some(step), cancel).await {
                Ok(NodeStatus::Finished) => self.record_repetition(node.id, None),
                Ok(status) => return Ok(status),
                Err(error) if error.behavior == ErrorBehavior::Continue => {
                    self.record_repetition(node.id, Some(&error.message));
                    failure = Some(error);
                    if index < total && pause(cancel, Duration::from_millis(250)).await {
                        self.publish(node.id, NodeStatus::Skipped, 0, None);
                        return Ok(NodeStatus::Skipped);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let Some(failure) = failure else {
            return Ok(NodeStatus::Finished);
        };
        self.publish(
            node.id,
            NodeStatus::Failed,
            node.attempts,
            Some(failure.message.clone()),
        );
        Err(failure)
    }

    async fn run_once(
        &self,
        node: &Node,
        scope: Option<Uuid>,
        step: Option<Repetition>,
        cancel: &CancellationToken,
    ) -> Result<NodeStatus, Failure> {
        let Some(scope) = scope else {
            return self.attempt(node, None, step, cancel).await;
        };
        let failed = |failure: Failure| {
            self.publish(
                node.id,
                NodeStatus::Failed,
                0,
                Some(failure.message.clone()),
            );
            failure
        };
        self.triggers(scope, node, Phase::Before, cancel)
            .await
            .map_err(failed)?;
        // Again: the triggers take minutes, in which the weather can turn.
        self.gate(node, cancel).await.map_err(failed)?;
        if cancel.is_cancelled() {
            self.publish(node.id, NodeStatus::Skipped, 0, None);
            return Ok(NodeStatus::Skipped);
        }
        let state = self.attempt(node, Some(scope), step, cancel).await?;
        if state == NodeStatus::Finished {
            self.triggers(scope, node, Phase::After, cancel)
                .await
                .map_err(failed)?;
        }
        Ok(state)
    }

    async fn attempt(
        &self,
        node: &Node,
        scope: Option<Uuid>,
        step: Option<Repetition>,
        cancel: &CancellationToken,
    ) -> Result<NodeStatus, Failure> {
        for attempt in 1..=node.attempts {
            if attempt > 1
                && scope.is_some()
                && let Err(failure) = self.gate(node, cancel).await
            {
                let message = Some(failure.message.clone());
                self.publish(node.id, NodeStatus::Failed, attempt, message);
                return Err(failure);
            }
            let mut running = NodeState::new(NodeStatus::Running, attempt);
            if node.kind == "utility.wait" {
                running.detail = node
                    .params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
            } else if let Some(Repetition { index, total }) = step {
                running.detail = Some(format!("{index}/{total}"));
            }
            self.publish_state(node.id, &running);
            let result = self.execute(node, cancel).await;
            if cancel.is_cancelled() {
                let error = self.host.unclean_cancel(node.id);
                let status = if error.is_some() {
                    NodeStatus::Failed
                } else {
                    NodeStatus::Skipped
                };
                self.publish(node.id, status, attempt, error);
                return Ok(NodeStatus::Skipped);
            }
            if let Err(ExecutionError::Step(original)) = &result
                && let Some(scope) = scope
                && let Err(recovery) = self.triggers(scope, node, Phase::Failed, cancel).await
            {
                let message = format!("{original}; recovery failed: {}", recovery.message);
                self.publish(node.id, NodeStatus::Failed, attempt, Some(message.clone()));
                return Err(Failure {
                    message,
                    behavior: recovery.behavior,
                });
            }
            match result {
                Ok(()) => {
                    // The item as a whole is still running until its last repetition.
                    if step.is_none_or(|step| step.index >= step.total) {
                        self.publish(node.id, NodeStatus::Finished, attempt, None);
                    }
                    return Ok(NodeStatus::Finished);
                }
                Err(ExecutionError::Skipped) => {
                    self.publish(node.id, NodeStatus::Skipped, attempt, None);
                    return Ok(NodeStatus::Skipped);
                }
                Err(ExecutionError::Child(failure)) => {
                    self.publish(
                        node.id,
                        NodeStatus::Failed,
                        attempt,
                        Some(failure.message.clone()),
                    );
                    return Err(failure);
                }
                Err(ExecutionError::Step(message)) if attempt == node.attempts => {
                    self.publish(node.id, NodeStatus::Failed, attempt, Some(message.clone()));
                    return Err(Failure {
                        message,
                        behavior: node.error_behavior,
                    });
                }
                Err(_) => {
                    if pause(cancel, Duration::from_millis(250)).await {
                        self.publish(node.id, NodeStatus::Skipped, attempt, None);
                        return Ok(NodeStatus::Skipped);
                    }
                }
            }
        }
        Err(Failure {
            message: "no execution attempts configured".into(),
            behavior: node.error_behavior,
        })
    }

    async fn execute(&self, node: &Node, cancel: &CancellationToken) -> Result<(), ExecutionError> {
        match node.kind.as_str() {
            "utility.saveSequence" => self
                .host
                .save_definition(node, self.authored_tree(), cancel)
                .await
                .map_err(Into::into),
            "utility.messageBox" => {
                if !self.host.confirm_continue(node, cancel).await? && !cancel.is_cancelled() {
                    self.stop();
                }
                Ok(())
            }
            "utility.wait" => {
                let seconds = self.host.numeric(node, "durationS")?;
                let duration = Duration::try_from_secs_f64(seconds)
                    .ok()
                    .filter(|value| *value <= MAX_WAIT)
                    .ok_or("wait time is out of range")?;
                pause(cancel, duration).await;
                Ok(())
            }
            kind if self.traits(kind).container => self.container(node, cancel).await,
            _ => self
                .host
                .instruction(node, cancel)
                .await
                .map_err(Into::into),
        }
    }

    async fn container(
        &self,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), ExecutionError> {
        if node.kind == "container.linkedTemplate" {
            let live = self.live.read();
            let length = live
                .item_paths
                .get(&node.id)
                .and_then(|path| locate(&live.doc.root, path))
                .map_or(0, |located| located.node.items.len());
            validate_link(node, length)?;
        }
        let (mut iteration, started, resumed) = self.enter(node.id);
        // The branch was already decided when a run goes on inside it.
        if !resumed
            && node.kind == "container.conditional"
            && let Some(predicate) = node.params.get("expression")
            && !self
                .host
                .condition(&predicate_node(node.id, predicate))
                .await?
        {
            self.mark_pending_skipped(node.id);
            return Err(ExecutionError::Skipped);
        }
        let mut fresh = false;
        let mut rapid = 0;
        let mut delay = Duration::ZERO;
        while !cancel.is_cancelled() && self.conditions(node, iteration, true, started).await? {
            if !delay.is_zero()
                && (pause(cancel, delay).await
                    || !self.conditions(node, iteration, true, started).await?)
            {
                break;
            }
            if fresh {
                self.reset_children(node.id);
                self.record_iteration(node.id, iteration);
            }
            let iteration_started = Instant::now();
            let branch = cancel.child_token();
            let execution = self.children(node, &branch);
            let watchdog = self.watchdog(node, iteration, started);
            tokio::pin!(execution, watchdog);
            let ran_all = tokio::select! {
                result = &mut execution => result?,
                result = &mut watchdog => {
                    branch.cancel();
                    execution.await?;
                    result?;
                    false
                }
            };
            if !ran_all
                || self.traits(&node.kind).dynamic_children
                || node.kind == "container.conditional"
                || !self.has_conditions(node.id)
            {
                break;
            }
            iteration += 1;
            fresh = true;
            delay = repeat_delay(&mut rapid, iteration_started.elapsed());
        }
        self.mark_pending_skipped(node.id);
        Ok(())
    }

    fn reset_children(&self, parent: Uuid) {
        let mut live = self.live.write();
        live.forget_children(parent);
        let items = subtree_items(&live, parent);
        for (id, _) in items {
            if !live.active.contains_key(&id) {
                live.nodes.remove(&id);
            }
        }
    }

    fn mark_pending_skipped(&self, parent: Uuid) {
        let changed = {
            let mut live = self.live.write();
            let mut changed = Vec::new();
            for (id, enabled) in subtree_items(&live, parent) {
                if live.nodes.contains_key(&id) || live.active.contains_key(&id) {
                    continue;
                }
                let status = if enabled {
                    NodeStatus::Skipped
                } else {
                    NodeStatus::Disabled
                };
                let state = NodeState::new(status, 0);
                live.nodes.insert(id, state.clone());
                live.record(id, |progress| progress.done = Some(state.clone()));
                changed.push((id, state));
            }
            changed
        };
        for (id, state) in changed {
            self.host.node_changed(id, &state);
        }
    }

    async fn children(
        &self,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Result<bool, ExecutionError> {
        let dynamic = self.traits(&node.kind).dynamic_children;
        let mut visited = HashSet::new();
        let mut generation = None;
        let mut remaining = VecDeque::new();
        let parallel = if node.kind == "container.parallel" {
            MAX_PARALLEL
        } else {
            1
        };
        loop {
            {
                let live = self.live.read();
                if generation != Some(live.generation) {
                    remaining.clear();
                    if let Some(current) = live
                        .item_paths
                        .get(&node.id)
                        .and_then(|path| locate(&live.doc.root, path))
                    {
                        if dynamic && generation.is_none() {
                            visited.extend(
                                current
                                    .node
                                    .items
                                    .iter()
                                    .map(|item| item.id)
                                    .filter(|id| live.emitted.contains(id)),
                            );
                        }
                        remaining.extend(
                            current
                                .node
                                .items
                                .iter()
                                .map(|item| item.id)
                                .filter(|id| !visited.contains(id)),
                        );
                    }
                    generation = Some(live.generation);
                }
            }
            if cancel.is_cancelled() {
                return Ok(true);
            }
            if remaining.is_empty() {
                if !dynamic || !self.emit_next(node, cancel).await? {
                    return Ok(true);
                }
                // Reload the tree so concurrent live edits keep their normal ordering.
                let live = self.live.read();
                visited.retain(|id| live.item_paths.contains_key(id));
                continue;
            }
            let pending = remaining
                .drain(..remaining.len().min(parallel))
                .collect::<Vec<_>>();
            visited.extend(pending.iter().copied());
            let batch_token = cancel.child_token();
            let batch = stream::iter(pending)
                .map(|id| self.child(node, id, &batch_token))
                .buffer_unordered(MAX_PARALLEL);
            tokio::pin!(batch);
            let mut outcome = Ok(true);
            while let Some(result) = batch.next().await {
                match result {
                    Ok(false) if outcome.is_ok() => {
                        batch_token.cancel();
                        outcome = Ok(false);
                    }
                    Err(error) if outcome.is_ok() => {
                        batch_token.cancel();
                        outcome = Err(error);
                    }
                    _ => {}
                }
            }
            if !outcome? {
                return Ok(false);
            }
        }
    }

    async fn child(
        &self,
        parent: &Node,
        id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<bool, ExecutionError> {
        match self.run_node(id, Some(parent.id), true, cancel).await {
            Ok(_) => Ok(true),
            Err(failure) => match failure.behavior {
                // The end area is already the destination of a jump to the end.
                ErrorBehavior::SkipToEnd if self.within_end_area(parent.id) => Ok(true),
                ErrorBehavior::Abort | ErrorBehavior::SkipToEnd => {
                    Err(ExecutionError::Child(failure))
                }
                ErrorBehavior::Continue => Ok(true),
                ErrorBehavior::SkipContainer => Ok(false),
            },
        }
    }

    fn within_end_area(&self, id: Uuid) -> bool {
        let live = self.live.read();
        let Some(path) = live.item_paths.get(&id) else {
            return false;
        };
        (0..=path.len()).any(|depth| {
            locate(&live.doc.root, &path[..depth])
                .is_some_and(|located| located.node.kind == "container.endArea")
        })
    }

    async fn conditions(
        &self,
        node: &Node,
        iteration: u64,
        include_counter: bool,
        started: Runtime,
    ) -> Result<bool, String> {
        let conditions = self.attached_conditions(node.id);
        for condition in conditions.iter().filter(|node| node.enabled) {
            let accepted = if condition.kind == "condition.loopCount" {
                !include_counter || self.count_allows(condition, iteration)?
            } else {
                self.host
                    .scoped_condition(condition, started.elapsed())
                    .await?
            };
            if !accepted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn count_allows(&self, condition: &Node, iteration: u64) -> Result<bool, String> {
        if let Some(count) = condition
            .params
            .get("count")
            .and_then(serde_json::Value::as_u64)
        {
            return Ok(iteration < count);
        }
        let count = self.host.numeric(condition, "count")?;
        if count.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&count) {
            return Err("loop count requires a non-negative integer".into());
        }
        Ok(u32::try_from(iteration).is_ok_and(|value| f64::from(value) < count))
    }

    async fn watchdog(&self, node: &Node, iteration: u64, started: Runtime) -> Result<(), String> {
        loop {
            sleep(Duration::from_secs(1)).await;
            if !self.conditions(node, iteration, false, started).await? {
                return Ok(());
            }
        }
    }

    async fn triggers(
        &self,
        scope: Uuid,
        item: &Node,
        phase: Phase,
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        let mut triggers = self
            .inherited_triggers(scope)
            .into_iter()
            .filter(|node| node.enabled)
            .map(|node| {
                let traits = self.traits(&node.kind);
                (node, traits)
            })
            .collect::<Vec<_>>();
        if phase == Phase::Before {
            triggers.sort_by_key(|(_, traits)| traits.trigger_rank);
        }
        let flip = triggers
            .iter()
            .find(|(_, traits)| traits.meridian_flip)
            .map(|(trigger, traits)| (trigger, *traits));
        let call = TriggerCall {
            item,
            phase,
            flip: flip.map(|(trigger, _)| trigger),
            cancel,
        };
        let mut fired = HashSet::new();
        let mut gated = phase != Phase::Before;
        for (trigger, traits) in &triggers {
            if cancel.is_cancelled() {
                break;
            }
            // Autofocus and centering need the open sky just like the item itself.
            if !gated && !traits.critical {
                gated = true;
                self.gate(item, cancel).await?;
            }
            self.fire(trigger, *traits, &call, &mut fired).await?;
        }
        if phase == Phase::Before
            && !cancel.is_cancelled()
            && let Some((flip, traits)) = flip
            && !fired.contains(&flip.id)
            && triggers.iter().any(|(trigger, _)| trigger.id != flip.id)
        {
            // Autofocus and centering may have consumed the remaining time before transit.
            let call = TriggerCall { flip: None, ..call };
            self.fire(flip, traits, &call, &mut fired).await?;
        }
        Ok(())
    }

    async fn gate(&self, item: &Node, cancel: &CancellationToken) -> Result<(), Failure> {
        self.host
            .gate(item, cancel)
            .await
            .map_err(|message| Failure {
                message,
                behavior: ErrorBehavior::SkipToEnd,
            })
    }

    /// Run one trigger. Only a critical trigger's failure interrupts the item.
    async fn fire(
        &self,
        trigger: &Node,
        traits: ItemTraits,
        call: &TriggerCall<'_>,
        fired: &mut HashSet<Uuid>,
    ) -> Result<(), Failure> {
        let result = if traits.stages == Stages::None {
            self.host
                .trigger(trigger, call.item, call.phase, call.flip, call.cancel)
                .await
        } else {
            let result = self.workflow(trigger, traits, call).await;
            if !matches!(result, Ok(false)) {
                fired.insert(trigger.id);
            }
            result.map(|_| ())
        };
        let Err(message) = result else {
            return Ok(());
        };
        if call.cancel.is_cancelled() {
            return Ok(());
        }
        self.publish(trigger.id, NodeStatus::Failed, 0, Some(message.clone()));
        if traits.critical {
            Err(Failure {
                message,
                behavior: ErrorBehavior::SkipToEnd,
            })
        } else {
            Ok(())
        }
    }

    /// Run the stages of a due trigger. Returns whether the trigger was due.
    async fn workflow(
        &self,
        trigger: &Node,
        traits: ItemTraits,
        call: &TriggerCall<'_>,
    ) -> Result<bool, String> {
        if !self
            .host
            .workflow_due(trigger, call.item, call.phase, call.cancel)
            .await?
        {
            return Ok(false);
        }
        self.reset_children(trigger.id);
        self.publish(trigger.id, NodeStatus::Running, 1, None);
        let mut stages = self.stage_ids(trigger.id).into_iter();
        match traits.stages {
            Stages::Around => {
                if let Some(first) = stages.next() {
                    self.run_stage(trigger.id, first, call.cancel).await?;
                }
                if !call.cancel.is_cancelled()
                    && self
                        .host
                        .staged_action(trigger, call.item, call.phase, call.flip, call.cancel)
                        .await?
                {
                    for stage in stages {
                        self.run_stage(trigger.id, stage, call.cancel).await?;
                    }
                }
            }
            Stages::Custom | Stages::None => {
                for stage in stages {
                    self.run_stage(trigger.id, stage, call.cancel).await?;
                }
            }
        }
        self.mark_pending_skipped(trigger.id);
        let status = if call.cancel.is_cancelled() {
            NodeStatus::Skipped
        } else {
            NodeStatus::Finished
        };
        self.publish(trigger.id, status, 1, None);
        Ok(true)
    }

    async fn run_stage(
        &self,
        trigger: Uuid,
        stage: Uuid,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.run_node(stage, Some(trigger), false, cancel)
            .await
            .map(|_| ())
            .map_err(|failure| failure.message)
    }

    fn stage_ids(&self, trigger: Uuid) -> Vec<Uuid> {
        let live = self.live.read();
        live.item_paths
            .get(&trigger)
            .and_then(|path| locate(&live.doc.root, path))
            .filter(|located| located.node.enabled)
            .map_or_else(Vec::new, |located| {
                located.node.items.iter().map(|stage| stage.id).collect()
            })
    }

    fn attached_conditions(&self, id: Uuid) -> Vec<Node> {
        let registry = self.registry();
        let live = self.live.read();
        let Some(located) = live
            .item_paths
            .get(&id)
            .and_then(|path| locate(&live.doc.root, path))
        else {
            return Vec::new();
        };
        located
            .node
            .conditions
            .iter()
            .map(|condition| snapshot(condition, located.target, &registry))
            .collect()
    }

    fn inherited_triggers(&self, id: Uuid) -> Vec<Node> {
        let registry = &self.registry();
        let live = self.live.read();
        let Some(path) = live.item_paths.get(&id) else {
            return Vec::new();
        };
        let boundary = path
            .iter()
            .rposition(|step| matches!(step, PathStep::Trigger(_)))
            // A stage does not inherit its own trigger's sources or outer triggers.
            .map_or(0, |index| index + 2);
        (boundary..=path.len())
            .rev()
            .filter_map(|depth| locate(&live.doc.root, &path[..depth]))
            .flat_map(|located| {
                located
                    .node
                    .triggers
                    .iter()
                    .map(move |trigger| snapshot(trigger, located.target, registry))
            })
            .collect()
    }

    fn has_conditions(&self, id: Uuid) -> bool {
        let live = self.live.read();
        live.item_paths
            .get(&id)
            .and_then(|path| locate(&live.doc.root, path))
            .is_some_and(|located| {
                located
                    .node
                    .conditions
                    .iter()
                    .any(|condition| condition.enabled)
            })
    }
}

/// Position within an item that repeats; whole numbers.
#[derive(Clone, Copy)]
struct Repetition {
    index: f64,
    total: f64,
}

struct Failure {
    message: String,
    behavior: ErrorBehavior,
}

enum ExecutionError {
    Step(String),
    Child(Failure),
    Skipped,
}

impl From<String> for ExecutionError {
    fn from(message: String) -> Self {
        Self::Step(message)
    }
}

impl From<&str> for ExecutionError {
    fn from(message: &str) -> Self {
        Self::Step(message.into())
    }
}

fn validate_link(node: &Node, child_count: usize) -> Result<(), String> {
    if child_count == 1
        && node
            .params
            .get("templateId")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
            .is_some()
    {
        Ok(())
    } else {
        Err("linked template must be resolved from a saved templateId before execution".into())
    }
}

/// Check the stage layout declared by the trigger's descriptor.
fn validate_workflow(node: &Node, registry: &Registry) -> Result<(), String> {
    let valid = match registry.traits(&node.kind).stages {
        Stages::None => return Ok(()),
        Stages::Custom => {
            if let Some(source) = node.triggers.first()
                && !registry.traits(&source.kind).custom_source
            {
                return Err(format!(
                    "{} cannot be used as a custom trigger source",
                    source.kind
                ));
            }
            node.items.len() == 1
                && ((node.triggers.len() == 1 && !node.params.contains_key("expression"))
                    || (node.triggers.is_empty() && node.params.contains_key("expression")))
        }
        Stages::Around => node.items.len() <= 2 && node.triggers.is_empty(),
    };
    if !valid
        || !node
            .items
            .iter()
            .all(|item| registry.traits(&item.kind).container)
    {
        return Err(format!(
            "invalid trigger workflow {} ({}): the steps of a trigger belong into a container",
            node.kind, node.id
        ));
    }
    Ok(())
}

struct Located<'a> {
    node: &'a Node,
    target: Option<&'a Node>,
    parent: Option<Uuid>,
}

#[derive(Clone, Copy)]
enum PathStep {
    Item(usize),
    Trigger(usize),
}

fn locate<'a>(root: &'a Node, path: &[PathStep]) -> Option<Located<'a>> {
    let mut node = root;
    let mut target = target_scope(root, None);
    let mut parent = None;
    for &step in path {
        parent = Some(node.id);
        node = match step {
            PathStep::Item(index) => node.items.get(index)?,
            PathStep::Trigger(index) => node.triggers.get(index)?,
        };
        target = target_scope(node, target);
    }
    Some(Located {
        node,
        target,
        parent,
    })
}

fn parent_id(live: &Live, id: Uuid) -> Option<Uuid> {
    let path = live.item_paths.get(&id)?;
    let (_, ancestors) = path.split_last()?;
    let mut node = &live.doc.root;
    for &step in ancestors {
        node = match step {
            PathStep::Item(index) => node.items.get(index)?,
            PathStep::Trigger(index) => node.triggers.get(index)?,
        };
    }
    Some(node.id)
}

fn item_paths(root: &Node) -> BTreeMap<Uuid, Vec<PathStep>> {
    let mut paths = BTreeMap::new();
    let mut pending = vec![(root, Vec::new())];
    while let Some((node, path)) = pending.pop() {
        pending.extend(node.items.iter().enumerate().map(|(index, child)| {
            let mut child_path = path.clone();
            child_path.push(PathStep::Item(index));
            (child, child_path)
        }));
        pending.extend(node.triggers.iter().enumerate().map(|(index, child)| {
            let mut child_path = path.clone();
            child_path.push(PathStep::Trigger(index));
            (child, child_path)
        }));
        paths.insert(node.id, path);
    }
    paths
}

fn subtree_items(live: &Live, parent: Uuid) -> Vec<(Uuid, bool)> {
    let Some(located) = live
        .item_paths
        .get(&parent)
        .and_then(|path| locate(&live.doc.root, path))
    else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut pending = located.node.items.iter().collect::<Vec<_>>();
    while let Some(node) = pending.pop() {
        items.push((node.id, node.enabled));
        if node.enabled {
            pending.extend(&node.items);
        }
    }
    items
}

fn target_scope<'a>(node: &'a Node, target: Option<&'a Node>) -> Option<&'a Node> {
    if node.kind == "container.deepSkyObject" {
        Some(node)
    } else {
        target
    }
}

fn predicate_node(id: Uuid, expression: &serde_json::Value) -> Node {
    Node {
        id,
        kind: "condition.loopWhile".into(),
        params: [("expression".into(), expression.clone())]
            .into_iter()
            .collect(),
        ..Node::default()
    }
}

fn snapshot(node: &Node, target: Option<&Node>, registry: &Registry) -> Node {
    let traits = registry.traits(&node.kind);
    let mut snapshot = Node {
        id: node.id,
        kind: node.kind.clone(),
        enabled: node.enabled,
        error_behavior: node.error_behavior,
        attempts: node.attempts,
        params: node.params.clone(),
        items: Vec::new(),
        conditions: Vec::new(),
        triggers: if traits.stages == Stages::Custom {
            node.triggers
                .iter()
                .map(|source| snapshot(source, target, registry))
                .collect()
        } else {
            Vec::new()
        },
    };
    if let Some(target) = target {
        if traits.inherits_target
            && !snapshot.params.contains_key("target")
            && let Some(coordinates) = target.params.get("target")
        {
            snapshot.params.insert("target".into(), coordinates.clone());
        }
        if traits.inherits_target_name
            && !snapshot.params.contains_key("targetName")
            && let Some(name) = target.params.get("name")
        {
            snapshot.params.insert("targetName".into(), name.clone());
        }
        // A frame of this target carries its coordinates too. A frame with a name of its own shows
        // something else.
        if traits.inherits_target_name
            && snapshot.params.get("targetName") == target.params.get("name")
            && let Some(coordinates) = target.params.get("target")
        {
            snapshot.params.insert("target".into(), coordinates.clone());
        }
    }
    snapshot
}

fn ensure_idle(live: &Live) -> Result<(), Error> {
    if live.state.status == RunStatus::Running {
        Err(Error::Running)
    } else {
        Ok(())
    }
}

fn reset(live: &mut Live) {
    live.progress.clear();
    live.state.error = None;
    live.state.status = RunStatus::Ready;
    live.nodes.clear();
    live.active.clear();
    live.first_parent.clear();
    live.cancel = CancellationToken::new();
}

async fn pause(cancel: &CancellationToken, duration: Duration) -> bool {
    tokio::select! {
        () = sleep(duration) => false,
        () = cancel.cancelled() => true,
    }
}

fn repeat_delay(rapid: &mut u8, elapsed: Duration) -> Duration {
    if elapsed >= Duration::from_millis(100) {
        *rapid = 0;
    } else {
        *rapid = (*rapid + 1).min(10);
    }
    if *rapid == 10 {
        Duration::from_millis(250).saturating_sub(elapsed)
    } else {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{ChildList, Destination, Edit, NodePatch};
    use serde_json::{Value, json};
    use tokio::sync::mpsc::{self, UnboundedSender};

    #[test]
    fn rapid_repeats_are_paced_until_one_iteration_takes_longer() {
        let mut rapid = 0;
        let fast = Duration::from_millis(40);
        for _ in 0..9 {
            assert_eq!(repeat_delay(&mut rapid, fast), Duration::ZERO);
        }
        for _ in 0..3 {
            assert_eq!(repeat_delay(&mut rapid, fast), Duration::from_millis(210));
        }
        assert_eq!(
            repeat_delay(&mut rapid, Duration::from_millis(100)),
            Duration::ZERO
        );
        assert_eq!(repeat_delay(&mut rapid, fast), Duration::ZERO);
        assert_eq!(rapid, 1);
    }

    struct Mock {
        started: UnboundedSender<(Uuid, Value)>,
    }

    impl Host for Mock {
        fn instruction<'a>(
            &'a self,
            node: &'a Node,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.started
                    .send((
                        node.id,
                        node.params.get("value").cloned().unwrap_or_default(),
                    ))
                    .unwrap();
                match node.kind.as_str() {
                    "test.hold" => cancel.cancelled().await,
                    "test.fail" => return Err("mock failure".into()),
                    _ => {}
                }
                Ok(())
            })
        }

        fn condition<'a>(&'a self, node: &'a Node) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move {
                Ok(node.params.get("expression").and_then(Value::as_str) != Some("false"))
            })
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

        fn validate(&self, node: &Node) -> Result<(), String> {
            if node.kind.starts_with("test.") {
                Ok(())
            } else {
                Err(node.kind.clone())
            }
        }
    }

    #[tokio::test]
    async fn applies_live_edits_only_to_unstarted_actions() {
        let mut root = Node::new("container.sequential");
        let mut active = Node::new("test.hold");
        active.params.insert("value".into(), json!(1));
        let active_id = active.id;
        let next = Node::new("test.record");
        let next_id = next.id;
        root.items.extend([active, next]);
        let (started, mut observed) = mpsc::unbounded_channel();
        let engine =
            Arc::new(Sequencer::new(SequenceDoc::new(root), Arc::new(Mock { started })).unwrap());
        let cancel = CancellationToken::new();
        let task = {
            let engine = Arc::clone(&engine);
            tokio::spawn(async move { engine.run(false, &cancel).await.unwrap() })
        };
        assert_eq!(observed.recv().await, Some((active_id, json!(1))));
        let original = engine.state().structure_revision;
        let patch = |value| NodePatch {
            params: Some([("value".into(), json!(value))].into_iter().collect()),
            ..NodePatch::default()
        };
        let (_, updated) = engine
            .edit(Some(&original), Edit::Patch(active_id, patch(2)))
            .unwrap();
        assert!(matches!(
            engine.edit(Some(&original), Edit::Patch(next_id, patch(3))),
            Err(Error::Edit(editor::EditError::Stale))
        ));
        engine
            .edit(Some(&updated), Edit::Patch(next_id, patch(4)))
            .unwrap();
        engine.skip(active_id).unwrap();
        assert_eq!(observed.recv().await, Some((next_id, json!(4))));
        assert_eq!(task.await.unwrap(), RunStatus::Finished);
        assert_eq!(
            engine.node_state(active_id).unwrap().status,
            NodeStatus::Skipped
        );
        assert_eq!(
            engine.node_state(next_id).unwrap().status,
            NodeStatus::Finished
        );
        assert!(observed.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_false_conditional_marks_its_pending_items_skipped() {
        let mut root = Node::new("container.conditional");
        root.params.insert("expression".into(), json!("false"));
        let pending = Node::new("test.record");
        let pending_id = pending.id;
        let root_id = root.id;
        root.items.push(pending);
        let (started, mut observed) = mpsc::unbounded_channel();
        let engine = Sequencer::new(SequenceDoc::new(root), Arc::new(Mock { started })).unwrap();
        assert_eq!(
            engine.run(true, &CancellationToken::new()).await.unwrap(),
            RunStatus::Finished
        );
        assert_eq!(
            engine.node_state(root_id).unwrap().status,
            NodeStatus::Skipped
        );
        assert_eq!(
            engine.node_state(pending_id).unwrap().status,
            NodeStatus::Skipped
        );
        assert!(observed.try_recv().is_err());
    }

    #[tokio::test]
    async fn nested_failure_can_skip_acquisition_and_execute_the_end_area() {
        let mut root = Node::new("container.root");
        let mut target = Node::new("container.targetArea");
        target.error_behavior = ErrorBehavior::Continue;
        target.attempts = 2;
        let mut failing = Node::new("test.fail");
        failing.error_behavior = ErrorBehavior::SkipToEnd;
        let failure_id = failing.id;
        target.items.extend([failing, Node::new("test.record")]);
        let marker = Node::new("test.record");
        let marker_id = marker.id;
        let mut end = Node::new("container.endArea");
        end.items.push(marker);
        root.items.extend([target, end]);
        let (started, mut observed) = mpsc::unbounded_channel();
        let engine = Sequencer::new(SequenceDoc::new(root), Arc::new(Mock { started })).unwrap();
        assert_eq!(
            engine.run(false, &CancellationToken::new()).await.unwrap(),
            RunStatus::Failed
        );
        assert_eq!(observed.try_recv().unwrap().0, failure_id);
        assert_eq!(observed.try_recv().unwrap().0, marker_id);
        assert!(observed.try_recv().is_err());
        assert_eq!(engine.state().error.as_deref(), Some("mock failure"));
    }

    #[tokio::test]
    async fn a_failed_step_skips_its_target_and_runs_the_next_one() {
        let mut failing = Node::new("test.fail");
        failing.error_behavior = ErrorBehavior::SkipContainer;
        let failure_id = failing.id;
        let mut first = Node::new("container.sequential");
        first.items.extend([failing, Node::new("test.record")]);
        let marker = Node::new("test.record");
        let marker_id = marker.id;
        let mut second = Node::new("container.sequential");
        second.items.push(marker);
        let mut area = Node::new("container.targetArea");
        area.items.extend([first, second]);
        let mut root = Node::new("container.root");
        root.items.push(area);
        let (started, mut observed) = mpsc::unbounded_channel();
        let engine = Sequencer::new(SequenceDoc::new(root), Arc::new(Mock { started })).unwrap();
        engine.run(false, &CancellationToken::new()).await.unwrap();
        assert_eq!(observed.try_recv().unwrap().0, failure_id);
        assert_eq!(observed.try_recv().unwrap().0, marker_id);
        assert!(observed.try_recv().is_err());
        assert_eq!(
            engine.node_state(failure_id).unwrap().status,
            NodeStatus::Failed
        );
    }

    #[tokio::test]
    async fn repeats_with_attempts_and_continues_after_configured_failure() {
        let mut root = Node::new("container.sequential");
        let mut count = Node::new("condition.loopCount");
        count.params.insert("count".into(), json!(2));
        root.conditions.push(count);
        let mut failing = Node::new("test.fail");
        failing.attempts = 2;
        failing.error_behavior = ErrorBehavior::Continue;
        let failing_id = failing.id;
        let marker = Node::new("test.record");
        let marker_id = marker.id;
        root.items.extend([failing, marker]);
        let (started, mut observed) = mpsc::unbounded_channel();
        let engine = Sequencer::new(SequenceDoc::new(root), Arc::new(Mock { started })).unwrap();
        let status = engine.run(false, &CancellationToken::new()).await.unwrap();
        assert_eq!(status, RunStatus::Finished);
        for id in [
            failing_id, failing_id, marker_id, failing_id, failing_id, marker_id,
        ] {
            assert_eq!(observed.try_recv().unwrap().0, id);
        }
        assert!(observed.try_recv().is_err());
        let state = engine.node_state(failing_id).unwrap();
        assert_eq!(state.status, NodeStatus::Failed);
        assert_eq!(state.attempt, 2);
    }

    #[test]
    fn tree_moves_preserve_identity_and_failed_edits_are_atomic() {
        let mut root = Node::new("container.sequential");
        let mut branch = Node::new("container.sequential");
        let child = Node::new("test.record");
        let child_id = child.id;
        let branch_id = branch.id;
        let root_id = root.id;
        branch.items.push(child);
        root.items.push(branch);
        let mut doc = SequenceDoc::new(root);
        let initial = doc.revision().unwrap();
        let dest = |parent| Destination {
            parent,
            list: ChildList::Items,
            index: None,
        };
        assert!(matches!(
            editor::apply(
                &mut doc,
                Some(&initial),
                Edit::Move(branch_id, dest(child_id))
            ),
            Err(editor::EditError::Cycle)
        ));
        assert_eq!(doc.revision().unwrap(), initial);
        let (id, revision) = editor::apply(
            &mut doc,
            Some(&initial),
            Edit::Move(child_id, dest(root_id)),
        )
        .unwrap();
        assert_eq!(id, child_id);
        let (copy, _) = editor::apply(
            &mut doc,
            Some(&revision),
            Edit::Duplicate(id, dest(branch_id)),
        )
        .unwrap();
        assert_ne!(copy, id);
        let decoded = SequenceDoc::from_json(&doc.to_json().unwrap()).unwrap();
        assert_eq!(decoded, doc);
    }
}
