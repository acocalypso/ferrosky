// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The settings of the active profile. Every change is shown at once and saved in the
//! background as a narrow patch; each one can be undone.

mod catalogue;
mod editor;
pub(crate) mod form;
pub(crate) mod patch;
pub(crate) mod sheet;
#[cfg(test)]
mod web;

pub(crate) use editor::{PAGE_WIDTH, choose, labelled};

use crate::theme::components::{Banner, Button, Severity};
use crate::ui_preferences::Language;
use editor::hubs::{KINDS, Known};
use editor::{Edit, Editor};
use eframe::egui;
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{
    CameraCapabilitiesDto, DeviceDescriptorDto, DeviceKindDto, ProblemCode, Uuid,
};
use patch::{difference, merge, set_path};
use serde_json::Value;
use sheet::Sheet;
use std::collections::VecDeque;

/// Undo steps kept.
const UNDO_STEPS: usize = 50;

/// One settings request to perform on the application runtime.
pub(super) struct Request {
    generation: u64,
    action: Action,
}

enum Action {
    Load,
    Write {
        profile: Uuid,
        etag: String,
        patch: Value,
    },
    /// Search the devices that can be combined.
    Hubs,
}

/// Completion tagged with the connection or active-profile generation.
pub(super) struct Update {
    generation: u64,
    completion: Completion,
}

enum Completion {
    Loaded(Result<Box<Loaded>, crate::coach::ApiError>),
    Written(Result<(Value, String), Failure>),
    Hubs(Vec<(DeviceKindDto, DeviceDescriptorDto)>),
}

struct Loaded {
    profile: Uuid,
    etag: String,
    schema: Value,
    document: Value,
}

struct Failure {
    error: crate::coach::ApiError,
    /// The refused values.
    fields: Vec<ferrosky_proto::ValidationErrorItem>,
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        let fields = error
            .problem()
            .map_or_else(Vec::new, crate::i18n::refused_values);
        Self {
            error: crate::coach::ApiError::new(&error),
            fields,
        }
    }
}

impl Loaded {
    async fn read(client: &Client) -> Result<Self, ClientError> {
        let (profile, schema) =
            tokio::try_join!(client.active_profile(), client.settings_schema())?;
        let (document, etag) = client.profile_settings_with_etag(profile.id).await?;
        Ok(Self {
            profile: profile.id,
            etag,
            schema,
            document,
        })
    }
}

/// Save a patch. Another client may have saved something else since the profile was read; the
/// patch holds only the user's own change, so it is then sent once more on top.
async fn write(
    client: &Client,
    profile: Uuid,
    etag: &str,
    patch: &Value,
) -> Result<(Value, String), ClientError> {
    match client
        .patch_profile_settings_with_etag(profile, patch, etag)
        .await
    {
        Err(error) if error.code() == Some(ProblemCode::PreconditionFailed) => {
            let (_, etag) = client.profile_settings_with_etag(profile).await?;
            client
                .patch_profile_settings_with_etag(profile, patch, &etag)
                .await
        }
        result => result,
    }
}

impl Request {
    /// Fetch or save settings off the UI thread.
    pub(super) async fn execute(self, client: &Client) -> Update {
        let completion = match self.action {
            Action::Load => Completion::Loaded(
                Loaded::read(client)
                    .await
                    .map(Box::new)
                    .map_err(|error| crate::coach::ApiError::new(&error)),
            ),
            Action::Write {
                profile,
                etag,
                patch,
            } => Completion::Written(
                write(client, profile, &etag, &patch)
                    .await
                    .map_err(Failure::from),
            ),
            Action::Hubs => Completion::Hubs(combinable(client).await),
        };
        Update {
            generation: self.generation,
            completion,
        }
    }
}

/// The safety monitors, weather stations and switch boxes that can be found. A driver that fails
/// takes only its own kind away; the page then says that nothing was found.
async fn combinable(client: &Client) -> Vec<(DeviceKindDto, DeviceDescriptorDto)> {
    let mut found = Vec::new();
    for (kind, ..) in KINDS {
        if let Ok(list) = client.rescan(kind).await {
            found.extend(list.items.into_iter().map(|device| (kind, device)));
        }
    }
    found
}

/// A change that is not confirmed yet.
struct Change {
    edit: Option<Edit>,
    patch: Value,
    /// The undo list has the way back.
    undoable: bool,
}

/// The profile as the daemon has it, the changes on their way and the way back.
struct Profile {
    id: Uuid,
    etag: String,
    /// The document of the daemon; the editor shows it with `queue` on top.
    confirmed: Value,
    editor: Editor,
}

/// Where a page of settings is shown.
#[derive(Clone, Copy)]
pub(super) struct Context<'a> {
    /// There is a live connection to the daemon.
    pub(super) connected: bool,
    /// The daemon runs on this computer, so the folder chooser shows its folders.
    pub(super) local: bool,
    pub(super) language: Language,
    /// What the connected camera can do, on its own page.
    pub(super) camera: Option<&'a CameraCapabilitiesDto>,
}

/// The live profile and its edits.
#[derive(Default)]
pub(super) struct Panel {
    generation: u64,
    pending: bool,
    /// The profile changed on the daemon: read it again when nothing is on its way.
    stale: bool,
    /// A page of settings was shown, so the profile is needed.
    wanted: bool,
    profile: Option<Profile>,
    queue: VecDeque<Change>,
    /// Patches that take back the last changes, newest last.
    undo: Vec<Value>,
    /// The page the undo list belongs to.
    undo_page: usize,
    error: Option<crate::coach::ApiError>,
}

impl Panel {
    /// Forget the prior connection or profile. Ignore any request still in flight.
    pub(super) fn clear(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    /// Another client saved the profile: read it again.
    pub(super) fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// A setting of the active profile as it is shown now.
    #[cfg(test)]
    fn value(&self, pointer: &str) -> Option<&Value> {
        self.profile.as_ref()?.editor.document.pointer(pointer)
    }

    /// Apply the result of fetching or saving settings.
    pub(super) fn apply(&mut self, update: Update, language: Language) {
        if update.generation != self.generation {
            return;
        }
        self.pending = false;
        self.error = None;
        match update.completion {
            Completion::Loaded(Ok(loaded)) => match self.profile.as_mut() {
                Some(profile) if profile.id == loaded.profile => {
                    profile.etag = loaded.etag;
                    profile.confirmed = loaded.document;
                    profile.editor.schema = loaded.schema;
                }
                _ => {
                    self.undo.clear();
                    self.queue.clear();
                    self.profile = Some(Profile {
                        id: loaded.profile,
                        etag: loaded.etag,
                        confirmed: loaded.document.clone(),
                        editor: Editor::new(loaded.schema, loaded.document),
                    });
                }
            },
            Completion::Loaded(Err(error)) => self.error = Some(error),
            Completion::Hubs(found) => {
                if let Some(profile) = self.profile.as_mut() {
                    profile.editor.known = Known::Found(found);
                }
            }
            Completion::Written(result) => {
                let sent = self.queue.pop_front();
                match (result, self.profile.as_mut()) {
                    (Ok((document, etag)), Some(profile)) => {
                        profile.confirmed = document;
                        profile.etag = etag;
                    }
                    (Err(failure), Some(profile)) => {
                        // Later changes may build on this one; undo has nothing to take back.
                        if sent.as_ref().is_some_and(|change| change.undoable) {
                            let at = self
                                .undo
                                .len()
                                .checked_sub(1 + self.queue.iter().filter(|c| c.undoable).count());
                            if let Some(at) = at {
                                self.undo.remove(at);
                            }
                        }
                        refuse(profile, sent, failure, &mut self.error, language);
                    }
                    (_, None) => {}
                }
            }
        }
        self.rebuild();
    }

    /// Show the daemon's document with the changes that are still on their way.
    fn rebuild(&mut self) {
        if let Some(profile) = self.profile.as_mut() {
            let mut document = profile.confirmed.clone();
            for change in &self.queue {
                merge(&mut document, &change.patch);
            }
            profile.editor.document = document;
        }
    }

    fn change(&mut self, edit: Edit) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        let path: Vec<String> = edit.pointer.split('/').skip(1).map(str::to_owned).collect();
        let before = profile.editor.document.clone();
        let mut after = before.clone();
        set_path(&mut after, &path, edit.value.clone());
        let (Some(patch), Some(back)) = (difference(&before, &after), difference(&after, &before))
        else {
            return;
        };
        profile.editor.document = after;
        // The daemon never tells a stored key, so there is nothing to go back to.
        let secret = editor::definition(&profile.editor.schema, &edit.pointer)
            .is_some_and(|(definition, _)| definition["x-ferrosky-secret"] == true);
        if !secret {
            if self.undo.len() == UNDO_STEPS {
                self.undo.remove(0);
            }
            self.undo.push(back);
        }
        self.queue.push_back(Change {
            edit: Some(edit),
            patch,
            undoable: !secret,
        });
    }

    /// Take back the last change.
    fn undo(&mut self) {
        let Some(patch) = self.undo.pop() else {
            return;
        };
        if let Some(profile) = self.profile.as_mut() {
            merge(&mut profile.editor.document, &patch);
            self.queue.push_back(Change {
                edit: None,
                patch,
                undoable: false,
            });
        }
    }

    /// Once per frame, after the pages are drawn: take the texts of pages that were left and
    /// return the request that is due.
    pub(super) fn poll(&mut self, ctx: &egui::Context, context: Context<'_>) -> Option<Request> {
        let left = self.profile.as_mut().map(|profile| {
            profile
                .editor
                .flush(ctx.cumulative_pass_nr(), context.language)
        });
        for edit in left.into_iter().flatten() {
            self.change(edit);
        }
        context.connected.then(|| self.next()).flatten()
    }

    fn next(&mut self) -> Option<Request> {
        if self.pending || self.profile.is_none() && (!self.wanted || self.error.is_some()) {
            return None;
        }
        let action = match (&self.profile, self.queue.front()) {
            (None, _) => Action::Load,
            (Some(profile), Some(change)) => Action::Write {
                profile: profile.id,
                etag: profile.etag.clone(),
                patch: change.patch.clone(),
            },
            (Some(_), None) if std::mem::take(&mut self.stale) => Action::Load,
            _ => match self.profile.as_mut() {
                Some(profile) if matches!(profile.editor.known, Known::Wanted) => {
                    profile.editor.known = Known::Searching;
                    Action::Hubs
                }
                _ => return None,
            },
        };
        if matches!(action, Action::Load) {
            self.stale = false;
        }
        self.pending = true;
        Some(Request {
            generation: self.generation,
            action,
        })
    }

    /// Draw one page of settings.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, sheet: &Sheet, context: Context<'_>) {
        let language = context.language;
        self.wanted = true;
        if !context.connected {
            ui.label(language.t("settings-connect-daemon-edit-profile-settings"));
            return;
        }
        // Undo works on what is visible, not on a page the user has left.
        let page = std::ptr::from_ref(sheet).addr();
        if std::mem::replace(&mut self.undo_page, page) != page {
            self.undo.clear();
        }
        if let Some(error) = &self.error {
            let text = error.text(language);
            let banner = Banner::new(Severity::Danger, &text)
                .action(language.t("equipment-reload"))
                .show(ui);
            if banner.action {
                self.error = None;
                self.stale = true;
            }
        }
        let edits = if let Some(profile) = self.profile.as_mut() {
            profile.editor.show(ui, sheet, context)
        } else {
            if self.error.is_none() {
                ui.spinner();
            }
            Vec::new()
        };
        for edit in edits {
            self.change(edit);
        }
        self.footer(ui, language);
    }

    /// How changes are saved, with the way back.
    fn footer(&mut self, ui: &mut egui::Ui, language: Language) {
        let Some(profile) = &self.profile else {
            return;
        };
        let undo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
        let pressed = !self.undo.is_empty()
            && !profile.editor.typing()
            && ui.input_mut(|input| input.consume_shortcut(&undo));
        ui.add_space(crate::theme::space(ui).inline);
        let clicked = ui
            .horizontal_wrapped(|ui| {
                ui.small(language.t("profile-saved-at-once"));
                !self.undo.is_empty()
                    && ui
                        .add(Button::quiet(language.t("profile-undo")))
                        .on_hover_text(ui.ctx().format_shortcut(&undo))
                        .clicked()
            })
            .inner;
        if pressed || clicked {
            self.undo();
        }
    }
}

/// Put the refused text back into its field with the daemon's reason.
fn refuse(
    profile: &mut Profile,
    sent: Option<Change>,
    failure: Failure,
    error: &mut Option<crate::coach::ApiError>,
    language: Language,
) {
    let Some(edit) = sent.and_then(|change| change.edit) else {
        *error = Some(failure.error);
        return;
    };
    let reason = failure
        .fields
        .iter()
        .find(|item| {
            item.pointer.starts_with(&edit.pointer) || edit.pointer.starts_with(&item.pointer)
        })
        .map_or_else(
            || failure.error.text(language),
            |item| crate::i18n::refused_value_text(item, language),
        );
    profile
        .editor
        .refuse(&edit.pointer, &edit.value, reason, language);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn loaded(panel: &mut Panel) {
        let generation = panel.generation;
        panel.apply(
            Update {
                generation,
                completion: Completion::Loaded(Ok(Box::new(Loaded {
                    profile: Uuid::from_u128(1),
                    etag: "\"1\"".to_owned(),
                    schema: json!({"properties": {"camera": {"properties": {
                        "binning": {"type": "integer"}, "gain": {"type": ["integer", "null"]}
                    }}}}),
                    document: json!({"camera": {"binning": 2, "gain": 50}}),
                }))),
            },
            Language::English,
        );
    }

    fn edit(pointer: &str, value: Value) -> Edit {
        Edit {
            pointer: pointer.to_owned(),
            value,
        }
    }

    fn sent(panel: &mut Panel) -> (String, Value) {
        match panel.next().expect("a request").action {
            Action::Write { etag, patch, .. } => (etag, patch),
            Action::Load | Action::Hubs => panic!("expected a write"),
        }
    }

    fn written(panel: &mut Panel, result: Result<(Value, String), Failure>) {
        let generation = panel.generation;
        panel.apply(
            Update {
                generation,
                completion: Completion::Written(result),
            },
            Language::English,
        );
    }

    #[test]
    fn changes_show_at_once_go_out_one_by_one_and_can_be_undone() {
        let mut panel = Panel::default();
        loaded(&mut panel);
        panel.change(edit("/camera/gain", json!(100)));
        panel.change(edit("/camera/binning", json!(1)));
        assert_eq!(panel.value("/camera/gain"), Some(&json!(100)));
        let first = sent(&mut panel);
        assert_eq!(first, ("\"1\"".into(), json!({"camera": {"gain": 100}})));
        assert!(panel.next().is_none(), "one write at a time");
        // The answer to the first change must not hide the second.
        let document = json!({"camera": {"binning": 2, "gain": 100}});
        written(&mut panel, Ok((document, "\"2\"".into())));
        assert_eq!(panel.value("/camera/binning"), Some(&json!(1)));
        let second = sent(&mut panel);
        assert_eq!(second, ("\"2\"".into(), json!({"camera": {"binning": 1}})));
        let document = json!({"camera": {"binning": 1, "gain": 100}});
        written(&mut panel, Ok((document, "\"3\"".into())));
        panel.undo();
        panel.undo();
        assert_eq!(panel.value("/camera/binning"), Some(&json!(2)));
        assert_eq!(panel.value("/camera/gain"), Some(&json!(50)));
        assert_eq!(sent(&mut panel).1, json!({"camera": {"binning": 2}}));
    }

    #[test]
    fn a_refused_change_returns_to_the_stored_value_and_leaves_no_undo_step() {
        let mut panel = Panel::default();
        loaded(&mut panel);
        panel.change(edit("/camera/binning", json!(99)));
        let _ = sent(&mut panel);
        let failure = Failure {
            error: crate::coach::ApiError::Other("refused".into()),
            fields: vec![ferrosky_proto::ValidationErrorItem::new(
                "/camera/binning",
                "must be at most 16",
            )],
        };
        written(&mut panel, Err(failure));
        assert_eq!(panel.value("/camera/binning"), Some(&json!(2)));
        assert_eq!(panel.undo.len(), 0);
        assert!(panel.error.is_none(), "the reason stands at the field");
        assert!(panel.next().is_none());
    }

    #[test]
    fn an_answer_for_an_old_connection_is_ignored() {
        let mut panel = Panel::default();
        loaded(&mut panel);
        panel.clear();
        written(&mut panel, Ok((json!({}), String::new())));
        assert!(panel.profile.is_none());
    }
}
