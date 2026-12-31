// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The live-stack panel of the Capture workspace: sessions, a stretched preview of the running
//! stack that refreshes on the `livestack.stack` topic, the frame counters, saving the stack and
//! an RGB composite of three mono stacks.
//!
//! The panel is only offered when the daemon reports `livestackAvailable`; an older daemon never
//! sees it.

use super::{busy, card_gap, muted};
use crate::i18n::tr;
use crate::theme::components::{
    Button, Card, Chip, Dialog, DialogSize, Field, FieldWidth, Readout, Severity, Status,
    dialog_actions, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    LivestackCombine, LivestackCompositeQuery, LivestackPreviewQuery, LivestackSaveRequest,
    LivestackSaved, LivestackSession, LivestackSessionCreate, LivestackSessionList,
    LivestackSessionState, Uuid,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// The shortest time between two preview reads while frames arrive.
const REFRESH: Duration = Duration::from_millis(1500);

/// Width of a preview request in pixels.
const PREVIEW_WIDTH: u32 = 1024;

/// Share of the window height a preview may take.
const PREVIEW_HEIGHT_SHARE: f32 = 0.5;

/// A request to run against the daemon.
#[derive(Clone, Debug)]
pub(crate) enum Action {
    List,
    Create(Box<LivestackSessionCreate>),
    Start(Uuid),
    Stop(Uuid),
    Remove(Uuid),
    Save(Uuid),
    Preview(Uuid),
    Composite {
        red: Option<Uuid>,
        green: Option<Uuid>,
        blue: Option<Uuid>,
    },
}

/// What a finished change tells the user.
#[derive(Clone, Debug)]
pub(crate) enum Done {
    Started,
    Stopped,
    Removed,
    Saved { images: u32, frames: u32 },
}

/// The result of an [`Action`].
#[derive(Clone, Debug)]
pub(crate) enum Update {
    Listed(Result<Box<LivestackSessionList>, String>),
    Changed(Result<(Done, Option<Uuid>), String>),
    Previewed(Uuid, Result<egui::ColorImage, String>),
    Composited(Result<egui::ColorImage, String>),
}

fn text(error: &ClientError) -> String {
    crate::i18n::client_error_text(error)
}

pub(crate) async fn picture(
    bytes: impl AsRef<[u8]> + Send + 'static,
) -> Result<egui::ColorImage, String> {
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(bytes.as_ref())
            .map_err(|error| error.to_string())?
            .to_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            size,
            image.as_raw(),
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

impl Action {
    /// Run the request. The save job is followed until it finishes.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::List => Update::Listed(
                client
                    .livestack_sessions()
                    .await
                    .map(Box::new)
                    .map_err(|e| text(&e)),
            ),
            Self::Create(request) => Update::Changed(
                client
                    .create_livestack_session(&request)
                    .await
                    .map(|session| (Done::Started, Some(session.id)))
                    .map_err(|e| text(&e)),
            ),
            Self::Start(id) => Update::Changed(
                client
                    .start_livestack_session(id)
                    .await
                    .map(|_| (Done::Started, Some(id)))
                    .map_err(|e| text(&e)),
            ),
            Self::Stop(id) => Update::Changed(
                client
                    .stop_livestack_session(id)
                    .await
                    .map(|_| (Done::Stopped, Some(id)))
                    .map_err(|e| text(&e)),
            ),
            Self::Remove(id) => Update::Changed(
                client
                    .delete_livestack_session(id)
                    .await
                    .map(|()| (Done::Removed, None))
                    .map_err(|e| text(&e)),
            ),
            Self::Save(id) => Update::Changed(
                client
                    .run_job(
                        &format!("/livestack/sessions/{id}/stack/save"),
                        &LivestackSaveRequest { name: None },
                        super::JOB_WAIT,
                    )
                    .await
                    .and_then(|job| job_result::<LivestackSaved>(&job))
                    .map(|saved| {
                        (
                            Done::Saved {
                                images: u32::try_from(saved.image_ids.len()).unwrap_or(u32::MAX),
                                frames: saved.frames,
                            },
                            Some(id),
                        )
                    })
                    .map_err(|e| text(&e)),
            ),
            Self::Preview(id) => {
                let query = LivestackPreviewQuery {
                    width: Some(PREVIEW_WIDTH),
                    ..LivestackPreviewQuery::default()
                };
                let image = match client.livestack_preview(id, &query).await {
                    Ok(bytes) => picture(bytes).await,
                    Err(error) => Err(text(&error)),
                };
                Update::Previewed(id, image)
            }
            Self::Composite { red, green, blue } => {
                let query = LivestackCompositeQuery {
                    red,
                    green,
                    blue,
                    width: Some(PREVIEW_WIDTH),
                    ..LivestackCompositeQuery::default()
                };
                Update::Composited(match client.livestack_composite(&query).await {
                    Ok(bytes) => picture(bytes).await,
                    Err(error) => Err(text(&error)),
                })
            }
        }
    }
}

/// The form for a new session.
#[derive(Clone, Debug)]
struct Form {
    target: String,
    filter: String,
    /// `None` leaves it to the daemon.
    binning: Option<u8>,
    combine: LivestackCombine,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            target: String::new(),
            filter: String::new(),
            binning: None,
            combine: LivestackCombine::Mean,
        }
    }
}

/// State of the live-stack panel.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // independent request flags
pub(crate) struct Panel {
    list: Option<Result<Box<LivestackSessionList>, String>>,
    selected: Option<Uuid>,
    form: Form,
    prefilled: bool,
    texture: Option<egui::TextureHandle>,
    /// The session whose stack `texture` shows.
    shown: Option<Uuid>,
    composite: Option<egui::TextureHandle>,
    composite_error: Option<String>,
    preview_error: Option<String>,
    preview_pending: bool,
    stale: bool,
    preview_stale: bool,
    next: Option<Instant>,
    pending: bool,
    working: bool,
    note: Option<Result<Done, String>>,
    confirm_stop: Option<Uuid>,
    confirm_remove: Option<Uuid>,
    rgb: [Option<Uuid>; 3],
    composite_pending: bool,
    started: bool,
}

/// Names of the three composite channels, in order.
fn channel_labels(language: Language) -> [&'static str; 3] {
    [
        language.t("platform-live-red"),
        language.t("platform-live-green"),
        language.t("platform-live-blue"),
    ]
}

/// The words of a session state.
/// The session to open: the one that is stacking, else the newest (the list starts with it).
fn opened_first(sessions: &[LivestackSession]) -> Option<Uuid> {
    sessions
        .iter()
        .find(|session| {
            matches!(
                session.state,
                LivestackSessionState::Waiting | LivestackSessionState::Running
            )
        })
        .or_else(|| sessions.first())
        .map(|session| session.id)
}

fn state_words(state: LivestackSessionState, language: Language) -> (Status, &'static str) {
    match state {
        LivestackSessionState::Waiting => (Status::Idle, language.t("platform-live-waiting")),
        LivestackSessionState::Running => (Status::Running, language.t("platform-live-running")),
        LivestackSessionState::Stopped => (Status::Offline, language.t("platform-live-stopped")),
        LivestackSessionState::Failed => (Status::Failed, language.t("platform-live-failed")),
    }
}

impl Panel {
    /// A `livestack.*` event arrived: read the list and the preview again soon.
    pub(crate) fn poke(&mut self) {
        self.stale = true;
        self.preview_stale = true;
    }

    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The target the next session starts with, taken from the target chosen elsewhere.
    pub(crate) fn offer_target(&mut self, target: Option<&str>) {
        if !self.prefilled
            && let Some(target) = target
        {
            target.clone_into(&mut self.form.target);
            self.prefilled = true;
        }
    }

    /// Show a session list without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_list(&mut self, list: LivestackSessionList) {
        self.started = true;
        self.selected = opened_first(&list.items);
        self.list = Some(Ok(Box::new(list)));
    }

    /// Show a load failure without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_failed(&mut self, error: &str) {
        self.started = true;
        self.list = Some(Err(error.to_owned()));
    }

    /// Show the loading state without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_loading(&mut self) {
        self.started = true;
        self.list = None;
    }

    /// Show a preview picture without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_preview(&mut self, ctx: &egui::Context, image: egui::ColorImage) {
        self.texture =
            Some(ctx.load_texture("livestack-test", image, egui::TextureOptions::LINEAR));
        self.shown = self.selected;
    }

    /// Show a note without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_note(&mut self, note: Result<Done, String>) {
        self.note = Some(note);
    }

    /// Ask the stop question (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn ask_stop(&mut self) {
        self.confirm_stop = self.selected;
    }

    /// Whether a question is open.
    #[cfg(test)]
    pub(crate) fn asking(&self) -> bool {
        self.confirm_stop.is_some() || self.confirm_remove.is_some()
    }

    /// The selected session, for tests.
    #[cfg(test)]
    pub(crate) fn selected(&self) -> Option<Uuid> {
        self.selected
    }

    /// Take the result of a request.
    pub(crate) fn apply(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Listed(result) => {
                self.pending = false;
                if let Ok(list) = &result
                    && !self
                        .selected
                        .is_some_and(|id| list.items.iter().any(|s| s.id == id))
                {
                    self.selected = opened_first(&list.items);
                    self.preview_stale = true;
                }
                self.list = Some(result);
                self.next = Some(Instant::now() + REFRESH);
            }
            Update::Changed(result) => {
                self.working = false;
                self.stale = true;
                self.preview_stale = true;
                match result {
                    Ok((done, id)) => {
                        if let Some(id) = id {
                            self.selected = Some(id);
                        } else {
                            self.selected = None;
                            self.texture = None;
                            self.shown = None;
                            self.composite = None;
                        }
                        self.note = Some(Ok(done));
                    }
                    Err(error) => self.note = Some(Err(error)),
                }
            }
            Update::Previewed(id, result) => {
                self.preview_pending = false;
                self.next = Some(Instant::now() + REFRESH);
                match result {
                    Ok(image) => {
                        self.texture = Some(ctx.load_texture(
                            "livestack-stack",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                        self.shown = Some(id);
                        self.preview_error = None;
                    }
                    // A session without a stack yet has nothing to show; that is not an error.
                    Err(error) => {
                        if self.shown == Some(id) {
                            self.shown = None;
                            self.texture = None;
                        }
                        self.preview_error = Some(error);
                    }
                }
            }
            Update::Composited(result) => {
                self.composite_pending = false;
                match result {
                    Ok(image) => {
                        self.composite = Some(ctx.load_texture(
                            "livestack-composite",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                    Err(error) => self.composite_error = Some(error),
                }
            }
        }
    }

    fn selected_session(&self) -> Option<&LivestackSession> {
        let id = self.selected?;
        self.list
            .as_ref()?
            .as_ref()
            .ok()?
            .items
            .iter()
            .find(|session| session.id == id)
    }

    /// The requests the panel needs now: the first list, a refresh after an event, the preview.
    fn due(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.started {
            self.started = true;
            self.pending = true;
            actions.push(Action::List);
            return actions;
        }
        let ready = self.next.is_none_or(|at| Instant::now() >= at);
        if self.stale && !self.pending && ready {
            self.stale = false;
            self.pending = true;
            actions.push(Action::List);
        }
        if self.preview_stale
            && !self.preview_pending
            && ready
            && let Some(session) = self.selected_session()
            && session.width.is_some()
        {
            let id = session.id;
            self.preview_stale = false;
            self.preview_pending = true;
            actions.push(Action::Preview(id));
        }
        actions
    }

    /// Draw the panel and return what to run.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        colour: &crate::theme::Tokens,
    ) -> Vec<Action> {
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return Vec::new();
        }
        let mut actions = self.due();
        // A refresh timer for sessions that change without an event for a while.
        ui.ctx().request_repaint_after(REFRESH);
        egui::ScrollArea::vertical()
            .id_salt("livestack-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(960.0));
                self.body(ui, language, colour, &mut actions);
            });
        self.dialogs(ui.ctx(), language, &mut actions);
        actions
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        tokens: &crate::theme::Tokens,
        actions: &mut Vec<Action>,
    ) {
        match self.list.clone() {
            None => {
                Card::new().loading(true).show(ui, |ui| {
                    busy(ui, language.t("platform-loading"));
                });
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error);
                if ui
                    .add(Button::secondary(language.t("platform-retry")))
                    .clicked()
                {
                    self.list = None;
                    self.pending = true;
                    actions.push(Action::List);
                }
            }
            Some(Ok(list)) => {
                self.sessions(ui, language, &list, actions);
                card_gap(ui);
                if let Some(session) = self.selected_session().cloned() {
                    self.detail(ui, language, tokens, &list, &session, actions);
                    card_gap(ui);
                }
                self.composite(ui, language, tokens, &list, actions);
            }
        }
    }

    fn sessions(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        list: &LivestackSessionList,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-live-sessions"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-live-intro"));
                if list.items.is_empty() {
                    muted(ui, language.t("platform-live-none"));
                }
                if self.selected.is_none() {
                    // After a removal there is no session card to carry the result.
                    self.note_line(ui, language);
                }
                for session in &list.items {
                    let (status, words) = state_words(session.state, language);
                    let label = session_label(session, language);
                    ui.horizontal_wrapped(|ui| {
                        let selected = self.selected == Some(session.id);
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            self.selected = Some(session.id);
                            self.preview_stale = true;
                            self.note = None;
                        }
                        ui.add(Chip::new(status, words));
                    });
                }
                ui.separator();
                self.new_session(ui, language, actions);
            });
    }

    fn new_session(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        ui.label(RichText::new(language.t("platform-live-new")).strong());
        ui.horizontal_wrapped(|ui| {
            Field::new(language.t("platform-live-target"))
                .width(FieldWidth::Default)
                .hint(language.t("platform-live-any"))
                .text(ui, &mut self.form.target);
            Field::new(language.t("platform-live-filter"))
                .width(FieldWidth::Narrow)
                .hint(language.t("platform-live-any"))
                .text(ui, &mut self.form.filter);
        });
        ui.horizontal_wrapped(|ui| {
            let binnings = [
                (None, language.t("platform-live-binning-auto")),
                (Some(1_u8), "1x1"),
                (Some(2), "2x2"),
                (Some(3), "3x3"),
                (Some(4), "4x4"),
            ];
            Field::new(language.t("platform-live-binning"))
                .width(FieldWidth::Default)
                .choice(ui, &mut self.form.binning, &binnings);
            let combines = [
                (LivestackCombine::Mean, language.t("platform-live-mean")),
                (
                    LivestackCombine::KappaSigma,
                    language.t("platform-live-kappa"),
                ),
            ];
            Field::new(language.t("platform-live-combine"))
                .width(FieldWidth::Default)
                .choice(ui, &mut self.form.combine, &combines);
        });
        if ui
            .add_enabled(
                !self.working,
                Button::primary(language.t("platform-live-start")),
            )
            .on_hover_text(language.t("platform-live-start-hint"))
            .clicked()
        {
            let text = |value: &str| {
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_owned())
            };
            self.working = true;
            self.note = None;
            actions.push(Action::Create(Box::new(LivestackSessionCreate {
                target: text(&self.form.target),
                filter: text(&self.form.filter),
                binning: self.form.binning,
                combine: Some(self.form.combine),
                kappa: None,
                hfr_factor: None,
            })));
        }
    }

    fn detail(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        tokens: &crate::theme::Tokens,
        list: &LivestackSessionList,
        session: &LivestackSession,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-live-stack"))
            .fill_width()
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(Readout::new(
                        language.t("platform-live-frames"),
                        &session.frames.to_string(),
                    ));
                    ui.add(Readout::new(
                        language.t("platform-live-rejected"),
                        &session.rejected_frames.to_string(),
                    ));
                    ui.add(Readout::new(
                        language.t("platform-live-dropped"),
                        &list.dropped_frames.to_string(),
                    ));
                });
                if let Some(line) = rejections(&session.rejections, language) {
                    muted(ui, line);
                }
                muted(
                    ui,
                    tr!(
                        language,
                        "platform-live-memory",
                        used = language.size(session.memory_bytes),
                        total = language.size(list.memory_used_bytes),
                        budget = language.size(list.memory_budget_bytes)
                    ),
                );
                if let Some(reason) = &session.reason {
                    status_text(
                        ui,
                        Severity::Danger,
                        language
                            .error_text(reason, &BTreeMap::new())
                            .unwrap_or_else(|| reason.clone()),
                    );
                }
                self.preview(ui, language, tokens, session);
                self.session_buttons(ui, language, session, actions);
                self.note_line(ui, language);
            });
    }

    fn preview(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        tokens: &crate::theme::Tokens,
        session: &LivestackSession,
    ) {
        let shows_session = self.shown == Some(session.id);
        match (&self.texture, shows_session) {
            (Some(texture), true) => {
                let size = texture.resolution_vec2();
                let width = ui.available_width().min(size.x.max(1.0));
                let height_cap = ui.ctx().content_rect().height() * PREVIEW_HEIGHT_SHARE;
                let scale = (width / size.x.max(1.0)).min(height_cap / size.y.max(1.0));
                ui.add(
                    egui::Image::new((texture.id(), size * scale))
                        .tint(tokens.color.texture_tint())
                        .alt_text(language.t("platform-live-preview-alt")),
                );
            }
            _ if self.preview_pending || session.width.is_none() => {
                if session.state == LivestackSessionState::Waiting || session.width.is_none() {
                    muted(ui, language.t("platform-live-no-stack"));
                } else {
                    busy(ui, language.t("platform-live-preview-loading"));
                }
            }
            _ => {
                if let Some(error) = &self.preview_error {
                    status_text(ui, Severity::Danger, error.as_str());
                } else {
                    muted(ui, language.t("platform-live-no-stack"));
                }
            }
        }
    }

    fn session_buttons(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        session: &LivestackSession,
        actions: &mut Vec<Action>,
    ) {
        let active = matches!(
            session.state,
            LivestackSessionState::Waiting | LivestackSessionState::Running
        );
        ui.horizontal_wrapped(|ui| {
            if active {
                if ui
                    .add_enabled(
                        !self.working,
                        Button::secondary(language.t("platform-live-stop")),
                    )
                    .clicked()
                {
                    self.confirm_stop = Some(session.id);
                }
            } else if ui
                .add_enabled(
                    !self.working,
                    Button::secondary(language.t("platform-live-restart")),
                )
                .clicked()
            {
                self.working = true;
                actions.push(Action::Start(session.id));
            }
            if ui
                .add_enabled(
                    !self.working
                        && session.width.is_some()
                        && session.state != LivestackSessionState::Stopped,
                    Button::primary(language.t("platform-live-save")),
                )
                .on_hover_text(language.t("platform-live-save-hint"))
                .clicked()
            {
                self.working = true;
                self.note = None;
                actions.push(Action::Save(session.id));
            }
            if ui
                .add_enabled(
                    !self.working,
                    Button::quiet(language.t("platform-live-remove")),
                )
                .clicked()
            {
                self.confirm_remove = Some(session.id);
            }
        });
        if self.working {
            busy(ui, language.t("platform-working"));
        }
    }

    fn note_line(&self, ui: &mut egui::Ui, language: Language) {
        match &self.note {
            Some(Ok(Done::Saved { images, frames })) => {
                status_text(
                    ui,
                    Severity::Success,
                    tr!(
                        language,
                        "platform-live-saved",
                        images = u64::from(*images),
                        frames = u64::from(*frames)
                    ),
                );
            }
            Some(Ok(Done::Stopped)) => {
                status_text(ui, Severity::Info, language.t("platform-live-stopped-note"));
            }
            Some(Ok(Done::Started)) => {
                status_text(
                    ui,
                    Severity::Success,
                    language.t("platform-live-started-note"),
                );
            }
            Some(Ok(Done::Removed)) => {
                status_text(ui, Severity::Info, language.t("platform-live-removed-note"));
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error.as_str());
            }
            None => {}
        }
    }

    fn composite(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        tokens: &crate::theme::Tokens,
        list: &LivestackSessionList,
        actions: &mut Vec<Action>,
    ) {
        let mono: Vec<&LivestackSession> = list
            .items
            .iter()
            .filter(|session| session.channels == Some(1))
            .collect();
        Card::new()
            .title(language.t("platform-live-composite"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-live-composite-hint"));
                if mono.len() < 2 {
                    muted(ui, language.t("platform-live-composite-need"));
                    return;
                }
                let labels = channel_labels(language);
                let none = language.t("platform-live-composite-none");
                ui.horizontal_wrapped(|ui| {
                    for (slot, label) in labels.iter().enumerate() {
                        let mut options: Vec<(Option<Uuid>, String)> =
                            vec![(None, none.to_owned())];
                        options.extend(
                            mono.iter().map(|session| {
                                (Some(session.id), session_label(session, language))
                            }),
                        );
                        let refs: Vec<(Option<Uuid>, &str)> = options
                            .iter()
                            .map(|(id, name)| (*id, name.as_str()))
                            .collect();
                        Field::new(label).width(FieldWidth::Default).choice(
                            ui,
                            &mut self.rgb[slot],
                            &refs,
                        );
                    }
                });
                let chosen = self.rgb.iter().flatten().count();
                if ui
                    .add_enabled(
                        chosen >= 1 && !self.composite_pending,
                        Button::secondary(language.t("platform-live-composite-build")),
                    )
                    .clicked()
                {
                    self.composite_pending = true;
                    self.composite_error = None;
                    actions.push(Action::Composite {
                        red: self.rgb[0],
                        green: self.rgb[1],
                        blue: self.rgb[2],
                    });
                }
                if self.composite_pending {
                    busy(ui, language.t("platform-working"));
                }
                if let Some(error) = &self.composite_error {
                    status_text(ui, Severity::Danger, error.as_str());
                }
                if let Some(texture) = &self.composite {
                    let size = texture.resolution_vec2();
                    let width = ui.available_width().min(size.x.max(1.0));
                    let height_cap = ui.ctx().content_rect().height() * PREVIEW_HEIGHT_SHARE;
                    let scale = (width / size.x.max(1.0)).min(height_cap / size.y.max(1.0));
                    ui.add(
                        egui::Image::new((texture.id(), size * scale))
                            .tint(tokens.color.texture_tint())
                            .alt_text(language.t("platform-live-composite-alt")),
                    );
                }
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        if let Some(id) = self.confirm_stop {
            let mut stop = false;
            let mut keep = false;
            let dialog = Dialog::new(
                "livestack-stop",
                DialogSize::Small,
                language.t("platform-live-stop-title"),
            )
            .show(ctx, |ui, first| {
                ui.label(language.t("platform-live-stop-body"));
                let buttons = dialog_actions(
                    ui,
                    Button::danger(language.t("platform-live-stop")),
                    Button::secondary(language.t("platform-live-keep-running")),
                    first,
                );
                stop = buttons.commit.clicked();
                keep = buttons.safe.clicked();
            });
            if stop {
                self.confirm_stop = None;
                self.working = true;
                actions.push(Action::Stop(id));
            } else if keep || dialog.close_requested {
                self.confirm_stop = None;
            }
        }
        if let Some(id) = self.confirm_remove {
            let mut remove = false;
            let mut keep = false;
            let dialog = Dialog::new(
                "livestack-remove",
                DialogSize::Small,
                language.t("platform-live-remove-title"),
            )
            .show(ctx, |ui, first| {
                ui.label(language.t("platform-live-remove-body"));
                let buttons = dialog_actions(
                    ui,
                    Button::danger(language.t("platform-live-remove")),
                    Button::secondary(language.t("platform-live-keep")),
                    first,
                );
                remove = buttons.commit.clicked();
                keep = buttons.safe.clicked();
            });
            if remove {
                self.confirm_remove = None;
                self.working = true;
                actions.push(Action::Remove(id));
            } else if keep || dialog.close_requested {
                self.confirm_remove = None;
            }
        }
    }
}

/// "Not stacked: Too few stars 3, ...", or nothing while every frame was used. Reasons this app
/// does not know count together as another reason.
fn rejections(counts: &BTreeMap<String, u32>, language: Language) -> Option<String> {
    let mut sum: Vec<(&str, u32)> = Vec::new();
    for (reason, count) in counts {
        let text = language
            .t_dynamic("platform-live-reason-", reason)
            .unwrap_or_else(|| language.t("platform-live-reason-other"));
        match sum.iter_mut().find(|known| known.0 == text) {
            Some(known) => known.1 += count,
            None => sum.push((text, *count)),
        }
    }
    let list: Vec<_> = sum
        .iter()
        .map(|(text, count)| format!("{text} {count}"))
        .collect();
    (!list.is_empty()).then(|| {
        format!(
            "{} {}",
            language.t("platform-live-reasons"),
            list.join(", ")
        )
    })
}

/// `M 42, L` or `all targets, all filters` for a session.
fn session_label(session: &LivestackSession, language: Language) -> String {
    let any = language.t("platform-live-any");
    tr!(
        language,
        "platform-live-session-line",
        target = session.target.as_deref().unwrap_or(any),
        filter = session.filter.as_deref().unwrap_or(any),
        frames = u64::from(session.frames)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx as _;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable as _};

    type Bench = (Panel, Vec<Action>);

    fn session(id: u128) -> serde_json::Value {
        serde_json::json!({
            "id": Uuid::from_u128(id), "state": "running", "binning": 1, "combine": "mean",
            "frames": 3, "rejectedFrames": 0, "rejections": {}, "memoryBytes": 0,
            "width": 4, "height": 4, "channels": 1, "kappa": 2.5, "rejectedSamples": 0,
            "startedAt": "2026-12-21T01:00:00Z",
            "masters": {"bias": false, "dark": false, "flat": false}
        })
    }

    fn panel() -> Panel {
        let list = serde_json::from_value(serde_json::json!({
            "items": [session(1), session(2)], "droppedFrames": 0,
            "memoryUsedBytes": 0, "memoryBudgetBytes": 1000
        }))
        .unwrap();
        let mut panel = Panel::default();
        panel.set_list(list);
        panel
    }

    fn picture() -> egui::ColorImage {
        egui::ColorImage::filled([4, 4], egui::Color32::GRAY)
    }

    fn harness(panel: Panel) -> Harness<'static, Bench> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 2000.0))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut Bench| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                let tokens = crate::theme::tokens(ui.ctx());
                                sent.extend(panel.show(ui, Language::English, true, &tokens));
                            },
                        );
                    }
                },
                (panel, Vec::new()),
            );
        h.run_steps(5);
        h
    }

    #[test]
    fn the_session_that_is_stacking_opens_first() {
        let mut items: Vec<LivestackSession> = (1..=3)
            .map(|id| serde_json::from_value(session(id)).unwrap())
            .collect();
        items[0].state = LivestackSessionState::Stopped;
        items[2].state = LivestackSessionState::Failed;
        assert_eq!(opened_first(&items), Some(Uuid::from_u128(2)));
        items[1].state = LivestackSessionState::Stopped;
        assert_eq!(opened_first(&items), Some(Uuid::from_u128(1)));
        assert_eq!(opened_first(&[]), None);
    }

    #[test]
    fn a_composite_leaves_the_previews_alone_and_shows_its_error() {
        let mut h = harness(panel());
        let ctx = h.ctx.clone();
        let panel = &mut h.state_mut().0;
        panel.apply(&ctx, Update::Composited(Ok(picture())));
        panel.selected = Some(Uuid::from_u128(2));
        panel.preview_stale = true;
        panel.preview_pending = false;
        panel.next = None;
        h.run_steps(3);
        assert!(
            h.state()
                .1
                .iter()
                .any(|a| matches!(a, Action::Preview(id) if *id == Uuid::from_u128(2)))
        );
        let panel = &mut h.state_mut().0;
        panel.apply(&ctx, Update::Previewed(Uuid::from_u128(2), Ok(picture())));
        panel.apply(&ctx, Update::Composited(Err("Sizes differ".to_owned())));
        h.run_steps(3);
        assert!(h.query_by_label("Sizes differ").is_some());
    }

    #[test]
    fn binning_is_left_to_the_daemon_at_first() {
        let mut h = harness(panel());
        h.get_by_label(Language::English.t("platform-live-start"))
            .click();
        h.run_steps(3);
        assert!(
            h.state()
                .1
                .iter()
                .any(|a| matches!(a, Action::Create(request) if request.binning.is_none()))
        );
    }
}
