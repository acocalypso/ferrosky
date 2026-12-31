// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence editor: the active definition as an editable tree with a palette of item types, a
//! settings inspector, targets, documents and the daemon-owned run controls.
//!
//! Every change goes through the daemon's editor API with the reviewed revision (`If-Match`),
//! and the editor never keeps a private copy of the document: what is shown is the daemon's
//! definition. While a run is active, edits follow the daemon's live-edit rules: running nodes
//! cannot be changed, other edits are validated like a start and refused with a reason.

mod advice;
mod documents;
mod history;
mod inspector;
mod labels;
mod model;
mod net;
mod palette;
mod progress;
mod resume;
mod targets;
mod tree_view;
mod wizard;

#[cfg(test)]
mod tests;

use crate::theme::components::{Severity, status_text};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use ferrosky_client::VersionedSequence;
use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    Node, SequenceDoc,
    advice::Advice,
    build::TargetSpec,
    editor::{Destination, Edit, NodePatch},
    registry::{Availability, ItemType, LintIssue},
    runtime::{NodeState, NodeStatus, RunStatus, State},
    store::Collection,
};
use serde_json::Value;

use crate::i18n::tr;
use crate::theme::Theme;
use crate::ui_preferences::Language;
use history::{History, Step};
pub(crate) use labels::{GROUP_PREFIX, ITEM_PREFIX};
use model::{Role, Row};
pub(crate) use model::{format_dec, format_ra};
use net::{Command, EditFailure, Library};
pub(crate) use net::{NodeEvent, Request, Update};
pub(crate) use progress::Progress;
use tree_view::{Action, Command as TreeCommand, Payload};

const POLL: Duration = Duration::from_secs(2);
const LIBRARY_RETRY: Duration = Duration::from_secs(10);

/// Width of the palette and inspector columns in the advanced editor.
const PALETTE_WIDTH: f32 = 250.0;
const INSPECTOR_WIDTH: f32 = 340.0;

/// Facts about the definition that decide whether it can start.
#[derive(Default)]
struct Summary {
    title: Option<String>,
    /// Number of nodes below the root.
    count: usize,
    /// At least one enabled item outside the fixed areas.
    active_items: bool,
    /// Enabled kinds the daemon cannot run, with the reason when known.
    unsupported: BTreeMap<String, Option<String>>,
}

impl Summary {
    fn build(root: &Node, types: Option<&HashMap<String, ItemType>>) -> Self {
        let title = root
            .params
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let mut summary = Self {
            title,
            ..Self::default()
        };
        let mut pending: Vec<(&Node, bool)> = vec![(root, root.enabled)];
        while let Some((node, enabled)) = pending.pop() {
            if node.id != root.id {
                summary.count += 1;
            }
            if enabled && node.id != root.id && !model::structural(&node.kind) {
                summary.active_items = true;
            }
            if enabled && let Some(types) = types {
                match types.get(&node.kind).map(|item| &item.availability) {
                    Some(Availability::Available) => {}
                    Some(Availability::Unavailable { reason }) => {
                        summary
                            .unsupported
                            .insert(node.kind.clone(), Some(reason.clone()));
                    }
                    None => {
                        summary.unsupported.insert(node.kind.clone(), None);
                    }
                }
            }
            pending.extend(
                node.items
                    .iter()
                    .chain(&node.conditions)
                    .chain(&node.triggers)
                    .map(|child| (child, enabled && child.enabled)),
            );
        }
        // A root that is itself an instruction counts as runnable work.
        if !root.kind.starts_with("container.") && root.enabled {
            summary.active_items = true;
        }
        summary
    }
}

/// Active pane when the three editor columns do not fit side by side.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Tree,
    Items,
    Inspector,
}

/// Workspace state for a single daemon connection.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent request-in-flight flags of one panel"
)]
pub(super) struct Panel {
    pub(super) night: crate::scheduler::Panel,
    pub(super) reports: crate::nights::Panel,
    active: Option<State>,
    tree: Option<Box<VersionedSequence<SequenceDoc>>>,
    library: Option<Library>,
    summary: Summary,
    rows: Vec<Row>,
    rows_stale: bool,
    language: Language,
    /// Name given when the definition was loaded, valid for that revision.
    label: Option<(String, String)>,
    /// Saved sequence the definition was opened from or saved as.
    source: Option<(Uuid, String)>,
    action_error: Option<String>,
    refresh_error: Option<String>,
    library_error: Option<String>,
    /// Informational message, such as a reload after a stale revision.
    notice: Option<String>,
    /// Daemon refusal of the last edit, with the node it concerned.
    edit_error: Option<(Option<Uuid>, String)>,
    /// The daemon locked the definition for the active run.
    locked: Option<String>,
    refreshing: bool,
    commanding: bool,
    editing: bool,
    pending_target: Option<Uuid>,
    /// Saved targets of the active profile, offered next to the sequence target library.
    favourites: Vec<net::Entry>,
    starting: Option<Uuid>,
    resume: resume::Resume,
    confirm_stop: bool,
    next_poll: Instant,
    library_retry: Instant,
    reload_library: bool,
    selection: Option<Uuid>,
    collapsed: HashSet<Uuid>,
    history: History,
    /// Revision produced by this editor's last edit; any other new revision came from elsewhere.
    own_revision: Option<String>,
    statuses: HashMap<Uuid, NodeState>,
    queried: Option<Uuid>,
    pane: Pane,
    palette: palette::View,
    inspector: Option<inspector::Inspector>,
    targets: targets::Dialog,
    documents: documents::Dialog,
    wizard: wizard::Wizard,
    /// Catalogue findings of the loaded definition by node (wrong list, unknown or missing
    /// parameters), checked locally with the daemon's registry.
    lint: HashMap<Uuid, Vec<LintIssue>>,
    /// Likely mistakes in the loaded sequence, from the daemon.
    advice: Vec<Advice>,
    scroll_to: Option<usize>,
}

impl Default for Panel {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            night: crate::scheduler::Panel::default(),
            reports: crate::nights::Panel::default(),
            active: None,
            tree: None,
            library: None,
            summary: Summary::default(),
            rows: Vec::new(),
            rows_stale: true,
            language: Language::English,
            label: None,
            source: None,
            action_error: None,
            refresh_error: None,
            library_error: None,
            notice: None,
            edit_error: None,
            locked: None,
            refreshing: false,
            commanding: false,
            editing: false,
            pending_target: None,
            favourites: Vec::new(),
            starting: None,
            resume: resume::Resume::default(),
            confirm_stop: false,
            next_poll: now,
            library_retry: now,
            reload_library: false,
            selection: None,
            collapsed: HashSet::new(),
            history: History::default(),
            own_revision: None,
            statuses: HashMap::new(),
            queried: None,
            pane: Pane::Tree,
            palette: palette::View::default(),
            inspector: None,
            targets: targets::Dialog::default(),
            documents: documents::Dialog::default(),
            wizard: wizard::Wizard::default(),
            lint: HashMap::new(),
            advice: Vec::new(),
            scroll_to: None,
        }
    }
}

/// Longest name of a saved sequence, preset or target; the daemon allows 256 bytes.
const MAX_NAME: usize = 120;

/// Why something cannot be done now, in the interface language.
fn blocked(id: &'static str) -> String {
    crate::i18n::error_language().t(id).to_owned()
}

impl Panel {
    /// Bring the next poll forward when the daemon emits a sequence event.
    pub(super) fn poke(&mut self) {
        self.next_poll = Instant::now();
        self.resume.checked = None;
    }

    fn types(&self) -> Option<&HashMap<String, ItemType>> {
        self.library.as_ref().map(|library| &library.types)
    }

    /// Replace the shown definition and keep the run state's revision in step with it.
    fn set_tree(&mut self, tree: Box<VersionedSequence<SequenceDoc>>) {
        if let Some(active) = &mut self.active
            && let Some(revision) = unquote(&tree.etag)
        {
            revision.clone_into(&mut active.structure_revision);
        }
        if let Some(selection) = self.selection
            && tree.value.root.find(selection).is_none()
        {
            self.selection = None;
        }
        self.tree = Some(tree);
        self.rows_stale = true;
    }

    fn resummarize(&mut self) {
        if let Some(tree) = &self.tree {
            self.summary = Summary::build(&tree.value.root, self.types());
            self.lint.clear();
            if let Some(library) = &self.library {
                for issue in library.registry.lint(&tree.value.root) {
                    self.lint.entry(issue.node).or_default().push(issue);
                }
            }
        }
        self.rows_stale = true;
    }

    /// Apply one network reply for the current connection.
    pub(super) fn apply(&mut self, update: Update) {
        match update {
            Update::Night(result) => self.night.apply(result),
            Update::Reports(reply) => self.reports.apply(reply),
            Update::Refresh { active, library } => self.apply_refresh(active, library),
            Update::Command(result) => {
                self.commanding = false;
                self.poke();
                match result {
                    Ok(Command::Loaded {
                        state,
                        name,
                        source,
                    }) => {
                        self.label = Some((state.structure_revision.clone(), name.clone()));
                        self.source = source.map(|id| (id, name.clone()));
                        self.documents.name = name;
                        self.active = Some(state);
                        self.history.clear();
                        self.statuses.clear();
                        self.selection = None;
                        self.collapsed.clear();
                        self.edit_error = None;
                        self.notice = None;
                    }
                    Ok(Command::Started(id)) => {
                        self.starting = Some(id);
                        self.statuses.clear();
                    }
                    Ok(Command::StopRequested | Command::ResumeRequested) => {}
                    Err(error) => self.action_error = Some(error),
                }
            }
            Update::Edited { step, result } => self.apply_edit(step, result),
            Update::Node(id, state) => {
                match state {
                    Some(state) => self.statuses.insert(id, state),
                    None => self.statuses.remove(&id),
                };
            }
            Update::NodeEvent(event) => {
                self.statuses.insert(event.id, event.state);
            }
            Update::Search(query, result) => self.wizard.results(&query, result),
            Update::TargetSearch(id, result) => self.targets.picker.apply(id, result),
            Update::Saved(result) => {
                self.commanding = false;
                match result {
                    Ok((collection, entry)) => {
                        if collection == Collection::Sequences {
                            self.source = Some((entry.id, entry.name.clone()));
                        }
                        if self.documents.page == documents::Page::Save {
                            self.documents.open = false;
                        }
                        self.notice = Some(tr!(
                            self.language,
                            "sequence-saved-notice",
                            name = entry.name.as_str()
                        ));
                        self.reload_library = true;
                    }
                    Err(error) => self.action_error = Some(error),
                }
            }
            Update::Imported(result) => {
                self.documents.importing = false;
                self.documents.imported = Some(result);
            }
        }
    }

    fn apply_refresh(
        &mut self,
        active: Result<net::Active, String>,
        library: Option<Result<Library, String>>,
    ) {
        self.refreshing = false;
        match active {
            Ok(active) => {
                self.refresh_error = None;
                self.resume.offer = active.resume;
                self.advice = active.advice;
                let previous = self.active.as_ref().map(|state| state.status);
                if active.state.status == RunStatus::Running && previous != Some(RunStatus::Running)
                {
                    // A new run: earlier node results no longer apply.
                    self.statuses.clear();
                }
                if active.state.status != RunStatus::Running {
                    self.locked = None;
                }
                if active.state.status == RunStatus::Ready
                    && previous.is_some_and(|status| status != RunStatus::Ready)
                {
                    self.statuses.clear();
                }
                for (id, state) in active.statuses {
                    // An event that arrived meanwhile is newer.
                    self.statuses.entry(id).or_insert(state);
                }
                let revision = active.state.structure_revision.clone();
                self.active = Some(active.state);
                match active.tree {
                    Ok(Some(tree)) => {
                        let external = self.own_revision.as_deref() != Some(revision.as_str())
                            && self.tree.is_some();
                        if external && !self.history.is_empty() {
                            self.history.clear();
                            self.notice = Some(
                                self.language
                                    .t("sequence-history-cleared-external")
                                    .to_owned(),
                            );
                        }
                        self.set_tree(tree);
                        self.resummarize();
                    }
                    Ok(None) => {}
                    Err(error) => self.refresh_error = Some(error),
                }
                match active.startup {
                    Ok(startup) => {
                        self.starting = startup.pending;
                        if startup.error.is_some() {
                            self.action_error = startup.error;
                        }
                    }
                    Err(error) => {
                        self.refresh_error.get_or_insert(error);
                    }
                }
            }
            Err(error) => self.refresh_error = Some(error),
        }
        if let Some(library) = library {
            match library {
                Ok(library) => {
                    self.library = Some(library);
                    self.library_error = None;
                    // A library that changed on the daemon must not discard an open edit.
                    if self.inspector.as_ref().is_none_or(|open| !open.dirty()) {
                        self.inspector = None;
                    }
                    self.resummarize();
                }
                Err(error) => self.library_error = Some(error),
            }
        }
    }

    fn apply_edit(&mut self, step: Step, result: Result<net::Edited, EditFailure>) {
        self.editing = false;
        let target = self.pending_target.take();
        match result {
            Ok(edited) => {
                self.edit_error = None;
                self.own_revision = Some(edited.result.structure_revision.clone());
                let creates = match &step {
                    Step::New(entry) => entry.creates(),
                    Step::Undo => self.history.undo_creates(),
                    Step::Redo => self.history.redo_creates(),
                };
                let consistent =
                    unquote(&edited.tree.etag) == Some(edited.result.structure_revision.as_str());
                let kept = self
                    .history
                    .commit(step, edited.result.id, &edited.tree.value.root);
                if !consistent {
                    // Another change landed between the edit and the read-back.
                    self.history.clear();
                } else if !kept {
                    self.notice = Some(
                        self.language
                            .t("sequence-history-cleared-mismatch")
                            .to_owned(),
                    );
                }
                self.set_tree(edited.tree);
                self.resummarize();
                if creates {
                    self.select(edited.result.id);
                } else if let Some(id) = target
                    && self
                        .tree
                        .as_ref()
                        .is_some_and(|tree| tree.value.root.find(id).is_some())
                {
                    self.select(id);
                }
            }
            Err(EditFailure::Stale(tree)) => {
                self.history.clear();
                self.notice = Some(self.language.t("sequence-edit-stale").to_owned());
                if let Some(tree) = tree {
                    self.set_tree(tree);
                    self.resummarize();
                } else {
                    self.tree = None;
                    self.poke();
                }
                self.inspector = None;
            }
            Err(EditFailure::Locked(message)) => self.locked = Some(message),
            Err(EditFailure::Invalid(message)) => self.edit_error = Some((target, message)),
            Err(EditFailure::Other(message)) => self.action_error = Some(message),
        }
    }

    fn current_tree(&self) -> Option<&VersionedSequence<SequenceDoc>> {
        self.tree.as_deref().filter(|tree| {
            self.active
                .as_ref()
                .is_some_and(|active| tag_matches(&tree.etag, &active.structure_revision))
        })
    }

    fn title(&self) -> Option<&str> {
        self.summary.title.as_deref().or_else(|| {
            let (revision, name) = self.label.as_ref()?;
            self.active
                .as_ref()
                .filter(|active| revision == &active.structure_revision)?;
            Some(name)
        })
    }

    fn refresh(&mut self, include_library: bool) -> Request {
        self.refreshing = true;
        self.next_poll = Instant::now() + POLL;
        self.resume.checked = Some(Instant::now());
        if include_library {
            self.library_retry = Instant::now() + LIBRARY_RETRY;
            self.reload_library = false;
        }
        Request::Refresh {
            known_tree: self
                .tree
                .as_ref()
                .and_then(|tree| unquote(&tree.etag).map(str::to_owned)),
            library: include_library,
            starting: self.starting,
            statuses: self.statuses.is_empty(),
        }
    }

    fn running(&self) -> bool {
        self.starting.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.status == RunStatus::Running)
    }

    /// Whether the active definition may be replaced (load, new, import).
    fn can_replace(&self) -> Result<(), String> {
        if self.running() {
            return Err(blocked("sequence-blocked-running"));
        }
        if self.commanding || self.editing || self.refreshing {
            return Err(blocked("sequence-blocked-waiting"));
        }
        if self.current_tree().is_none() {
            return Err(blocked("sequence-blocked-loading"));
        }
        Ok(())
    }

    /// Whether tree edits can be sent now.
    fn can_edit(&self) -> Result<(), String> {
        if let Some(reason) = &self.locked {
            return Err(tr!(
                crate::i18n::error_language(),
                "sequence-blocked-locked",
                reason = reason.as_str()
            ));
        }
        if self.current_tree().is_none() {
            return Err(blocked("sequence-blocked-loading"));
        }
        if self.library.is_none() {
            return Err(blocked("sequence-blocked-catalogue"));
        }
        if self.editing || self.commanding {
            return Err(blocked("sequence-blocked-waiting"));
        }
        Ok(())
    }

    /// Why a node cannot be changed now, following the live-edit rules.
    fn node_editable(&self, id: Uuid) -> Result<(), String> {
        self.can_edit()?;
        if self
            .statuses
            .get(&id)
            .is_some_and(|state| state.status == NodeStatus::Running)
            && self.running()
        {
            return Err(blocked("sequence-blocked-item-running"));
        }
        Ok(())
    }

    fn commands(&self, id: Uuid) -> Result<Vec<TreeCommand>, String> {
        let running_node = self.running()
            && self
                .statuses
                .get(&id)
                .is_some_and(|state| state.status == NodeStatus::Running);
        if running_node && self.can_edit().is_ok() {
            return Ok(vec![TreeCommand::Skip]);
        }
        self.node_editable(id)?;
        let (Some(tree), Some(types)) = (self.current_tree(), self.types()) else {
            return Ok(Vec::new());
        };
        let root = &tree.value.root;
        let Some(node) = root.find(id) else {
            return Ok(Vec::new());
        };
        if model::structural(&node.kind) {
            return Ok(Vec::new());
        }
        let mut commands = Vec::new();
        for (command, available) in [
            (TreeCommand::MoveUp, model::move_up(root, id).is_some()),
            (TreeCommand::MoveDown, model::move_down(root, id).is_some()),
            (
                TreeCommand::MoveInto,
                model::move_into(root, id, types).is_some(),
            ),
            (TreeCommand::MoveOut, model::move_out(root, id).is_some()),
            (TreeCommand::Duplicate, true),
            (TreeCommand::ToggleEnabled, true),
            (TreeCommand::Delete, true),
        ] {
            if available {
                commands.push(command);
            }
        }
        Ok(commands)
    }

    fn select(&mut self, id: Uuid) {
        self.selection = Some(id);
        self.scroll_to_selection();
        // Reveal it: expand every collapsed ancestor.
        if let Some(tree) = &self.tree {
            for ancestor in model::ancestry(&tree.value.root, id).into_iter().skip(1) {
                if self.collapsed.remove(&ancestor) {
                    self.rows_stale = true;
                }
            }
        }
    }

    fn scroll_to_selection(&mut self) {
        self.scroll_to = self
            .selection
            .and_then(|id| self.rows.iter().position(|row| row.id == id));
    }

    /// Build the request for a new user edit.
    fn edit(&mut self, edit: Edit, label: String) -> Option<Request> {
        self.can_edit().ok()?;
        let tree = self.current_tree()?;
        let entry = history::entry(&tree.value.root, edit.clone(), label)?;
        let etag = tree.etag.clone();
        self.pending_target = Some(edit_target(&edit));
        self.editing = true;
        self.edit_error = None;
        self.notice = None;
        Some(Request::Edit {
            edit,
            etag,
            step: Step::New(Box::new(entry)),
        })
    }

    fn undo(&mut self) -> Option<Request> {
        self.can_edit().ok()?;
        let edit = self.history.undo_edit()?;
        self.replay(edit, Step::Undo)
    }

    fn redo(&mut self) -> Option<Request> {
        self.can_edit().ok()?;
        let edit = self.history.redo_edit()?;
        self.replay(edit, Step::Redo)
    }

    fn replay(&mut self, edit: Edit, step: Step) -> Option<Request> {
        // Inserting next to a running node is allowed; changing the running node is not.
        if !matches!(edit, Edit::Insert(..))
            && let Err(reason) = self.node_editable(edit_target(&edit))
        {
            self.notice = Some(reason);
            return None;
        }
        let etag = self.current_tree()?.etag.clone();
        self.pending_target = Some(edit_target(&edit));
        self.editing = true;
        self.edit_error = None;
        self.notice = None;
        Some(Request::Edit { edit, etag, step })
    }

    fn name_of(&self, id: Uuid) -> String {
        let (Some(tree), Some(types)) = (self.tree.as_ref(), self.types()) else {
            return String::new();
        };
        tree.value
            .root
            .find(id)
            .map_or_default(|node| model::display_name(node, types, self.language))
    }

    /// Turn a tree command into an edit request.
    fn command(&mut self, id: Uuid, command: TreeCommand) -> Option<Request> {
        if let Err(reason) = self.commands(id).and_then(|commands| {
            if commands.contains(&command) {
                Ok(())
            } else {
                Err(String::new())
            }
        }) {
            if !reason.is_empty() {
                self.notice = Some(reason);
            }
            return None;
        }
        let tree = self.current_tree()?;
        let root = &tree.value.root;
        let types = self.types()?;
        let name = self.name_of(id);
        let (edit, label) = match command {
            TreeCommand::MoveUp => (
                Edit::Move(id, model::move_up(root, id)?),
                tr!(self.language, "sequence-edit-move", name = name.as_str()),
            ),
            TreeCommand::MoveDown => (
                Edit::Move(id, model::move_down(root, id)?),
                tr!(self.language, "sequence-edit-move", name = name.as_str()),
            ),
            TreeCommand::MoveInto => (
                Edit::Move(id, model::move_into(root, id, types)?),
                tr!(self.language, "sequence-edit-move", name = name.as_str()),
            ),
            TreeCommand::MoveOut => (
                Edit::Move(id, model::move_out(root, id)?),
                tr!(self.language, "sequence-edit-move", name = name.as_str()),
            ),
            TreeCommand::Duplicate => {
                let location = model::movable(root, id)?;
                (
                    Edit::Duplicate(
                        id,
                        Destination {
                            index: Some(location.index + 1),
                            ..location.destination()
                        },
                    ),
                    tr!(
                        self.language,
                        "sequence-edit-duplicate",
                        name = name.as_str()
                    ),
                )
            }
            TreeCommand::Delete => (
                Edit::Remove(id),
                tr!(self.language, "sequence-edit-delete", name = name.as_str()),
            ),
            TreeCommand::ToggleEnabled => {
                let enabled = !root.find(id)?.enabled;
                (
                    Edit::Patch(
                        id,
                        NodePatch {
                            enabled: Some(enabled),
                            ..NodePatch::default()
                        },
                    ),
                    if enabled {
                        tr!(self.language, "sequence-edit-enable", name = name.as_str())
                    } else {
                        tr!(self.language, "sequence-edit-disable", name = name.as_str())
                    },
                )
            }
            TreeCommand::Skip => return Some(Request::Skip(id)),
        };
        if command == TreeCommand::Delete {
            self.selection = model::locate(root, id).and_then(|location| {
                let parent = root.find(location.parent)?;
                let siblings = match location.list {
                    ferrosky_sequencer::editor::ChildList::Items => &parent.items,
                    ferrosky_sequencer::editor::ChildList::Conditions => &parent.conditions,
                    ferrosky_sequencer::editor::ChildList::Triggers => &parent.triggers,
                };
                siblings
                    .get(location.index + 1)
                    .or_else(|| location.index.checked_sub(1).and_then(|i| siblings.get(i)))
                    .map_or(Some(parent.id), |node| Some(node.id))
            });
        }
        self.edit(edit, label)
    }

    /// Insert a new node (with its children) at `destination`, or where the selection says.
    fn add(&mut self, node: Node, destination: Option<Destination>) -> Option<Request> {
        let types = self.types()?;
        let role = Role::of(&node.kind, types);
        let display = model::kind_name(&node.kind, types, self.language);
        let tree = self.current_tree()?;
        let destination = destination
            .or_else(|| model::insertion(&tree.value.root, self.selection, role, types))?;
        let name = node
            .params
            .get("name")
            .and_then(Value::as_str)
            .map_or(display, str::to_owned);
        self.edit(
            Edit::Insert(destination, node),
            tr!(self.language, "sequence-edit-add", name = name.as_str()),
        )
    }

    fn drop(&mut self, target: Uuid, zone: model::DropZone, payload: Payload) -> Option<Request> {
        let types = self.types()?;
        let tree = self.current_tree()?;
        let root = &tree.value.root;
        match payload {
            Payload::Node(id) => {
                if self.node_editable(id).is_err() {
                    return None;
                }
                let role = model::role_in_place(root, id, types)?;
                let destination =
                    model::drop_destination(root, target, zone, role, Some(id), types)?;
                if model::locate(root, id).is_some_and(|location| {
                    location.parent == destination.parent
                        && location.list == destination.list
                        && Some(location.index) == destination.index
                }) {
                    return None;
                }
                let name = self.name_of(id);
                self.edit(
                    Edit::Move(id, destination),
                    tr!(self.language, "sequence-edit-move", name = name.as_str()),
                )
            }
            Payload::Kind(kind) => {
                let role = Role::of(&kind, types);
                let destination = model::drop_destination(root, target, zone, role, None, types)?;
                self.add(Node::new(kind), Some(destination))
            }
        }
    }

    fn start_request(&self) -> Option<Request> {
        if self.running()
            || self.commanding
            || self.editing
            || self.refreshing
            || self.refresh_error.is_some()
            || self.current_tree().is_none()
            || self.library.is_none()
            || !self.summary.active_items
            || !self.summary.unsupported.is_empty()
        {
            return None;
        }
        self.active.as_ref().map(|active| Request::Start {
            expected_revision: active.structure_revision.clone(),
        })
    }

    fn tabs(&mut self, ui: &mut egui::Ui, theme: Theme, compact: bool, language: Language) {
        if !compact {
            self.pane = Pane::Tree;
        }
        ui.horizontal_wrapped(|ui| {
            for (pane, label) in [
                (Pane::Tree, language.t("sequence-sequence")),
                (Pane::Items, language.t("sequence-add-items")),
                (Pane::Inspector, language.t("sequence-item-settings")),
            ] {
                if (compact || pane == Pane::Tree)
                    && crate::theme::tab(
                        ui,
                        theme,
                        !self.night.open && !self.reports.open && self.pane == pane,
                        label,
                    )
                    .clicked()
                {
                    self.pane = pane;
                    self.night.open = false;
                    self.reports.open = false;
                }
            }
            if crate::theme::tab(ui, theme, self.night.open, language.t("scheduler-title"))
                .clicked()
            {
                self.night.open = true;
                self.reports.open = false;
            }
            if crate::theme::tab(ui, theme, self.reports.open, language.t("nights-title")).clicked()
            {
                self.reports.open = true;
                self.night.open = false;
            }
        });
    }

    /// The night plan in place of the tree.
    fn night_view(&mut self, ui: &mut egui::Ui, language: Language) -> Option<Request> {
        let etag = self
            .can_replace()
            .ok()
            .and_then(|()| self.current_tree())
            .map(|tree| tree.etag.clone());
        let request = self.night.show(ui, language, etag)?;
        if matches!(request, Request::LoadNight { .. }) {
            self.commanding = true;
            self.action_error = None;
            self.night.open = false;
        }
        Some(request)
    }

    /// The regular refresh while another view of the workspace is open.
    fn due_refresh(&mut self) -> Option<Request> {
        (!self.refreshing && !self.commanding && Instant::now() >= self.next_poll)
            .then(|| self.refresh(false))
    }

    /// Render the workspace and return the operations to run.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        connected: bool,
        advanced: bool,
        language: Language,
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        let compact =
            connected && advanced && (ui.available_width() < 960. || ui.available_height() < 480.);
        self.tabs(ui, theme, compact, language);
        if self.reports.open {
            if connected {
                requests.extend(self.reports.show(ui, theme, language).map(Request::Reports));
                requests.extend(self.due_refresh());
            } else {
                ui.label(language.t("sequence-connect-ferrosky-daemon-build-run"));
            }
            return requests;
        }
        if self.night.open {
            if !connected {
                ui.label(language.t("sequence-connect-ferrosky-daemon-build-run"));
                return requests;
            }
            requests.extend(self.night_view(ui, language));
            requests.extend(self.due_refresh());
            return requests;
        }
        if !connected {
            ui.label(language.t("sequence-connect-ferrosky-daemon-build-run"));
            return requests;
        }
        if self.rows_stale || self.language != language {
            self.language = language;
            self.rebuild_rows();
        }
        let dialogs_open = self.targets.open || self.documents.open || self.wizard.open;
        if !dialogs_open && !ui.ctx().egui_wants_keyboard_input() {
            if self.pane == Pane::Tree {
                requests.extend(self.keyboard(ui.ctx(), advanced));
            } else if ui
                .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
            {
                self.palette.focus = true;
            }
            if compact && self.palette.focus {
                self.pane = Pane::Items;
            }
        }
        match self.pane {
            Pane::Tree => {
                requests.extend(self.resume_banner(ui, language));
                requests.extend(self.toolbar(ui, language));
                self.banners(ui, language);
                self.advice_card(ui, language);
                requests.extend(self.body(ui, theme, advanced && !compact, language));
            }
            Pane::Items => {
                if let Some(request) = self.palette_ui(ui, theme, language) {
                    requests.push(request);
                    self.pane = Pane::Tree;
                }
            }
            Pane::Inspector => requests.extend(self.inspector_ui(ui, theme, language)),
        }
        requests.extend(self.dialogs(ui.ctx(), theme, language, connected));

        // Read the run status of a selected node once, for example after reconnecting.
        if let Some(id) = self.selection
            && self.queried != Some(id)
            && self
                .active
                .as_ref()
                .is_some_and(|state| state.status != RunStatus::Ready)
        {
            self.queried = Some(id);
            requests.push(Request::Node(id));
        }

        let blocking = requests.iter().any(|request| {
            matches!(
                request,
                Request::Load { .. }
                    | Request::LoadDocument { .. }
                    | Request::Build { .. }
                    | Request::Start { .. }
                    | Request::Stop
                    | Request::Save { .. }
            )
        });
        if blocking {
            self.commanding = true;
            self.action_error = None;
        }
        if !self.commanding && !self.refreshing && !self.editing {
            let now = Instant::now();
            let library =
                self.reload_library || (self.library.is_none() && now >= self.library_retry);
            if now >= self.next_poll || self.reload_library {
                requests.push(self.refresh(library));
            }
        }
        requests
    }

    fn rebuild_rows(&mut self) {
        self.rows_stale = false;
        let empty = HashMap::new();
        let types = self.types().unwrap_or(&empty);
        self.rows = self
            .tree
            .as_ref()
            .map_or_default(|tree| model::rows(&tree.value, types, &self.collapsed, self.language));
    }

    fn keyboard(&mut self, ctx: &egui::Context, advanced: bool) -> Vec<Request> {
        use egui::{Key, Modifiers};
        let mut requests = Vec::new();
        let pressed = |modifiers: Modifiers, key: Key| {
            ctx.input_mut(|input| input.consume_key(modifiers, key))
        };
        if pressed(Modifiers::COMMAND, Key::Z) {
            requests.extend(self.undo());
        }
        if pressed(Modifiers::COMMAND, Key::Y)
            || pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
        {
            requests.extend(self.redo());
        }
        if advanced && pressed(Modifiers::COMMAND, Key::K) {
            self.palette.focus = true;
        }
        let index = self
            .selection
            .and_then(|id| self.rows.iter().position(|row| row.id == id));
        let select = |panel: &mut Self, index: usize| {
            if let Some(row) = panel.rows.get(index) {
                panel.selection = Some(row.id);
                panel.scroll_to = Some(index);
            }
        };
        if pressed(Modifiers::NONE, Key::ArrowDown) {
            select(
                self,
                index.map_or(0, |index| {
                    (index + 1).min(self.rows.len().saturating_sub(1))
                }),
            );
        }
        if pressed(Modifiers::NONE, Key::ArrowUp) {
            select(self, index.map_or(0, |index| index.saturating_sub(1)));
        }
        if pressed(Modifiers::NONE, Key::Home) {
            select(self, 0);
        }
        if pressed(Modifiers::NONE, Key::End) {
            select(self, self.rows.len().saturating_sub(1));
        }
        let Some(index) = index else {
            return requests;
        };
        let Some(row) = self.rows.get(index).cloned() else {
            return requests;
        };
        if pressed(Modifiers::NONE, Key::ArrowRight) {
            if row.collapsed {
                self.collapsed.remove(&row.id);
                self.rows_stale = true;
            } else if row.has_children {
                select(self, index + 1);
            }
        }
        if pressed(Modifiers::NONE, Key::ArrowLeft) {
            if row.has_children && !row.collapsed {
                self.collapsed.insert(row.id);
                self.rows_stale = true;
            } else if let Some(parent) = self.rows[..index]
                .iter()
                .rposition(|other| other.depth < row.depth)
            {
                select(self, parent);
            }
        }
        for (modifiers, key, command) in [
            (Modifiers::ALT, Key::ArrowUp, TreeCommand::MoveUp),
            (Modifiers::ALT, Key::ArrowDown, TreeCommand::MoveDown),
            (Modifiers::ALT, Key::ArrowRight, TreeCommand::MoveInto),
            (Modifiers::ALT, Key::ArrowLeft, TreeCommand::MoveOut),
            (Modifiers::COMMAND, Key::D, TreeCommand::Duplicate),
            (Modifiers::NONE, Key::Delete, TreeCommand::Delete),
            (Modifiers::NONE, Key::Space, TreeCommand::ToggleEnabled),
        ] {
            if pressed(modifiers, key) {
                requests.extend(self.command(row.id, command));
            }
        }
        requests
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one toolbar row: documents, history, run"
    )]
    fn toolbar(&mut self, ui: &mut egui::Ui, language: Language) -> Vec<Request> {
        use crate::theme::components::{Button, Chip, Status};
        let mut requests = Vec::new();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(Button::secondary(language.t("sequence-new-sequence")))
                .on_hover_text(language.t("sequence-targets-exposures-options-in-three-steps"))
                .clicked()
            {
                self.wizard.open();
            }
            if ui
                .add(Button::secondary(language.t("sequence-documents")))
                .on_hover_text(language.t("sequence-open-new-from-template-save-import-n-i-n"))
                .clicked()
            {
                if self.documents.name.is_empty()
                    && let Some(title) = self.title().map(str::to_owned)
                {
                    self.documents.name = title;
                }
                self.documents.open(documents::Page::Open);
            }
            if ui
                .add_enabled(
                    self.can_edit().is_ok(),
                    Button::secondary(language.t("sequence-add-target")),
                )
                .clicked()
            {
                self.targets.open();
            }
            // On field displays reserve the run controls' row until there is an edit.
            if ui.max_rect().width() >= crate::theme::tokens(ui.ctx()).size.rail_collapse_below
                || self.history.can_undo()
                || self.history.can_redo()
            {
                ui.separator();
                let undo_tip = self.history.undo_label().map_or_else(
                    || language.t("sequence-nothing-undo").to_owned(),
                    |label| tr!(language, "sequence-undo-tooltip", action = label),
                );
                if ui
                    .add_enabled(
                        self.history.can_undo() && self.can_edit().is_ok(),
                        Button::quiet(language.t("sequence-undo-2")),
                    )
                    .on_hover_text(&undo_tip)
                    .on_disabled_hover_text(&undo_tip)
                    .clicked()
                {
                    requests.extend(self.undo());
                }
                let redo_tip = self.history.redo_label().map_or_else(
                    || language.t("sequence-nothing-redo").to_owned(),
                    |label| tr!(language, "sequence-redo-tooltip", action = label),
                );
                if ui
                    .add_enabled(
                        self.history.can_redo() && self.can_edit().is_ok(),
                        Button::quiet(language.t("sequence-redo-2")),
                    )
                    .on_hover_text(&redo_tip)
                    .on_disabled_hover_text(&redo_tip)
                    .clicked()
                {
                    requests.extend(self.redo());
                }
            }
            if self.editing || self.commanding || (self.refreshing && self.active.is_none()) {
                ui.spinner();
            }
            ui.separator();
            let status = if self
                .active
                .as_ref()
                .is_some_and(|s| s.status == RunStatus::Ready)
                && self.current_tree().is_some()
                && !self.summary.active_items
            {
                language.t("sequence-empty")
            } else if self.starting.is_some() {
                language.t("sequence-starting")
            } else {
                self.active.as_ref().map_or_else(
                    || language.t("sequence-checking-daemon"),
                    |state| status_label(state.status, language),
                )
            };
            let state = match self.active.as_ref().map(|run| run.status) {
                _ if self.starting.is_some() => Status::Running,
                Some(RunStatus::Running) => Status::Running,
                Some(RunStatus::Finished) => Status::Done,
                Some(RunStatus::Failed) => Status::Failed,
                _ => Status::Idle,
            };
            ui.add(Chip::new(state, status));
            let start = self.start_request();
            let start_tip = self.start_blocker(language);
            if ui
                .add_enabled(
                    start.is_some(),
                    crate::theme::components::Button::primary(language.t("sequence-start")),
                )
                .on_disabled_hover_text(start_tip)
                .clicked()
                && let Some(start) = start
            {
                requests.push(start);
            }
            let can_stop = self.running() && !self.commanding;
            if !can_stop {
                self.confirm_stop = false;
            }
            if self.confirm_stop {
                // A row of its own, so the question does not wrap around the buttons.
                ui.end_row();
                ui.label(
                    RichText::new(language.t("sequence-stop-running-sequence-end-area-does-not"))
                        .strong(),
                );
                if ui
                    .add(crate::theme::components::Button::danger(
                        language.t("sequence-stop-sequence"),
                    ))
                    .clicked()
                {
                    self.confirm_stop = false;
                    requests.push(Request::Stop);
                }
                if ui.button(language.t("sequence-keep-running")).clicked() {
                    self.confirm_stop = false;
                }
            } else if self.running()
                && ui
                    .add_enabled(
                        can_stop,
                        crate::theme::components::Button::danger(language.t("sequence-stop")),
                    )
                    .clicked()
            {
                self.confirm_stop = true;
            }
        });
        // An empty sequence already shows its first steps.
        if self.start_request().is_none()
            && !self.running()
            && self.starting.is_none()
            && self.current_tree().is_some()
            && self.summary.count > 0
        {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Info,
                self.start_blocker(language),
            );
        }
        requests
    }

    fn start_blocker(&self, language: Language) -> &'static str {
        if self.running() {
            language.t("sequence-run-active")
        } else if !self.summary.unsupported.is_empty() {
            language.t("sequence-some-enabled-items-cannot-run-disable")
        } else if !self.summary.active_items {
            language.t("sequence-add-at-least-one-enabled-item")
        } else {
            language.t("sequence-waiting-daemon")
        }
    }

    fn banners(&mut self, ui: &mut egui::Ui, language: Language) {
        let run_error = self.active.as_ref().and_then(|state| state.error.clone());
        let general_edit_error = self
            .edit_error
            .as_ref()
            .filter(|(node, _)| node.is_none() || *node != self.selection)
            .map(|(_, message)| message.clone());
        let mut dismiss = false;
        for (error, dismissable) in [
            (
                self.action_error
                    .clone()
                    .filter(|error| Some(error) != run_error.as_ref()),
                true,
            ),
            (general_edit_error, true),
            (self.refresh_error.clone(), false),
            (self.library_error.clone(), false),
            (self.locked.clone(), false),
            (run_error, false),
        ] {
            let Some(error) = error else { continue };
            ui.horizontal_wrapped(|ui| {
                status_text(ui, Severity::Danger, &error);
                if dismissable
                    && ui
                        .add(crate::theme::components::Button::secondary(
                            language.t("sequence-dismiss"),
                        ))
                        .clicked()
                {
                    dismiss = true;
                }
            });
        }
        if dismiss {
            self.action_error = None;
            self.edit_error = None;
        }
        if let Some(notice) = self.notice.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(notice).strong());
                if ui
                    .add(crate::theme::components::Button::secondary(
                        language.t("sequence-ok"),
                    ))
                    .clicked()
                {
                    self.notice = None;
                }
            });
        }
        if !self.summary.unsupported.is_empty() && self.library.is_some() {
            let kinds: Vec<String> = self
                .summary
                .unsupported
                .iter()
                .map(|(kind, reason)| match reason {
                    Some(reason) => format!("{kind}: {reason}"),
                    None => tr!(
                        language,
                        "sequence-kind-unknown-to-daemon",
                        kind = kind.as_str()
                    ),
                })
                .collect();
            status_text(
                ui,
                Severity::Danger,
                RichText::new(tr!(
                    language,
                    "sequence-cannot-start-items",
                    items = kinds.join("; ")
                ))
                .small(),
            );
        }
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        advanced: bool,
        language: Language,
    ) -> Vec<Request> {
        let palette = theme.palette();
        let mut requests = Vec::new();
        if self.current_tree().is_none() {
            ui.add_space(crate::theme::space(ui).section);
            ui.horizontal(|ui| {
                if self.refresh_error.is_none() {
                    ui.spinner();
                    ui.label(language.t("sequence-loading-active-sequence"));
                } else if ui.button(language.t("guiding-try-again")).clicked() {
                    self.poke();
                }
            });
            return requests;
        }
        if self.title().is_some() || self.source.is_some() {
            ui.horizontal_wrapped(|ui| {
                let title = self
                    .title()
                    .unwrap_or_else(|| language.t("sequence-active-sequence"));
                ui.label(RichText::new(title).strong());
                if let Some((_, name)) = &self.source
                    && name != title
                {
                    ui.label(
                        RichText::new(tr!(language, "sequence-saved-as", name = name.as_str()))
                            .small()
                            .color(palette.muted),
                    );
                }
            });
        }
        if self.summary.count == 0 && !advanced {
            self.first_steps(ui, language);
            return requests;
        }
        if !self.summary.active_items {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(language.t("sequence-add-target-choose-template-get-started"))
                        .color(palette.muted),
                );
                if ui.button(language.t("sequence-templates")).clicked() {
                    self.documents.open(documents::Page::New);
                }
            });
        }
        ui.add_space(crate::theme::space(ui).inline / 2.0);

        if advanced {
            egui::Panel::left("sequence-palette-column")
                .resizable(true)
                .default_size(PALETTE_WIDTH)
                .show(ui, |ui| {
                    // A panel is as wide as its content, so short rows would shrink it.
                    ui.take_available_width();
                    ui.label(RichText::new(language.t("sequence-add-items")).strong());
                    requests.extend(self.palette_ui(ui, theme, language));
                });
            egui::Panel::right("sequence-inspector-column")
                .resizable(true)
                .default_size(INSPECTOR_WIDTH)
                .show(ui, |ui| {
                    ui.take_available_width();
                    requests.extend(self.inspector_ui(ui, theme, language));
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| requests.extend(self.tree_ui(ui, theme, language)));
        requests
    }

    /// What to do while nothing is planned.
    fn first_steps(&mut self, ui: &mut egui::Ui, language: Language) {
        use crate::theme::components::{Button, Card};
        let t = crate::theme::tokens(ui.ctx());
        ui.add_space(t.space.region);
        Card::new()
            .title(language.t("sequence-nothing-planned"))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(t.size.field_width[2] * 2.0));
                ui.label(language.t("sequence-nothing-planned-hint"));
                ui.add_space(t.space.inline);
                ui.horizontal_wrapped(|ui| {
                    let enabled = self.can_edit().is_ok();
                    if ui
                        .add_enabled(
                            enabled,
                            Button::primary(language.t("sequence-plan-in-three-steps")),
                        )
                        .clicked()
                    {
                        self.wizard.open();
                    }
                    if ui
                        .add(Button::secondary(language.t("sequence-templates")))
                        .clicked()
                    {
                        self.documents.open(documents::Page::New);
                    }
                });
            });
    }

    fn palette_ui(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
    ) -> Option<Request> {
        let types = self
            .library
            .as_ref()
            .map_or_default(|library| library.types.clone());
        let kind = self.palette.show(
            ui,
            theme.palette(),
            &types,
            self.can_edit().is_ok(),
            language,
        )?;
        self.add(Node::new(kind), None)
    }

    fn tree_ui(&mut self, ui: &mut egui::Ui, theme: Theme, language: Language) -> Vec<Request> {
        let mut requests = Vec::new();
        // Toolbar for the selected node: every drag and keyboard command also has a button.
        if let Some(id) = self.selection {
            match self.commands(id) {
                Ok(commands) if !commands.is_empty() => {
                    let compact = ui.available_height() < 200. || ui.available_width() < 800.;
                    let mut draw = |ui: &mut egui::Ui| {
                        for command in commands.iter().copied() {
                            if ui
                                .add(
                                    egui::Button::new(command.label(language))
                                        .min_size(egui::vec2(0., 36.)),
                                )
                                .on_hover_text(command.shortcut(language))
                                .clicked()
                            {
                                requests.extend(self.command(id, command));
                                if compact {
                                    ui.close();
                                }
                            }
                        }
                    };
                    if compact {
                        ui.menu_button(language.t("sequence-item-actions"), draw);
                    } else {
                        ui.horizontal_wrapped(&mut draw);
                    }
                }
                Err(reason) => {
                    ui.label(RichText::new(reason).small().color(theme.palette().muted));
                }
                _ => {}
            }
        }
        let can_drop = self.can_edit().is_ok();
        let scroll_to = self.scroll_to.take();
        let actions = {
            let commands = |id: Uuid| self.commands(id);
            let context = tree_view::Context {
                rows: &self.rows,
                selection: self.selection,
                statuses: &self.statuses,
                lint: &self.lint,
                commands: &commands,
                can_drop,
                theme,
                language,
                scroll_to,
            };
            tree_view::show(ui, &context)
        };
        for action in actions {
            match action {
                Action::Select(id) => self.selection = Some(id),
                Action::ToggleCollapse(id) => {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                    self.rows_stale = true;
                }
                Action::Drop {
                    target,
                    zone,
                    payload,
                } => requests.extend(self.drop(target, zone, payload)),
                Action::Command(id, command) => requests.extend(self.command(id, command)),
            }
        }
        requests
    }

    fn inspector_ui(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
    ) -> Vec<Request> {
        let palette = theme.palette();
        let mut requests = Vec::new();
        if self.pane != Pane::Inspector {
            ui.label(RichText::new(language.t("sequence-settings")).strong());
        }
        let node = self
            .selection
            .and_then(|id| self.current_tree()?.value.root.find(id).cloned());
        let Some(node) = node else {
            ui.label(
                RichText::new(language.t("sequence-select-item-in-tree-change-its-settings"))
                    .color(palette.muted),
            );
            self.inspector = None;
            return requests;
        };
        let item = self
            .types()
            .and_then(|types| types.get(&node.kind))
            .cloned();
        let rebuild = match &self.inspector {
            Some(inspector) => {
                inspector.node() != node.id || (!inspector.matches(&node) && !inspector.dirty())
            }
            None => true,
        };
        if rebuild {
            self.inspector = Some(inspector::Inspector::new(&node, item.as_ref()));
        }
        let changed_elsewhere = self
            .inspector
            .as_ref()
            .is_some_and(|inspector| !inspector.matches(&node));
        if changed_elsewhere {
            status_text(
                ui,
                Severity::Warning,
                RichText::new(language.t("sequence-this-item-changed-on-daemon-while-you")).small(),
            );
        }
        let editable = self.node_editable(node.id);
        let state = self.statuses.get(&node.id).cloned();
        let daemon_error = self
            .edit_error
            .as_ref()
            .filter(|(target, _)| *target == Some(node.id))
            .map(|(_, message)| message.clone());
        let outcome = match &mut self.inspector {
            Some(inspector) => inspector.show(
                ui,
                theme,
                item.as_ref(),
                state.as_ref(),
                &editable,
                daemon_error.as_deref(),
                self.lint.get(&node.id).map_or(&[][..], Vec::as_slice),
                language,
            ),
            None => inspector::Outcome::None,
        };
        match outcome {
            inspector::Outcome::None => {}
            inspector::Outcome::Patch(patch) => {
                if changed_elsewhere {
                    self.inspector = None;
                }
                let name = self.name_of(node.id);
                requests.extend(self.edit(
                    Edit::Patch(node.id, patch),
                    tr!(self.language, "sequence-edit-change", name = name.as_str()),
                ));
                // The draft is rebuilt from the daemon's definition after the edit.
                self.inspector = None;
            }
            inspector::Outcome::ChooseTarget => self.targets.open_for(node.id),
            inspector::Outcome::SaveTarget(spec) => requests.extend(Self::save_target(&spec)),
        }
        requests
    }

    /// Save a target in the builder's target shape, so that simple mode can reuse it.
    fn save_target(spec: &TargetSpec) -> Option<Request> {
        Some(Request::Save {
            collection: Collection::Targets,
            id: None,
            name: spec.name.clone(),
            data: serde_json::to_value(spec).ok()?,
        })
    }

    #[allow(clippy::too_many_lines, reason = "both dialogs and their actions")]
    fn dialogs(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        language: Language,
        connected: bool,
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        let saved_targets = self.saved_targets();
        let presets = self
            .library
            .as_ref()
            .map_or_default(|library| library.plans.clone());
        match self.wizard.show(
            ctx,
            theme,
            &saved_targets,
            &presets,
            &self.can_replace(),
            language,
        ) {
            Some(wizard::Action::Search(query)) => requests.push(Request::Search(query)),
            Some(wizard::Action::Build(spec, name)) => {
                if let Some(tree) = self.current_tree() {
                    let append = (self.wizard.append == Some(true)).then(|| {
                        Box::new(net::Append {
                            document: tree.value.clone(),
                            source: self.source.as_ref().map(|(id, _)| *id),
                            title: self.title().unwrap_or(&name).to_owned(),
                            invalid: language.t("atlas-no-area").to_owned(),
                        })
                    });
                    requests.push(Request::Build {
                        spec,
                        name,
                        append,
                        etag: tree.etag.clone(),
                    });
                }
            }
            Some(wizard::Action::SavePreset(name, plan)) => {
                if let Ok(data) = serde_json::to_value(&plan) {
                    requests.push(Request::Save {
                        collection: Collection::Plans,
                        id: None,
                        name,
                        data,
                    });
                }
            }
            None => {}
        }
        let context = targets::Context {
            saved: &saved_targets,
            blocks: &self.target_blocks(),
            connected,
            can_add: &self.can_edit(),
        };
        match self.targets.show(ctx, theme, &context, language) {
            Some(targets::Action::Search(request)) => requests.push(Request::TargetSearch(request)),
            Some(targets::Action::Add(block)) => {
                let destination = self.target_destination();
                requests.extend(self.add(block, destination));
            }
            Some(targets::Action::Update(id, change)) => {
                requests.extend(self.update_target(id, &change));
            }
            Some(targets::Action::Save(spec)) => requests.extend(Self::save_target(&spec)),
            None => {}
        }

        let empty = Vec::new();
        let (sequences, templates) = self.library.as_ref().map_or((&empty, &empty), |library| {
            (&library.sequences, &library.templates)
        });
        let context = documents::Context {
            sequences,
            templates,
            can_replace: self.can_replace(),
            source: self.source.as_ref().map(|(_, name)| name.as_str()),
            busy: self.commanding || self.current_tree().is_none(),
            error: self.action_error.as_deref(),
        };
        let action = self.documents.show(ctx, theme, &context, language);
        match action {
            Some(documents::Action::Load(collection, id, name)) => {
                if let Some(tree) = self.current_tree() {
                    requests.push(Request::Load {
                        collection,
                        id,
                        name,
                        etag: tree.etag.clone(),
                    });
                }
            }
            Some(documents::Action::New) => {
                if let Some(tree) = self.current_tree() {
                    requests.push(Request::LoadDocument {
                        document: Box::new(model::empty_document()),
                        name: language.t("sequence-new-sequence").to_owned(),
                        etag: tree.etag.clone(),
                    });
                }
            }
            Some(documents::Action::Save {
                collection,
                name,
                replace,
            }) => {
                if let Some(tree) = self.current_tree()
                    && let Ok(data) = serde_json::to_value(&tree.value)
                {
                    let id = if replace {
                        self.source.as_ref().map(|(id, _)| *id)
                    } else {
                        None
                    };
                    requests.push(Request::Save {
                        collection,
                        id,
                        name,
                        data,
                    });
                }
            }
            Some(documents::Action::Import(path)) => requests.push(Request::Import(path)),
            Some(documents::Action::OpenImported) => {
                let document = self
                    .documents
                    .imported
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .and_then(|result| {
                        serde_json::from_value::<SequenceDoc>(result.document.clone()).ok()
                    });
                match (document, self.current_tree()) {
                    (Some(document), Some(tree)) => requests.push(Request::LoadDocument {
                        document: Box::new(document),
                        name: language.t("sequence-imported-sequence").to_owned(),
                        etag: tree.etag.clone(),
                    }),
                    _ => {
                        self.action_error =
                            Some(language.t("sequence-import-not-valid").to_owned());
                    }
                }
            }
            Some(documents::Action::SaveImported(name)) => {
                if let Some(Ok(result)) = &self.documents.imported {
                    requests.push(Request::Save {
                        collection: Collection::Sequences,
                        id: None,
                        name,
                        data: result.document.clone(),
                    });
                }
            }
            None => {}
        }
        requests
    }

    /// Prepare all panels together for review. Loading the draft remains an explicit wizard action.
    pub(crate) fn stage_mosaic(
        &mut self,
        name: &str,
        panels: &[ferrosky_proto::framing::Pointing],
    ) {
        name.clone_into(&mut self.wizard.name);
        self.wizard.targets = panels
            .iter()
            .map(|panel| {
                let mut draft = inspector::TargetDraft {
                    name: panel.name.clone(),
                    rotation: panel.rotation_deg.to_string(),
                    ..Default::default()
                };
                draft.set_position(panel.ra_deg, panel.dec_deg);
                draft
            })
            .collect();
        self.wizard.draft = inspector::TargetDraft::default();
        self.wizard.open();
        self.wizard.append = Some(false);
    }

    pub(crate) fn stage_target(&mut self, selection: crate::targets::Selection) {
        self.targets.stage(selection);
    }

    /// Refresh the reusable targets after a change made from the Targets workspace.
    pub(crate) fn invalidate_target_library(&mut self) {
        self.reload_library = true;
    }

    /// Offer the profile's saved targets together with the sequence target library.
    pub(crate) fn set_favourites(&mut self, favourites: &[ferrosky_client::TargetFavorite]) {
        self.favourites = favourites
            .iter()
            .filter_map(|favourite| {
                let spec = crate::targets::Selection::from_favourite(favourite).spec();
                Some(net::Entry {
                    id: favourite.id,
                    name: spec.name.clone(),
                    data: serde_json::to_value(spec).ok()?,
                    built_in: false,
                })
            })
            .collect();
    }

    fn saved_targets(&self) -> Vec<net::Entry> {
        self.library
            .iter()
            .flat_map(|library| &library.targets)
            .chain(&self.favourites)
            .cloned()
            .collect()
    }

    /// The target blocks of the loaded sequence in run order.
    fn target_blocks(&self) -> Vec<targets::Block> {
        if !self.targets.open {
            return Vec::new();
        }
        let Some(tree) = self.current_tree() else {
            return Vec::new();
        };
        model::preorder(&tree.value.root)
            .into_iter()
            .filter_map(|id| tree.value.root.find(id))
            .filter(|node| node.kind == model::TARGET_KIND)
            .map(|node| targets::Block {
                id: node.id,
                name: self.name_of(node.id),
                positioned: node.params.get("target").is_some_and(Value::is_object),
                rotation: model::rotation_slot(node),
                editable: self.node_editable(node.id),
            })
            .collect()
    }

    /// Point an existing target block at another object and keep everything else inside it.
    fn update_target(&mut self, id: Uuid, change: &targets::Change) -> Option<Request> {
        self.node_editable(id).ok()?;
        let node = self.current_tree()?.value.root.find(id)?;
        let updated = model::retarget(node, &change.params, change.rotation);
        let name = change
            .params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let label = tr!(self.language, "sequence-edit-update-target", name = name);
        self.edit(Edit::Replace(id, updated), label)
    }

    fn target_destination(&self) -> Option<Destination> {
        let root = &self.current_tree()?.value.root;
        if let Some(selected) = self.selection.and_then(|id| root.find(id))
            && selected.kind == model::TARGET_KIND
            && let Some(location) = model::locate(root, selected.id)
        {
            return Some(Destination {
                index: Some(location.index + 1),
                ..location.destination()
            });
        }
        let area = root
            .items
            .iter()
            .find(|area| area.kind == "container.targetArea")?;
        Some(Destination {
            parent: area.id,
            list: ferrosky_sequencer::editor::ChildList::Items,
            index: None,
        })
    }
}

/// The node an edit is about, for messages and selection.
fn edit_target(edit: &Edit) -> Uuid {
    match edit {
        Edit::Patch(id, _)
        | Edit::Replace(id, _)
        | Edit::Move(id, _)
        | Edit::Duplicate(id, _)
        | Edit::Remove(id) => *id,
        Edit::Insert(destination, _) => destination.parent,
    }
}

fn status_label(status: RunStatus, language: Language) -> &'static str {
    match status {
        RunStatus::Ready => language.t("sequence-ready"),
        RunStatus::Running => language.t("sequence-running"),
        RunStatus::Finished => language.t("sequence-finished"),
        RunStatus::Failed => language.t("sequence-failed"),
        RunStatus::Stopped => language.t("sequence-stopped"),
    }
}

fn unquote(tag: &str) -> Option<&str> {
    tag.strip_prefix('"')?.strip_suffix('"')
}

fn tag_matches(tag: &str, revision: &str) -> bool {
    unquote(tag) == Some(revision)
}
