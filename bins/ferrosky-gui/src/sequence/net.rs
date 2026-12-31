// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Daemon requests of the sequence editor, executed on the desktop's Tokio runtime.

use std::collections::HashMap;

use ferrosky_client::{Client, ClientError, SequenceEditResult, VersionedSequence};
use ferrosky_nina_import::{ImportResult, files::ImportRequest};
use ferrosky_proto::{JobState, ProblemCode, SequenceResumeOffer, Uuid};
use ferrosky_sequencer::{
    SequenceDoc,
    advice::Advice,
    build::{ExposurePlan, SequenceSpec},
    editor::Edit,
    registry::{ItemType, Registry},
    runtime::{NodeState, RunStatus, State},
    store::{Collection, StoredEntry},
};
use serde_json::Value;

use super::history::Step;
use crate::i18n::tr;
use crate::network::Target;

/// The active document paired with the revision checked on load.
pub(crate) struct Append {
    pub(super) document: SequenceDoc,
    pub(super) source: Option<Uuid>,
    pub(super) title: String,
    pub(super) invalid: String,
}

/// One operation submitted by the panel to the network runtime.
#[allow(
    clippy::large_enum_variant,
    reason = "one request per user action, moved once to the runtime"
)]
pub(crate) enum Request {
    Night(crate::scheduler::Request),
    Reports(crate::nights::Request),
    LoadNight {
        etag: String,
        name: String,
    },
    Refresh {
        known_tree: Option<String>,
        library: bool,
        starting: Option<Uuid>,
        /// Read the statuses of all steps: the panel joins a run it has not followed.
        statuses: bool,
    },
    /// Load a library entry as the active definition.
    Load {
        collection: Collection,
        id: Uuid,
        name: String,
        etag: String,
    },
    /// Load a document built in the editor (new sequence, N.I.N.A. import).
    LoadDocument {
        document: Box<SequenceDoc>,
        name: String,
        etag: String,
    },
    Start {
        expected_revision: String,
    },
    Stop,
    /// Continue the run that a restart of the daemon interrupted.
    Resume,
    /// Forget the interrupted run.
    DiscardResume,
    /// Skip the active branch of a running node.
    Skip(Uuid),
    /// Apply one tree edit and read back the definition.
    Edit {
        edit: Edit,
        etag: String,
        step: Step,
    },
    /// Read the run status of one node.
    Node(Uuid),
    /// Catalogue name search for the builder.
    Search(String),
    /// Catalogue name search for Add target, correlated to its picker.
    TargetSearch(crate::targets::Search),
    /// Save into a library collection; `id` replaces an existing entry.
    Save {
        collection: Collection,
        id: Option<Uuid>,
        name: String,
        data: Value,
    },
    /// Build a sequence from targets, a plan and options, then load it.
    Build {
        spec: Box<SequenceSpec>,
        append: Option<Box<Append>>,
        name: String,
        etag: String,
    },
    /// Read a N.I.N.A. sequence file on this computer and convert it on the daemon.
    Import(String),
}

/// One daemon reply delivered back to the panel.
#[allow(
    clippy::large_enum_variant,
    reason = "one reply per request, moved once to the UI thread"
)]
pub(crate) enum Update {
    Night(Result<crate::scheduler::Reply, String>),
    Reports(crate::nights::Reply),
    Refresh {
        active: Result<Active, String>,
        library: Option<Result<Library, String>>,
    },
    Command(Result<Command, String>),
    Edited {
        step: Step,
        result: Result<Edited, EditFailure>,
    },
    Node(Uuid, Option<NodeState>),
    /// A `sequence.node` event from the daemon's stream.
    NodeEvent(NodeEvent),
    Search(String, Result<Vec<Target>, String>),
    TargetSearch(u64, Result<Vec<Target>, String>),
    Saved(Result<(Collection, StoredEntry), String>),
    Imported(Result<Box<ImportResult>, String>),
}

/// Payload of a `sequence.node` event.
#[derive(Clone, Debug, serde::Deserialize)]
pub(crate) struct NodeEvent {
    pub(in crate::sequence) id: Uuid,
    pub(in crate::sequence) state: NodeState,
}

pub(crate) struct Active {
    pub(in crate::sequence) state: State,
    pub(in crate::sequence) tree: Result<Option<Box<VersionedSequence<SequenceDoc>>>, String>,
    pub(in crate::sequence) startup: Result<Startup, String>,
    /// Statuses of the steps already reached, when asked for.
    pub(in crate::sequence) statuses: Vec<(Uuid, NodeState)>,
    /// A run that a restart of the daemon interrupted.
    pub(in crate::sequence) resume: Option<SequenceResumeOffer>,
    /// Likely mistakes to look at before the start.
    pub(in crate::sequence) advice: Vec<Advice>,
}

pub(crate) enum Command {
    Loaded {
        state: State,
        name: String,
        /// Saved entry the definition came from, for "Save".
        source: Option<Uuid>,
    },
    Started(Uuid),
    StopRequested,
    /// The interrupted run is being continued, or was discarded.
    ResumeRequested,
}

/// A confirmed edit and the definition after it.
pub(crate) struct Edited {
    pub(in crate::sequence) result: SequenceEditResult,
    pub(in crate::sequence) tree: Box<VersionedSequence<SequenceDoc>>,
}

/// Why the daemon refused an edit.
pub(crate) enum EditFailure {
    /// The definition changed since it was reviewed (412). Carries the current definition.
    Stale(Option<Box<VersionedSequence<SequenceDoc>>>),
    /// The definition is locked while the run is active (409).
    Locked(String),
    /// The edit would make the definition invalid (422 or 400).
    Invalid(String),
    /// Transport or other failure.
    Other(String),
}

#[derive(Default)]
pub(crate) struct Startup {
    pub(in crate::sequence) pending: Option<Uuid>,
    pub(in crate::sequence) error: Option<String>,
}

/// One saved entry in a library list.
#[derive(Clone)]
pub(crate) struct Entry {
    pub(in crate::sequence) id: Uuid,
    pub(in crate::sequence) name: String,
    pub(in crate::sequence) data: Value,
    /// Shipped with the daemon and read-only.
    pub(in crate::sequence) built_in: bool,
}

impl From<StoredEntry> for Entry {
    fn from(entry: StoredEntry) -> Self {
        Self {
            id: entry.id,
            name: entry.name,
            data: entry.data,
            built_in: entry.built_in,
        }
    }
}

/// Library collections and the item catalogue.
pub(crate) struct Library {
    pub(in crate::sequence) sequences: Vec<Entry>,
    pub(in crate::sequence) templates: Vec<Entry>,
    pub(in crate::sequence) targets: Vec<Entry>,
    /// Registry types by kind.
    pub(in crate::sequence) types: HashMap<String, ItemType>,
    /// The same types as a registry, for inline checks of the tree.
    pub(in crate::sequence) registry: Registry,
    /// Exposure-plan presets for the new-sequence flow.
    pub(in crate::sequence) plans: Vec<(Entry, ExposurePlan)>,
}

impl Library {
    async fn fetch(client: &Client) -> Result<Self, String> {
        let legacy_targets = async { Ok(client.targets().await.unwrap_or_default()) };
        let (sequences, templates, targets, types, legacy) = tokio::try_join!(
            client.sequence_library(Collection::Sequences),
            client.sequence_library(Collection::Templates),
            client.sequence_library(Collection::Targets),
            client.sequence_item_types(),
            legacy_targets,
        )
        .map_err(|error| crate::i18n::client_error_text(&error))?;
        // Presets are optional: an older daemon without them still gets the editor.
        let plans = client
            .sequence_plan_presets()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(entry, plan)| (Entry::from(entry), plan))
            .collect();
        Ok(Self::new(
            sequences
                .into_iter()
                .map(Entry::from)
                .map(without_data)
                .collect(),
            templates
                .into_iter()
                .map(Entry::from)
                .map(without_data)
                .collect(),
            targets
                .into_iter()
                .map(Entry::from)
                .chain(legacy.into_iter().filter_map(|target| {
                    let spec = crate::targets::Selection::from_favourite(&target).spec();
                    Some(Entry {
                        id: target.id,
                        name: target.name,
                        data: serde_json::to_value(spec).ok()?,
                        built_in: false,
                    })
                }))
                .collect(),
            types,
            plans,
        ))
    }

    /// Index the fetched types and build the lint registry from them.
    pub(in crate::sequence) fn new(
        sequences: Vec<Entry>,
        templates: Vec<Entry>,
        targets: Vec<Entry>,
        types: Vec<ItemType>,
        plans: Vec<(Entry, ExposurePlan)>,
    ) -> Self {
        let mut registry = Registry::empty();
        for item in &types {
            // A duplicate kind keeps the first registration, as on the daemon.
            let _ = registry.register(item.clone());
        }
        Self {
            sequences,
            templates,
            targets,
            types: types
                .into_iter()
                .map(|item| (item.kind.clone(), item))
                .collect(),
            registry,
            plans,
        }
    }
}

fn without_data(entry: Entry) -> Entry {
    Entry {
        data: Value::Null,
        ..entry
    }
}

impl Request {
    /// Execute the request on the desktop's Tokio runtime.
    #[allow(clippy::too_many_lines, reason = "one arm per request kind")]
    pub(crate) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Night(op) => Update::Night(
                op.execute(client)
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
            ),
            Self::Reports(op) => Update::Reports(op.execute(client).await),
            Self::LoadNight { etag, name } => Update::Command(
                async {
                    let plan = client
                        .scheduler()
                        .build(&ferrosky_scheduler::wire::BuildRequest::default())
                        .await?;
                    let loaded = client.sequencer_load(&plan, Some(&etag)).await?;
                    Ok(Command::Loaded {
                        state: loaded.value,
                        name,
                        source: None,
                    })
                }
                .await
                .map_err(|e: ClientError| crate::i18n::client_error_text(&e)),
            ),
            Self::Refresh {
                known_tree,
                library,
                starting,
                statuses,
            } => {
                let active = refresh(client, known_tree.as_deref(), starting, statuses);
                let (active, library) = tokio::join!(active, async {
                    if library {
                        Some(Library::fetch(client).await)
                    } else {
                        None
                    }
                });
                Update::Refresh { active, library }
            }
            Self::Load {
                collection,
                id,
                name,
                etag,
            } => {
                let result = load(client, collection, id, &etag).await;
                Update::Command(result.map(|state| Command::Loaded {
                    state,
                    name,
                    source: (collection == Collection::Sequences).then_some(id),
                }))
            }
            Self::LoadDocument {
                document,
                name,
                etag,
            } => Update::Command(
                client
                    .sequencer_load(&document, Some(&etag))
                    .await
                    .map(|loaded| Command::Loaded {
                        state: loaded.value,
                        name,
                        source: None,
                    })
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Start { expected_revision } => Update::Command(
                start(client, &expected_revision)
                    .await
                    .map(Command::Started),
            ),
            Self::Stop => Update::Command(
                client
                    .sequencer_stop()
                    .await
                    .map(|()| Command::StopRequested)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Resume => Update::Command(
                client
                    .sequencer_resume(None)
                    .await
                    .map(|_| Command::ResumeRequested)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::DiscardResume => Update::Command(
                client
                    .sequencer_resume_discard()
                    .await
                    .map(|()| Command::ResumeRequested)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Skip(id) => Update::Command(
                client
                    .sequencer_skip(id)
                    .await
                    .map(|()| Command::StopRequested)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Edit { edit, etag, step } => Update::Edited {
                step,
                result: edit_and_read(client, &edit, &etag).await,
            },
            Self::Node(id) => {
                let state = client
                    .sequencer_node(id)
                    .await
                    .ok()
                    .and_then(|view| view.value.state);
                Update::Node(id, state)
            }
            Self::Search(text) => {
                let result =
                    crate::network::search(client, &text, crate::targets::Filter::default())
                        .await
                        .map_err(|error| crate::i18n::client_error_text(&error));
                Update::Search(text, result)
            }
            Self::TargetSearch(request) => {
                let result = crate::network::search(client, &request.query, request.filter)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error));
                Update::TargetSearch(request.id, result)
            }
            Self::Save {
                collection,
                id,
                name,
                data,
            } => {
                let result = match id {
                    Some(id) => {
                        client
                            .sequence_library_replace(collection, id, &name, &data, None)
                            .await
                    }
                    None => {
                        client
                            .sequence_library_create(collection, &name, &data)
                            .await
                    }
                };
                Update::Saved(
                    result
                        .map(|entry| (collection, entry.value))
                        .map_err(|error| crate::i18n::client_error_text(&error)),
                )
            }
            Self::Build {
                spec,
                name,
                etag,
                append,
            } => Update::Command(
                build_and_load(client, &spec, name, &etag, append.map(|a| *a)).await,
            ),
            Self::Import(path) => Update::Imported(import(client, path).await),
        }
    }
}

async fn edit_and_read(client: &Client, edit: &Edit, etag: &str) -> Result<Edited, EditFailure> {
    match client.sequencer_edit(edit, Some(etag)).await {
        Ok(result) => {
            let tree = client
                .sequencer_tree()
                .await
                .map_err(|error| EditFailure::Other(error.to_string()))?;
            Ok(Edited {
                result: result.value,
                tree: Box::new(tree),
            })
        }
        Err(error) => Err(classify(client, &error).await),
    }
}

async fn classify(client: &Client, error: &ClientError) -> EditFailure {
    let message = error
        .problem()
        .map_or_else(|| error.to_string(), problem_message);
    match error.code() {
        Some(ProblemCode::PreconditionFailed) => {
            EditFailure::Stale(client.sequencer_tree().await.ok().map(Box::new))
        }
        Some(ProblemCode::SequenceRunning) => EditFailure::Locked(message),
        Some(ProblemCode::ValidationFailed | ProblemCode::BadRequest | ProblemCode::NotFound) => {
            EditFailure::Invalid(message)
        }
        _ => EditFailure::Other(message),
    }
}

/// Why the daemon refused: every value it names, else the problem itself.
fn problem_message(problem: &ferrosky_proto::Problem) -> String {
    let refused = crate::i18n::refused_values(problem);
    if refused.is_empty() {
        return crate::i18n::problem_text(problem);
    }
    let language = crate::i18n::error_language();
    refused
        .iter()
        .map(|item| crate::i18n::refused_value_text(item, language))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keep the current start and end areas and all stable IDs. The daemon
/// builder assigns fresh IDs to every new panel. Publish in one ETag-guarded load.
pub(super) fn append_targets(current: &mut SequenceDoc, built: SequenceDoc) -> Option<()> {
    let area = "container.targetArea";
    let panels = built.root.items.into_iter().find(|n| n.kind == area)?.items;
    if panels.is_empty() {
        return None;
    }
    current
        .root
        .items
        .iter_mut()
        .find(|n| n.kind == area)?
        .items
        .extend(panels);
    Some(())
}

async fn build_and_load(
    client: &Client,
    spec: &SequenceSpec,
    name: String,
    etag: &str,
    append: Option<Append>,
) -> Result<Command, String> {
    let describe = |error: ClientError| {
        error
            .problem()
            .map_or_else(|| error.to_string(), problem_message)
    };
    let built = client.sequence_build(spec).await.map_err(describe)?;
    let (document, name, source) = if let Some(mut active) = append {
        append_targets(&mut active.document, built).ok_or(active.invalid)?;
        (active.document, active.title, active.source)
    } else {
        (built, name, None)
    };
    let loaded = client
        .sequencer_load(&document, Some(etag))
        .await
        .map_err(describe)?;
    Ok(Command::Loaded {
        state: loaded.value,
        name,
        source,
    })
}

async fn import(client: &Client, path: String) -> Result<Box<ImportResult>, String> {
    let language = crate::i18n::error_language();
    let path = path.trim().trim_matches('"').to_owned();
    if path.is_empty() {
        return Err(language.t("sequence-import-no-path").to_owned());
    }
    let bytes = tokio::fs::read(&path).await.map_err(|error| {
        tr!(
            language,
            "sequence-import-unreadable",
            path = path.as_str(),
            error = error.to_string()
        )
    })?;
    // The simple sequencer and target sets write XML.
    if bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace() && b.is_ascii())
        == Some(&b'<')
    {
        return import_xml(client, &path, bytes).await;
    }
    let source: Value = serde_json::from_slice(&bytes).map_err(|error| {
        tr!(
            language,
            "sequence-import-not-json",
            error = error.to_string()
        )
    })?;
    client
        .sequence_import_nina(&source)
        .await
        .map(Box::new)
        .map_err(|error| crate::i18n::client_error_text(&error))
}

async fn import_xml(
    client: &Client,
    path: &str,
    bytes: Vec<u8>,
) -> Result<Box<ImportResult>, String> {
    let request = ImportRequest {
        file_name: path.to_owned(),
        content: String::from_utf8(bytes)
            .map_err(|_| crate::i18n::reason_text("nina-import-unreadable"))?,
        ..ImportRequest::default()
    };
    client
        .nina_import_preview(&request)
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?
        .sequence
        .map(Box::new)
        .ok_or_else(|| {
            crate::i18n::error_language()
                .t("sequence-import-no-lights")
                .to_owned()
        })
}

async fn refresh(
    client: &Client,
    known_tree: Option<&str>,
    starting: Option<Uuid>,
    statuses: bool,
) -> Result<Active, String> {
    let state = client
        .sequencer_state()
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    let (tree, startup, statuses, resume, advice) = tokio::join!(
        async {
            if known_tree == Some(&state.structure_revision) {
                return Ok(None);
            }
            let tree = client
                .sequencer_tree()
                .await
                .map_err(|error| crate::i18n::client_error_text(&error))?;
            tree.value.validate().map_err(|error| error.to_string())?;
            Ok(Some(Box::new(tree)))
        },
        startup(
            client,
            starting.filter(|_| state.status != RunStatus::Running)
        ),
        async {
            if !statuses || state.status == RunStatus::Ready {
                return Vec::new();
            }
            // Only a display of the past: the events bring what follows.
            match client.sequencer_node_states().await {
                Ok(all) => all.nodes.into_iter().map(|n| (n.id, n.state)).collect(),
                Err(_) => Vec::new(),
            }
        },
        async {
            if state.status == RunStatus::Running {
                return None;
            }
            // Only an offer: a daemon without it still gets the editor.
            client.sequencer_resume_offer().await.ok().flatten()
        },
        async {
            if state.status == RunStatus::Running {
                return Vec::new();
            }
            // An older daemon has none.
            client.sequencer_advice().await.unwrap_or_default()
        },
    );
    Ok(Active {
        state,
        tree,
        startup,
        statuses,
        resume,
        advice,
    })
}

async fn startup(client: &Client, id: Option<Uuid>) -> Result<Startup, String> {
    let Some(id) = id else {
        return Ok(Startup::default());
    };
    match client.job(id).await {
        Ok(job) => Ok(Startup {
            pending: (!job.state.is_terminal()).then_some(id),
            error: job
                .error
                .filter(|_| job.state == JobState::Failed)
                .map(|problem| crate::i18n::problem_text(&problem)),
        }),
        Err(error)
            if matches!(
                error.code(),
                Some(ProblemCode::NotFound | ProblemCode::JobNotFound)
            ) =>
        {
            Ok(Startup::default())
        }
        Err(error) => Err(crate::i18n::client_error_text(&error)),
    }
}

async fn load(
    client: &Client,
    collection: Collection,
    id: Uuid,
    etag: &str,
) -> Result<State, String> {
    if collection == Collection::Sequences {
        return client
            .sequencer_load_saved(id, Some(etag))
            .await
            .map(|loaded| loaded.value)
            .map_err(|error| crate::i18n::client_error_text(&error));
    }
    let entry = client
        .sequence_library_item(collection, id)
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    let document: SequenceDoc =
        serde_json::from_value(entry.value.data).map_err(|error| error.to_string())?;
    document.validate().map_err(|error| error.to_string())?;
    client
        .sequencer_load(&document, Some(etag))
        .await
        .map(|loaded| loaded.value)
        .map_err(|error| crate::i18n::client_error_text(&error))
}

async fn start(client: &Client, revision: &str) -> Result<Uuid, String> {
    let state = client
        .sequencer_state()
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    if state.structure_revision != revision {
        return Err(crate::i18n::error_language()
            .t("sequence-changed-before-start")
            .to_owned());
    }
    client
        .sequencer_start(false, None)
        .await
        .map(|job| job.id)
        .map_err(|error| crate::i18n::client_error_text(&error))
}
