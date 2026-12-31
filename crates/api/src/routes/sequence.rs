// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Active sequence lifecycle, tree editing, and the instruction catalogue.

mod dome;
mod drift;
mod flats;
mod flip;
mod focus;
mod gate;
mod host;
mod library;
mod observatory;
mod peer;
mod plugin;
mod profile;
mod recovery;
mod resume;
mod scheduler;
mod script;
mod symbols;
mod target;
mod templates;
mod timing;
mod twilight;
mod variables;

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, extract::State as CoreState};
use ferrosky_app::{
    CoreHandle,
    jobs::{JobError, JobOutcome, JobSpec, ResourceId},
};
use ferrosky_core::error::ErrorKind;
use ferrosky_proto::{InstanceRole, Job, Problem, ProblemCode, Scope, coord::CoordKind};
use ferrosky_sequencer::{
    Node, SequenceDoc,
    advice::{self, Advice},
    editor::{ChildList, Destination, Edit, EditError, NodePatch},
    registry::{ItemType, Registry},
    runtime::{Error, NodeState, RunStatus, SequenceNodeEvent, Sequencer, State},
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::extract::{IfMatch, Json, Path, PreferWait};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};

const RESOURCE: ResourceId = ResourceId("sequencer");

/// Per-router state for the daemon's loaded sequence and sequence library.
#[derive(Clone)]
pub(crate) struct SequenceApi(Arc<Inner>);

struct Inner {
    runner: Sequencer,
    host: Arc<host::AppHost>,
    admission: Mutex<()>,
    store: ferrosky_sequencer::store::SequenceStore,
    resume: resume::ResumeStore,
}

/// Refuse while a sequence runs.
pub(super) fn ensure_idle(core: &CoreHandle) -> ApiResult<()> {
    if let Some(id) = core.jobs().holder(&RESOURCE) {
        return Err(ApiProblem::new(
            ProblemCode::SequenceRunning,
            "a sequence is already running",
        )
        .with_reason("sequence-running", &[])
        .with("blockingJobId", id));
    }
    Ok(())
}

impl SequenceApi {
    pub(crate) fn new(core: &CoreHandle) -> Self {
        let registry = Registry::builtin();
        let host = Arc::new(host::AppHost::with_registry(core.clone(), &registry));
        let api = Self(Arc::new(Inner {
            runner: Sequencer::empty(host.clone()).with_registry(Arc::clone(&registry)),
            host,
            admission: Mutex::new(()),
            store: ferrosky_sequencer::store::SequenceStore::new(core.paths().sequences.clone()),
            resume: resume::ResumeStore::new(core),
        }));
        api.0.host.plugins.attach(&api.0);
        follow_group(&api, core);
        api
    }

    /// The catalogue with the items of the plugins that are installed now, which the runner
    /// uses from here on.
    fn catalogue(&self) -> Arc<Registry> {
        let registry = Arc::new(plugin::catalogue(&self.0.host.core));
        self.0.runner.set_registry(Arc::clone(&registry));
        registry
    }

    fn edit(&self, condition: &IfMatch, edit: Edit) -> ApiResult<Response> {
        let _admission = self.0.admission.lock();
        if self.0.host.profile_authorization.protects_definition()
            && self.0.host.core.jobs().holder(&RESOURCE).is_some()
        {
            return Err(ApiProblem::new(
                ProblemCode::SequenceRunning,
                "the administrator-authorized sequence definition is in use",
            )
            .with_reason("sequence-definition-locked", &[]));
        }
        self.catalogue();
        let (id, structure_revision) = self
            .0
            .runner
            .edit(expected(condition), edit)
            .map_err(|error| sequence_problem(error, &self.0.runner))?;
        self.0
            .host
            .plugins
            .add(&self.0.host.core, &self.0.runner.definition().0.root);
        self.0
            .host
            .core
            .emit_sequence_changed(structure_revision.clone());
        Ok(tagged(
            Json(EditResult {
                id,
                structure_revision: structure_revision.clone(),
            }),
            &structure_revision,
        ))
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(untagged)]
enum LoadRequest {
    Document(SequenceDoc),
    Stored(StoredSequence),
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct StoredSequence {
    /// Saved sequence to load.
    id: Uuid,
}

#[derive(Default, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct StartSequence {
    /// Skip the preliminary checks. Each instruction still runs its own checks.
    skip_validation: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct InsertNode {
    /// Which collection of the parent to modify.
    #[serde(default)]
    list: ChildList,
    /// Zero-based index. Omit to append.
    index: Option<usize>,
    /// New item and descendants. The server assigns their IDs.
    node: Node,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NodeId {
    /// Sequence node ID.
    id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct NodeView {
    /// Current definition.
    node: Node,
    /// Latest execution status, if the node has been reached.
    state: Option<NodeState>,
}

/// Statuses of all nodes the run has reached.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct NodeStates {
    /// The run state at the same moment.
    #[serde(flatten)]
    run: State,
    /// Position in the event stream: newer `sequence.*` events may change these statuses.
    last_seq: u64,
    /// Latest status per node, in no particular order. A node without an entry was not reached.
    nodes: Vec<SequenceNodeEvent>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct EditResult {
    /// ID of the edited node. Insert and duplicate return a fresh ID.
    id: Uuid,
    /// Revision after the edit.
    structure_revision: String,
}

/// Status of the running or loaded imaging sequence.
#[utoipa::path(get, path = "/sequencer/state", operation_id = "getSequencerState", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Run state and structure revision", body = State)))]
async fn get_state(Extension(api): Extension<SequenceApi>) -> Json<State> {
    Json(api.0.runner.state())
}

/// The loaded sequence with all its instructions.
#[utoipa::path(get, path = "/sequencer/tree", operation_id = "getSequencerTree", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Loaded sequence definition", body = SequenceDoc,
        headers(("ETag" = String, description = "Definition revision")))))]
async fn get_tree(Extension(api): Extension<SequenceApi>) -> Response {
    // The revision is cached with the shared definition: no copy or hash per request.
    let (tree, revision) = api.0.runner.definition();
    tagged(Json(&*tree), &revision)
}

/// Likely mistakes in the loaded sequence. They do not keep it from starting.
#[utoipa::path(get, path = "/sequencer/advice", operation_id = "getSequenceAdvice", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "What to look at before the start", body = Vec<Advice>)))]
async fn get_advice(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> Json<Vec<Advice>> {
    let (tree, _) = api.0.runner.definition();
    Json(advice::advise(&tree.root, advice_facts(&core)))
}

fn advice_facts(core: &CoreHandle) -> advice::Facts {
    use ferrosky_equipment::AlignmentMode;
    let profile = core.profiles().active();
    let settings = &profile.settings;
    let mount = core
        .equipment()
        .mount()
        .filter(|mount| mount.is_connected())
        .map(|mount| mount.state());
    let german = mount.as_ref().is_some_and(|state| {
        state
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.alignment_mode == AlignmentMode::GermanPolar)
    });
    advice::Facts {
        // The leader of a group flips the mount for its followers.
        flips: german && core.coord().role() != InstanceRole::Follower,
        flip_window: mount.is_some_and(|state| state.device.backend == "sim")
            || (settings.telescope.flip_earliest_minutes.is_some()
                && settings.telescope.flip_latest_minutes.is_some()),
        dome_closes_over_mount: settings.devices.dome.device_id.is_some()
            && settings.dome_safety.close_on_unsafe
            && !settings.dome_safety.park_mount_before_closing,
    }
}

/// Load a definition and resolve its linked templates from the library.
#[utoipa::path(post, path = "/sequencer/load", operation_id = "loadSequence", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(("If-Match" = Option<String>, Header, description = "Expected active definition revision")),
    request_body = LoadRequest,
    responses(
        (status = 200, description = "New active definition", body = State,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 409, description = "A sequence is running", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid sequence", body = Problem, content_type = "application/problem+json")
    ))]
async fn load(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
    condition: IfMatch,
    Json(request): Json<LoadRequest>,
) -> ApiResult<Response> {
    let document = match request {
        LoadRequest::Document(document) => document,
        LoadRequest::Stored(request) => library::load_saved(&api, request.id).await?,
    };
    let document = templates::materialize(&api.0.store, document).await?;
    let _admission = api.0.admission.lock();
    ensure_idle(&core)?;
    api.0
        .runner
        .load_if_match(expected(&condition), document)
        .map_err(|error| sequence_problem(error, &api.0.runner))?;
    let state = api.0.runner.state();
    let revision = state.structure_revision.clone();
    core.emit_sequence_changed(revision.clone());
    core.emit_sequence_state(state.status);
    Ok(tagged(Json(state), &revision))
}

/// Start the loaded imaging sequence.
#[utoipa::path(post, path = "/sequencer/start", operation_id = "startSequence", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = StartSequence,
    responses(
        (status = 200, description = "Finished run when waiting", body = Job),
        (status = 202, description = "Sequence job accepted", body = Job),
        (status = 409, description = "A sequence is running", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Preflight validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn start(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
    principal: crate::auth::Principal,
    wait: PreferWait,
    Json(request): Json<StartSequence>,
) -> ApiResult<Response> {
    let job = launch(&api, &core, Start::Loaded(request), |switches| {
        if switches {
            crate::auth::require(Scope::Admin)(&principal)?;
        }
        Ok(())
    })?;
    tell_group(&core, CoordKind::SequenceStart);
    Ok(job_response(&core, job, wait).await)
}

/// What the `sequence.run` job runs.
enum Start {
    /// The loaded sequence from its beginning.
    Loaded(StartSequence),
    /// An interrupted run from where it was.
    Resume(Arc<resume::Stored>),
}

/// Start a sequence as the `sequence.run` job. `authorize` is told whether the
/// sequence switches profiles (which needs the admin scope).
fn launch(
    api: &SequenceApi,
    core: &CoreHandle,
    start: Start,
    authorize: impl FnOnce(bool) -> ApiResult<()>,
) -> ApiResult<ferrosky_app::jobs::JobSnapshot> {
    let api = api.clone();
    let admission = api.clone();
    let job = {
        let _admission = admission.0.admission.lock();
        ensure_idle(core)?;
        let definition = match &start {
            Start::Loaded(_) => api.0.runner.definition().0,
            Start::Resume(stored) => Arc::new(stored.document().clone()),
        };
        let switches = profile::switches(&definition.root);
        authorize(!switches.is_empty())?;
        let registry = api.catalogue();
        if let Start::Resume(_) = &start {
            api.0
                .runner
                .load(SequenceDoc::clone(&definition))
                .map_err(|error| sequence_problem(error, &api.0.runner))?;
            let state = api.0.runner.state();
            core.emit_sequence_changed(state.structure_revision);
            core.emit_sequence_state(state.status);
        }
        // Before the checks, so that nobody stops a plugin between them and the run.
        let hold = plugin::Hold::new(&api.0.host, &definition.root);
        let skip_validation = match &start {
            Start::Loaded(request) => request.skip_validation,
            Start::Resume(stored) => stored.skip_validation(),
        };
        if !skip_validation {
            plugin::preflight(core, &api.0.runner.authored_tree().root)?;
        }
        // An interrupted run is checked once its equipment is connected again.
        if let Start::Loaded(_) = &start
            && !skip_validation
        {
            api.0
                .runner
                .validate_start()
                .map_err(|error| sequence_problem(error, &api.0.runner))?;
        }
        admission.0.host.profile_authorization.set(switches);
        core.jobs()
            .spawn(
                JobSpec {
                    kind: "sequence.run",
                    resources: vec![RESOURCE],
                    preempt: false,
                },
                move |ctx| async move {
                    let _hold = hold;
                    api.0.host.core.activity().sequence_started(&definition);
                    let runner = &api.0.runner;
                    let result = run(&api, &start, skip_validation, &registry, &ctx).await;
                    api.0.host.profile_authorization.clear();
                    let result = match result {
                        Ok(result) => result,
                        Err(refusal) => {
                            // Clients show the offer again.
                            api.0.host.core.emit_sequence_state(runner.state().status);
                            return refusal.outcome();
                        }
                    };
                    match result {
                        Ok(RunStatus::Finished) => JobOutcome::Succeeded(json!(runner.state())),
                        Ok(RunStatus::Stopped) => JobOutcome::Cancelled,
                        Ok(_) => failure(
                            runner
                                .state()
                                .error
                                .unwrap_or_else(|| "sequence failed".into()),
                        ),
                        Err(error) => failure(error.to_string()),
                    }
                },
            )
            .map_err(|error| {
                admission.0.host.profile_authorization.clear();
                match &error {
                    JobError::ResourceBusy { blocking_job, .. } => ApiProblem::new(
                        ProblemCode::SequenceRunning,
                        "a sequence is already running",
                    )
                    .with("blockingJobId", blocking_job)
                    .with_reason("sequence-running", &[]),
                    JobError::ShuttingDown | JobError::PeerReadOnly { .. } => {
                        ApiProblem::from(error)
                    }
                }
            })?
    };
    Ok(job)
}

/// Run the loaded sequence and keep its progress stored. An interrupted run first gets its
/// equipment back.
async fn run(
    api: &SequenceApi,
    start: &Start,
    skip_validation: bool,
    registry: &Registry,
    ctx: &ferrosky_app::jobs::JobCtx,
) -> Result<Result<RunStatus, Error>, resume::Refusal> {
    let (started_at, progress) = match start {
        Start::Loaded(_) => {
            api.0.host.variables.restore_next(BTreeMap::new());
            (api.0.host.core.clock().now(), BTreeMap::new())
        }
        Start::Resume(stored) => {
            resume::prepare(&api.0.host, stored, registry, ctx).await?;
            if ctx.token.is_cancelled() {
                return Ok(Ok(RunStatus::Stopped));
            }
            (stored.started_at(), stored.progress().clone())
        }
    };
    let done = ferrosky_core::CancellationToken::new();
    // The run is polled first, so that its checks come before the first file.
    let (result, ()) = tokio::join!(
        biased;
        async {
            let result = api
                .0
                .runner
                .run_from(progress, skip_validation, &ctx.token)
                .await;
            done.cancel();
            result
        },
        resume::keep_stored(api, started_at, &done),
    );
    if let Ok(status) = &result {
        resume::run_ended(api, *status).await;
    }
    Ok(result)
}

/// A leader with `followGroupSequence` tells its followers that its sequence started or
/// stopped (`scope: "group"`).
fn tell_group(core: &CoreHandle, kind: CoordKind) {
    let coord = core.coord();
    if coord.role() == InstanceRole::Leader
        && coord
            .policies()
            .is_some_and(|policies| policies.follow_group_sequence)
    {
        coord.notify(kind, json!({ "scope": "group" }));
    }
}

/// Cancel the running sequence job, if any.
fn stop_run(core: &CoreHandle, api: &SequenceApi) {
    let _admission = api.0.admission.lock();
    if let Some(id) = core.jobs().holder(&RESOURCE) {
        let _ = core.jobs().cancel(id);
    }
}

/// Carry out what the group asks of the local sequence: stop it (`safetyUnsafe`, a lost
/// leader under `onLeaderLost = "abort"`, the leader's stop under `followGroupSequence`) or
/// start the loaded sequence with the leader's.
fn follow_group(api: &SequenceApi, core: &CoreHandle) {
    use ferrosky_app::coord::GroupAction;
    use tokio::sync::broadcast::error::RecvError;
    if core.coord().role() == InstanceRole::Standalone {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mut actions = core.coord().group_actions();
    let shutdown = core.shutdown_token();
    let api = api.clone();
    let core = core.clone();
    runtime.spawn(async move {
        loop {
            let action = tokio::select! {
                () = shutdown.cancelled() => break,
                action = actions.recv() => action,
            };
            match action {
                Ok(GroupAction::StopSequence { abort }) => {
                    tracing::info!(abort, "the group stops the local sequence");
                    stop_run(&core, &api);
                }
                Ok(GroupAction::StartSequence) => {
                    if core.jobs().holder(&RESOURCE).is_some() {
                        continue;
                    }
                    // A group start never authorizes a profile switch.
                    if !profile::switches(&api.0.runner.definition().0.root).is_empty() {
                        tracing::warn!(
                            "a group start cannot run a sequence that switches profiles"
                        );
                        continue;
                    }
                    let started =
                        launch(&api, &core, Start::Loaded(StartSequence::default()), |_| {
                            Ok(())
                        });
                    match started {
                        Ok(job) => {
                            tracing::info!(job = %job.id, "the group started the local sequence");
                        }
                        Err(problem) => {
                            tracing::warn!(
                                ?problem,
                                "the group could not start the local sequence"
                            );
                        }
                    }
                }
                Ok(GroupAction::AbortExposure | GroupAction::AdoptTarget(_))
                | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}

fn failure(message: String) -> JobOutcome {
    JobOutcome::Failed {
        kind: ErrorKind::Conflict,
        message,
        extra: serde_json::Map::new(),
    }
}

/// Stop the running imaging sequence.
#[utoipa::path(post, path = "/sequencer/stop", operation_id = "stopSequence", tag = "sequencer",
    security(("bearer" = ["control"])),
    responses((status = 204, description = "Cancellation requested")))]
async fn stop(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> StatusCode {
    stop_run(&core, &api);
    tell_group(&core, CoordKind::SequenceStop);
    StatusCode::NO_CONTENT
}

/// Reset the progress of the loaded sequence so that it can run again.
#[utoipa::path(post, path = "/sequencer/reset", operation_id = "resetSequence", tag = "sequencer",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Runtime status cleared"),
        (status = 409, description = "A sequence is running", body = Problem, content_type = "application/problem+json")
    ))]
async fn reset(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> ApiResult<StatusCode> {
    let _admission = api.0.admission.lock();
    ensure_idle(&core)?;
    api.0
        .runner
        .reset()
        .map_err(|error| sequence_problem(error, &api.0.runner))?;
    core.emit_sequence_state(RunStatus::Ready);
    Ok(StatusCode::NO_CONTENT)
}

/// Skip a running sequence instruction.
#[utoipa::path(post, path = "/sequencer/skip", operation_id = "skipSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])), request_body = NodeId,
    responses(
        (status = 204, description = "Active branch cancellation requested"),
        (status = 409, description = "Node is not executing", body = Problem, content_type = "application/problem+json")
    ))]
async fn skip(
    Extension(api): Extension<SequenceApi>,
    Json(request): Json<NodeId>,
) -> ApiResult<StatusCode> {
    api.0
        .runner
        .skip(request.id)
        .map_err(|error| sequence_problem(error, &api.0.runner))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Statuses of all steps, for a client that joins a running sequence.
#[utoipa::path(get, path = "/sequencer/nodes", operation_id = "listSequenceNodeStates", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Run state and the latest status of every node reached", body = NodeStates)))]
async fn list_node_states(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> Json<NodeStates> {
    // Taken first: an event that arrives in between is applied twice, never lost.
    let last_seq = core.journal().last_seq();
    let (run, nodes) = api.0.runner.node_states();
    Json(NodeStates {
        run,
        last_seq,
        nodes,
    })
}

/// One instruction or container of the loaded sequence with its status.
#[utoipa::path(get, path = "/sequencer/nodes/{id}", operation_id = "getSequenceNode", tag = "sequencer",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Node ID")),
    responses(
        (status = 200, description = "Definition and optional run status", body = NodeView,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 404, description = "Node not found", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let (node, revision, state) = api.0.runner.node(id).ok_or_else(|| missing_node(id))?;
    Ok(tagged(Json(NodeView { node, state }), &revision))
}

/// Change settings of one sequence instruction.
#[utoipa::path(patch, path = "/sequencer/nodes/{id}", operation_id = "patchSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Node ID"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    request_body = NodePatch,
    responses(
        (status = 200, description = "Edited node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json")
    ))]
async fn patch_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(patch): Json<NodePatch>,
) -> ApiResult<Response> {
    api.edit(&condition, Edit::Patch(id, patch))
}

/// Replace one sequence instruction or container.
#[utoipa::path(put, path = "/sequencer/nodes/{id}", operation_id = "replaceSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Node ID, which the replacement keeps"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    request_body = Node,
    responses(
        (status = 200, description = "Replaced node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 404, description = "Node not found", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid definition", body = Problem, content_type = "application/problem+json")
    ))]
async fn replace_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(node): Json<Node>,
) -> ApiResult<Response> {
    api.edit(&condition, Edit::Replace(id, node))
}

/// Remove an instruction or container from the sequence.
#[utoipa::path(delete, path = "/sequencer/nodes/{id}", operation_id = "deleteSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Node ID"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    responses(
        (status = 200, description = "Removed node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
) -> ApiResult<Response> {
    api.edit(&condition, Edit::Remove(id))
}

/// Add an instruction, trigger or condition to a sequence container.
#[utoipa::path(post, path = "/sequencer/nodes/{id}/children", operation_id = "insertSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Parent node ID"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    request_body = InsertNode,
    responses(
        (status = 200, description = "Inserted node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json")
    ))]
async fn insert_node(
    Extension(api): Extension<SequenceApi>,
    Path(parent): Path<Uuid>,
    condition: IfMatch,
    Json(request): Json<InsertNode>,
) -> ApiResult<Response> {
    api.edit(
        &condition,
        Edit::Insert(
            Destination {
                parent,
                list: request.list,
                index: request.index,
            },
            request.node,
        ),
    )
}

/// Move a sequence instruction to another place.
#[utoipa::path(post, path = "/sequencer/nodes/{id}/move", operation_id = "moveSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Node ID"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    request_body = Destination,
    responses(
        (status = 200, description = "Moved node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json")
    ))]
async fn move_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(destination): Json<Destination>,
) -> ApiResult<Response> {
    api.edit(&condition, Edit::Move(id, destination))
}

/// Copy a sequence instruction or container.
#[utoipa::path(post, path = "/sequencer/nodes/{id}/duplicate", operation_id = "duplicateSequenceNode", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Node ID"),
        ("If-Match" = Option<String>, Header, description = "Expected definition revision")
    ),
    request_body = Destination,
    responses(
        (status = 200, description = "Duplicate node and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json")
    ))]
async fn duplicate_node(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(destination): Json<Destination>,
) -> ApiResult<Response> {
    api.edit(&condition, Edit::Duplicate(id, destination))
}

/// Reset the status of one sequence instruction so that it runs again.
#[utoipa::path(post, path = "/sequencer/nodes/{id}/reset-status", operation_id = "resetSequenceNodeStatus", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Node ID")),
    responses((status = 204, description = "Node run status cleared")))]
async fn reset_node_status(
    Extension(api): Extension<SequenceApi>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if api.0.runner.definition().0.root.find(id).is_none() {
        return Err(missing_node(id));
    }
    api.0
        .runner
        .reset_node(id)
        .map_err(|error| sequence_problem(error, &api.0.runner))?;
    Ok(StatusCode::NO_CONTENT)
}

/// List the instructions, triggers and conditions that can be used in a sequence.
#[utoipa::path(get, path = "/sequencer/item-types", operation_id = "listSequenceItemTypes", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Types, parameters and execution support", body = [ItemType])))]
async fn list_types(Extension(api): Extension<SequenceApi>) -> Json<Vec<ItemType>> {
    Json(api.catalogue().list().cloned().collect())
}

/// Parameters and defaults of one sequence instruction type.
#[utoipa::path(get, path = "/sequencer/item-types/{kind}", operation_id = "getSequenceItemType", tag = "sequencer",
    security(("bearer" = ["read"])),
    params(("kind" = String, Path, description = "Stable sequence type discriminator")),
    responses(
        (status = 200, description = "Type and schema", body = ItemType),
        (status = 404, description = "Type not found", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_type(
    Extension(api): Extension<SequenceApi>,
    Path(kind): Path<String>,
) -> ApiResult<Json<ItemType>> {
    api.catalogue()
        .get(&kind)
        .cloned()
        .map(Json)
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::NotFound, "unknown sequence item type")
                .with_reason("sequence-item-type-unknown", &[])
        })
}

fn tagged(body: impl IntoResponse, revision: &str) -> Response {
    let mut response = body.into_response();
    response
        .headers_mut()
        .insert(header::ETAG, IfMatch::etag_header(revision));
    response
}

fn expected(condition: &IfMatch) -> Option<&str> {
    condition.0.as_deref().filter(|value| *value != "*")
}

fn missing_node(id: Uuid) -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, format!("unknown sequence node {id}"))
        .with_reason("sequence-node-unknown", &[("id", id.to_string())])
}

fn document_problem(error: &ferrosky_sequencer::DocumentError) -> ApiProblem {
    ApiProblem::validation_one("/root", error.to_string())
}

fn sequence_problem(error: Error, runner: &Sequencer) -> ApiProblem {
    match error {
        Error::Running => ApiProblem::new(ProblemCode::SequenceRunning, error.to_string())
            .with_reason("sequence-running", &[]),
        Error::Inactive(_) => ApiProblem::new(ProblemCode::InvalidState, error.to_string())
            .with_reason("sequence-inactive", &[]),
        Error::Invalid(message) => ApiProblem::validation_one("/root", message),
        Error::Document(error) => document_problem(&error),
        Error::Edit(EditError::Stale) => {
            ApiProblem::new(ProblemCode::PreconditionFailed, error.to_string())
                .with_reason("etag-mismatch", &[])
                .with("currentEtag", runner.state().structure_revision)
        }
        Error::Edit(EditError::Unknown(id)) => missing_node(id),
        Error::Edit(_) => ApiProblem::validation_one("/root", error.to_string()),
    }
}

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/sequencer/state" => get_state, Scope::Read);
    let table = route!(table, GET "/sequencer/tree" => get_tree, Scope::Read);
    let table = route!(table, GET "/sequencer/advice" => get_advice, Scope::Read);
    let table = route!(table, POST "/sequencer/load" => load, Scope::Control);
    let table = route!(table, POST "/sequencer/start" => start, Scope::Control);
    let table = route!(table, POST "/sequencer/stop" => stop, Scope::Control);
    let table = route!(table, POST "/sequencer/reset" => reset, Scope::Control);
    let table = route!(table, POST "/sequencer/skip" => skip, Scope::Control);
    let table = route!(table, GET "/sequencer/nodes" => list_node_states, Scope::Read);
    let table = route!(table, GET "/sequencer/nodes/{id}" => get_node, Scope::Read);
    let table = route!(table, PATCH "/sequencer/nodes/{id}" => patch_node, Scope::Control);
    let table = route!(table, PUT "/sequencer/nodes/{id}" => replace_node, Scope::Control);
    let table = route!(table, DELETE "/sequencer/nodes/{id}" => delete_node, Scope::Control);
    let table = route!(table, POST "/sequencer/nodes/{id}/children" => insert_node, Scope::Control);
    let table = route!(table, POST "/sequencer/nodes/{id}/move" => move_node, Scope::Control);
    let table =
        route!(table, POST "/sequencer/nodes/{id}/duplicate" => duplicate_node, Scope::Control);
    let table = route!(table, POST "/sequencer/nodes/{id}/reset-status" => reset_node_status, Scope::Control);
    let table = route!(table, GET "/sequencer/item-types" => list_types, Scope::Read);
    let table = route!(table, GET "/sequencer/item-types/{kind}" => get_type, Scope::Read);
    table
        .merge(library::routes())
        .merge(target::routes())
        .merge(resume::routes())
        .with_body_limit(8 * 1024 * 1024)
}

#[derive(OpenApi)]
#[openapi(paths(
    get_state,
    get_tree,
    get_advice,
    load,
    start,
    stop,
    reset,
    skip,
    list_node_states,
    get_node,
    patch_node,
    replace_node,
    delete_node,
    insert_node,
    move_node,
    duplicate_node,
    reset_node_status,
    list_types,
    get_type
))]
struct RuntimeDoc;

pub(super) struct Doc;

impl Doc {
    pub(super) fn openapi() -> utoipa::openapi::OpenApi {
        let mut doc = RuntimeDoc::openapi();
        doc.merge(library::Doc::openapi());
        doc.merge(target::Doc::openapi());
        doc.merge(resume::Doc::openapi());
        doc
    }
}
