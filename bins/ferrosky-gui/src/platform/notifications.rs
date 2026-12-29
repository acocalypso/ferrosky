// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Notifications: channels (ntfy, Pushover, Discord, webhook), the rules they listen
//! to, a test that follows its job, the recent deliveries and the session reports.
//!
//! Secrets are write-only. The daemon only says whether a secret is set, so a field stays empty
//! (the stored value is kept), takes a new value, or is cleared with its check box.

use super::{busy, card_gap, duration_text, muted, when};
use crate::i18n::tr;
use crate::theme::components::Dialog;
use crate::theme::components::{
    Banner, Button, Card, Check, Chip, DialogSize, Field, FieldWidth, Severity, Status,
    dialog_actions, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ReportFormat, job_result};
use ferrosky_proto::{
    ChannelSettingsInput, ChannelSettingsView, DeliveryOutcome, NotificationChannel,
    NotificationChannelInput, NotificationCounters, NotificationDelivery, NotificationJobResult,
    NotificationRule, NotificationRuleInfo, NotificationSecretInput, ReportCloseReason,
    ReportSendRequest, ReportSummary, Uuid,
};
use serde_json::json;

/// Product names are the same in every language.
const NTFY: &str = "ntfy";
const PUSHOVER: &str = "Pushover";
const DISCORD: &str = "Discord";
const WEBHOOK: &str = "Webhook";

/// How many recent deliveries the page lists.
const DELIVERY_ROWS: usize = 8;
/// How many session reports the page lists.
const REPORT_ROWS: usize = 6;

/// A kind of channel the daemon can send to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ntfy,
    Pushover,
    Discord,
    Webhook,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Ntfy, Self::Pushover, Self::Discord, Self::Webhook];

    fn api(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Pushover => "pushover",
            Self::Discord => "discord",
            Self::Webhook => "webhook",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ntfy => NTFY,
            Self::Pushover => PUSHOVER,
            Self::Discord => DISCORD,
            Self::Webhook => WEBHOOK,
        }
    }

    fn of(settings: &ChannelSettingsView) -> Self {
        match settings {
            ChannelSettingsView::Ntfy { .. } => Self::Ntfy,
            ChannelSettingsView::Pushover { .. } => Self::Pushover,
            ChannelSettingsView::Discord { .. } => Self::Discord,
            ChannelSettingsView::Webhook { .. } => Self::Webhook,
        }
    }
}

/// The words of a rule in the interface language.
pub(crate) fn rule_label(rule: NotificationRule, language: Language) -> &'static str {
    match rule {
        NotificationRule::SequenceFinished => language.t("platform-rule-sequence-finished"),
        NotificationRule::SequenceFailed => language.t("platform-rule-sequence-failed"),
        NotificationRule::JobFailed => language.t("platform-rule-job-failed"),
        NotificationRule::DeviceLost => language.t("platform-rule-device-lost"),
        NotificationRule::SafetyUnsafe => language.t("platform-rule-safety-unsafe"),
        NotificationRule::GuidingLost => language.t("platform-rule-guiding-lost"),
        NotificationRule::MeridianFlipFailed => language.t("platform-rule-flip-failed"),
        NotificationRule::PromptOpened => language.t("platform-rule-prompt-opened"),
        NotificationRule::ImageSaveFailed => language.t("platform-rule-save-failed"),
        NotificationRule::SessionReport => language.t("platform-rule-session-report"),
    }
}

fn close_label(reason: ReportCloseReason, language: Language) -> &'static str {
    match reason {
        ReportCloseReason::SequenceFinished => language.t("platform-close-finished"),
        ReportCloseReason::SequenceFailed => language.t("platform-close-failed"),
        ReportCloseReason::SequenceStopped => language.t("platform-close-stopped"),
        ReportCloseReason::Manual => language.t("platform-close-manual"),
        ReportCloseReason::Dawn => language.t("platform-close-dawn"),
    }
}

/// Everything the page lists, read in one go.
#[derive(Clone, Debug)]
pub(crate) struct Data {
    pub(crate) channels: Vec<NotificationChannel>,
    pub(crate) rules: Vec<NotificationRuleInfo>,
    pub(crate) deliveries: Vec<NotificationDelivery>,
    pub(crate) counters: NotificationCounters,
    pub(crate) reports: Vec<ReportSummary>,
}

/// A secret field of the editor.
#[derive(Clone, Debug, Default)]
struct Secret {
    value: String,
    was_set: bool,
    clear: bool,
}

impl Secret {
    fn stored(set: bool) -> Self {
        Self {
            was_set: set,
            ..Self::default()
        }
    }

    fn input(&self) -> Option<NotificationSecretInput> {
        if self.clear {
            Some(NotificationSecretInput::Value(String::new()))
        } else if self.value.trim().is_empty() {
            None
        } else {
            Some(NotificationSecretInput::Value(self.value.trim().to_owned()))
        }
    }

    /// Whether the channel will hold a value after saving.
    fn will_be_set(&self) -> bool {
        !self.clear && (self.was_set || !self.value.trim().is_empty())
    }
}

/// Why the daemon did not save a channel: the whole answer and what it says about single fields.
#[derive(Clone, Debug, Default)]
pub(crate) struct Refused {
    text: String,
    /// JSON pointer of the field and the reason in words.
    fields: Vec<(String, String)>,
}

impl Refused {
    fn of(error: &ferrosky_client::ClientError) -> Self {
        let language = crate::i18n::error_language();
        let fields = error
            .problem()
            .map_or_else(Vec::new, crate::i18n::refused_values)
            .iter()
            .map(|item| {
                let why = crate::i18n::refused_value_text(item, language);
                (item.pointer.clone(), why)
            })
            .collect();
        Self {
            text: text(error),
            fields,
        }
    }
}

/// The daemon takes `http` and `https` addresses only.
fn web_address(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    value.starts_with("http://") || value.starts_with("https://")
}

/// The channel form: a new channel or a copy of an existing one.
#[derive(Clone, Debug)]
pub(crate) struct Editor {
    id: Option<Uuid>,
    etag: Option<String>,
    name: String,
    enabled: bool,
    kind: Kind,
    rules: Vec<(NotificationRule, bool)>,
    server: String,
    topic: String,
    api_url: String,
    device: String,
    token: Secret,
    app_token: Secret,
    user_key: Secret,
    discord: Secret,
    url_secret: Secret,
    /// Fields the user has left; errors show only for these or after a save attempt.
    attempted: bool,
    error: Option<String>,
    /// What the daemon said about single fields at the last save.
    refused: Vec<(String, String)>,
}

impl Editor {
    fn new(kind: Kind, rules: &[NotificationRuleInfo]) -> Self {
        Self {
            id: None,
            etag: None,
            name: String::new(),
            enabled: true,
            kind,
            rules: NotificationRule::ALL
                .iter()
                .map(|rule| {
                    let on = rules
                        .iter()
                        .find(|info| info.id == *rule)
                        .is_some_and(|info| info.default_enabled);
                    (*rule, on)
                })
                .collect(),
            server: String::new(),
            topic: String::new(),
            api_url: String::new(),
            device: String::new(),
            token: Secret::default(),
            app_token: Secret::default(),
            user_key: Secret::default(),
            discord: Secret::default(),
            url_secret: Secret::default(),
            attempted: false,
            error: None,
            refused: Vec::new(),
        }
    }

    fn of(channel: &NotificationChannel) -> Self {
        let mut editor = Self::new(Kind::of(&channel.settings), &[]);
        editor.id = Some(channel.id);
        editor.etag = Some(channel.etag.clone());
        editor.name.clone_from(&channel.name);
        editor.enabled = channel.enabled;
        for (rule, on) in &mut editor.rules {
            *on = channel.rules.contains(rule);
        }
        match &channel.settings {
            ChannelSettingsView::Ntfy {
                server,
                topic,
                token,
            } => {
                editor.server.clone_from(server);
                editor.topic.clone_from(topic);
                editor.token = Secret::stored(token.set);
            }
            ChannelSettingsView::Pushover {
                api_url,
                app_token,
                user_key,
                device,
            } => {
                editor.api_url.clone_from(api_url);
                editor.device = device.clone().unwrap_or_default();
                editor.app_token = Secret::stored(app_token.set);
                editor.user_key = Secret::stored(user_key.set);
            }
            ChannelSettingsView::Discord { webhook_url } => {
                editor.discord = Secret::stored(webhook_url.set);
            }
            ChannelSettingsView::Webhook { url, token } => {
                editor.url_secret = Secret::stored(url.set);
                editor.token = Secret::stored(token.set);
            }
        }
        editor
    }

    fn name_error(&self, language: Language) -> Option<&'static str> {
        let length = self.name.trim().chars().count();
        (length == 0 || length > 64).then(|| language.t("platform-notify-name-invalid"))
    }

    /// The first required field that is empty, as an error text.
    fn missing(&self, language: Language) -> Option<&'static str> {
        let message = language.t("platform-notify-required");
        match self.kind {
            Kind::Ntfy => self.topic.trim().is_empty().then_some(message),
            Kind::Pushover => {
                (!self.app_token.will_be_set() || !self.user_key.will_be_set()).then_some(message)
            }
            Kind::Discord => (!self.discord.will_be_set()).then_some(message),
            Kind::Webhook => (!self.url_secret.will_be_set()).then_some(message),
        }
    }

    /// The topic as the ntfy servers take it: 1 to 64 letters, digits, `-` or `_`.
    fn topic_error(&self, language: Language) -> Option<&'static str> {
        let topic = self.topic.trim();
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if topic.is_empty() {
            Some(language.t("platform-notify-required"))
        } else if topic.len() > 64 || !topic.chars().all(allowed) {
            Some(language.t("platform-notify-topic-invalid"))
        } else {
            None
        }
    }

    /// An address that was typed and is not a web address.
    fn url_error(value: &str, language: Language) -> Option<&'static str> {
        (!value.trim().is_empty() && !web_address(value))
            .then(|| language.t("platform-notify-url-invalid"))
    }

    fn format_error(&self, language: Language) -> Option<&'static str> {
        match self.kind {
            Kind::Ntfy => self
                .topic_error(language)
                .or_else(|| Self::url_error(&self.server, language)),
            Kind::Pushover => Self::url_error(&self.api_url, language),
            Kind::Discord => Self::url_error(&self.discord.value, language),
            Kind::Webhook => Self::url_error(&self.url_secret.value, language),
        }
    }

    fn valid(&self, language: Language) -> bool {
        self.name_error(language).is_none()
            && self.missing(language).is_none()
            && self.format_error(language).is_none()
    }

    fn input(&self) -> NotificationChannelInput {
        let text = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        };
        let settings = match self.kind {
            Kind::Ntfy => ChannelSettingsInput::Ntfy {
                server: text(&self.server),
                topic: self.topic.trim().to_owned(),
                token: self.token.input(),
            },
            Kind::Pushover => ChannelSettingsInput::Pushover {
                api_url: text(&self.api_url),
                app_token: self.app_token.input(),
                user_key: self.user_key.input(),
                device: text(&self.device),
            },
            Kind::Discord => ChannelSettingsInput::Discord {
                webhook_url: self.discord.input(),
            },
            Kind::Webhook => ChannelSettingsInput::Webhook {
                url: self.url_secret.input(),
                token: self.token.input(),
            },
        };
        NotificationChannelInput {
            name: self.name.trim().to_owned(),
            enabled: Some(self.enabled),
            rules: Some(
                self.rules
                    .iter()
                    .filter(|(_, on)| *on)
                    .map(|(rule, _)| *rule)
                    .collect(),
            ),
            settings,
        }
    }
}

/// What the page shows of the daemon.
#[derive(Clone, Debug, Default)]
enum Load {
    #[default]
    Idle,
    Loading,
    Ready(Box<Data>),
    Failed(String),
}

/// The test of one channel, following its job.
#[derive(Clone, Debug)]
struct Test {
    channel: Uuid,
    name: String,
    outcome: Option<Result<(), String>>,
}

/// A result line below the report list.
#[derive(Clone, Debug)]
enum Note {
    Sent(Result<(u32, u32), String>),
    Closed(Result<(), String>),
}

/// A report opened as Markdown.
#[derive(Clone, Debug)]
struct Opened {
    id: Uuid,
    text: String,
}

/// A request to run against the daemon.
#[derive(Clone, Debug)]
pub(crate) enum Action {
    Load,
    Save {
        id: Option<Uuid>,
        etag: Option<String>,
        input: Box<NotificationChannelInput>,
    },
    Delete {
        id: Uuid,
        etag: String,
    },
    Test(Uuid),
    Send(Uuid),
    Open(Uuid),
    CloseSession,
}

/// The result of an [`Action`].
#[derive(Clone, Debug)]
pub(crate) enum Update {
    Loaded(Result<Box<Data>, String>),
    Saved(Result<(), Refused>),
    Deleted(Result<(), String>),
    Tested(Uuid, Result<(), String>),
    Sent(Result<(u32, u32), String>),
    Opened(Result<(Uuid, String), String>),
    Closed(Result<(), String>),
}

fn text(error: &ferrosky_client::ClientError) -> String {
    super::super::i18n::client_error_text(error)
}

impl Action {
    /// Run the request. Jobs are followed until they finish.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::Load => Update::Loaded(load(&client).await.map(Box::new).map_err(|e| text(&e))),
            Self::Save { id, etag, input } => Update::Saved(
                match id {
                    Some(id) => client
                        .replace_notification_channel(id, etag.as_deref(), &input)
                        .await
                        .map(|_| ()),
                    None => client.create_notification_channel(&input).await.map(|_| ()),
                }
                .map_err(|e| Refused::of(&e)),
            ),
            Self::Delete { id, etag } => Update::Deleted(
                client
                    .delete_notification_channel(id, Some(&etag))
                    .await
                    .map_err(|e| text(&e)),
            ),
            Self::Test(id) => Update::Tested(
                id,
                client
                    .run_job(
                        &format!("/notifications/channels/{id}/test"),
                        &json!({}),
                        super::JOB_WAIT,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| text(&e)),
            ),
            Self::Send(id) => Update::Sent(
                client
                    .run_job(
                        &format!("/notifications/reports/{id}/send"),
                        &ReportSendRequest { channel_ids: None },
                        super::JOB_WAIT,
                    )
                    .await
                    .and_then(|job| job_result::<NotificationJobResult>(&job))
                    .map(|result| {
                        (
                            u32::try_from(result.delivered.len()).unwrap_or(u32::MAX),
                            u32::try_from(result.failed.len()).unwrap_or(u32::MAX),
                        )
                    })
                    .map_err(|e| text(&e)),
            ),
            Self::Open(id) => Update::Opened(
                client
                    .session_report_text(&id.to_string(), ReportFormat::Markdown)
                    .await
                    .map(|body| (id, body))
                    .map_err(|e| text(&e)),
            ),
            Self::CloseSession => Update::Closed(
                client
                    .close_session_report()
                    .await
                    .map(|_| ())
                    .map_err(|e| text(&e)),
            ),
        }
    }
}

async fn load(client: &Client) -> Result<Data, ferrosky_client::ClientError> {
    let (channels, rules, deliveries, reports) = tokio::try_join!(
        client.notification_channels(),
        client.notification_rules(),
        client.notification_deliveries(Some(20), None),
        client.session_reports(Some(10), None),
    )?;
    Ok(Data {
        channels: channels.items,
        rules: rules.items,
        deliveries: deliveries.items,
        counters: deliveries.counters,
        reports: reports.items,
    })
}

/// State of Settings > Notifications.
#[derive(Default)]
pub(crate) struct Panel {
    load: Load,
    editor: Option<Editor>,
    confirm: Option<(Uuid, String, String)>,
    test: Option<Test>,
    note: Option<Note>,
    opened: Option<Opened>,
    open_error: Option<String>,
    /// The question before the session is closed.
    closing: bool,
    pending: bool,
    stale: bool,
}

impl Panel {
    /// A notification or report event arrived: read the lists again.
    pub(crate) fn poke(&mut self) {
        self.stale = true;
    }

    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The loaded data, for tests and the walkthrough.
    #[cfg(test)]
    pub(crate) fn data(&self) -> Option<&Data> {
        match &self.load {
            Load::Ready(data) => Some(data),
            _ => None,
        }
    }

    /// Show a state without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_data(&mut self, data: Data) {
        self.load = Load::Ready(Box::new(data));
    }

    /// Show a load failure without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_failed(&mut self, error: &str) {
        self.load = Load::Failed(error.to_owned());
    }

    /// Show the loading state without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_loading(&mut self) {
        self.load = Load::Loading;
        self.pending = true;
    }

    /// Open the editor for a new channel (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn open_new(&mut self, kind: Kind) {
        let rules = match &self.load {
            Load::Ready(data) => data.rules.clone(),
            _ => Vec::new(),
        };
        self.editor = Some(Editor::new(kind, &rules));
    }

    /// Open the editor for the first channel (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn open_first(&mut self) {
        if let Load::Ready(data) = &self.load {
            self.editor = data.channels.first().map(Editor::of);
        }
    }

    /// Ask to delete the first channel (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn ask_delete_first(&mut self) {
        if let Load::Ready(data) = &self.load
            && let Some(channel) = data.channels.first()
        {
            self.confirm = Some((channel.id, channel.name.clone(), channel.etag.clone()));
        }
    }

    /// Mark a test as running or finished (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_test(
        &mut self,
        channel: Uuid,
        name: &str,
        outcome: Option<Result<(), String>>,
    ) {
        self.test = Some(Test {
            channel,
            name: name.to_owned(),
            outcome,
        });
    }

    /// Show an opened report (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_opened(&mut self, id: Uuid, text: &str) {
        self.opened = Some(Opened {
            id,
            text: text.to_owned(),
        });
    }

    /// Whether the editor dialog is open.
    #[cfg(test)]
    pub(crate) fn editing(&self) -> bool {
        self.editor.is_some()
    }

    /// Take the result of a request.
    pub(crate) fn apply(&mut self, update: Update) {
        self.pending = false;
        match update {
            Update::Loaded(result) => {
                self.stale = false;
                self.load = match result {
                    Ok(data) => Load::Ready(data),
                    Err(error) => Load::Failed(error),
                };
            }
            Update::Saved(result) => match result {
                Ok(()) => {
                    self.editor = None;
                    self.open_error = None;
                    self.stale = true;
                }
                Err(refused) => {
                    if let Some(editor) = &mut self.editor {
                        editor.error = Some(refused.text);
                        editor.refused = refused.fields;
                    }
                }
            },
            Update::Deleted(result) => {
                self.confirm = None;
                match result {
                    Ok(()) => {
                        self.open_error = None;
                        self.stale = true;
                    }
                    Err(error) => self.open_error = Some(error),
                }
            }
            Update::Tested(id, result) => {
                if let Some(test) = self.test.as_mut().filter(|test| test.channel == id) {
                    test.outcome = Some(result);
                }
                self.stale = true;
            }
            Update::Sent(result) => self.note = Some(Note::Sent(result)),
            Update::Opened(result) => match result {
                Ok((id, text)) => {
                    self.open_error = None;
                    self.opened = Some(Opened { id, text });
                }
                Err(error) => self.open_error = Some(error),
            },
            Update::Closed(result) => {
                self.stale = result.is_ok();
                self.note = Some(Note::Closed(result));
            }
        }
    }

    /// Draw the page and return what to run. `kinds` are the channel kinds the daemon lists.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        kinds: &[String],
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return actions;
        }
        if matches!(self.load, Load::Idle) || (self.stale && !self.pending) {
            if matches!(self.load, Load::Idle) {
                self.load = Load::Loading;
            }
            self.pending = true;
            self.stale = false;
            actions.push(Action::Load);
        }
        let allowed: Vec<Kind> = Kind::ALL
            .into_iter()
            .filter(|kind| kinds.is_empty() || kinds.iter().any(|name| name == kind.api()))
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("notifications-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(720.0));
                muted(ui, language.t("platform-notify-intro"));
                card_gap(ui);
                match self.load.clone() {
                    Load::Idle | Load::Loading => {
                        Card::new().loading(true).show(ui, |ui| {
                            busy(ui, language.t("platform-loading"));
                        });
                    }
                    Load::Failed(error) => {
                        status_text(ui, Severity::Danger, error);
                        if ui
                            .add(Button::secondary(language.t("platform-retry")))
                            .clicked()
                        {
                            self.load = Load::Loading;
                            self.pending = true;
                            actions.push(Action::Load);
                        }
                    }
                    Load::Ready(data) => {
                        self.channels(ui, language, &data, &allowed, &mut actions);
                        card_gap(ui);
                        Self::rules(ui, language, &data);
                        card_gap(ui);
                        Self::deliveries(ui, language, &data);
                        card_gap(ui);
                        self.reports(ui, language, &data, &mut actions);
                    }
                }
                if let Some(error) = &self.open_error {
                    card_gap(ui);
                    status_text(ui, Severity::Danger, error.as_str());
                }
            });
        self.dialogs(ui.ctx(), language, &allowed, &mut actions);
        // A new action makes the error of an earlier one out of date.
        if actions.iter().any(|action| !matches!(action, Action::Load)) {
            self.open_error = None;
        }
        actions
    }

    fn channels(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        data: &Data,
        allowed: &[Kind],
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-notify-channels"))
            .fill_width()
            .show(ui, |ui| {
                if data.channels.is_empty() {
                    muted(ui, language.t("platform-notify-no-channels"));
                }
                for channel in &data.channels {
                    self.channel_row(ui, language, channel, actions);
                }
                let add = ui.add_enabled(
                    !allowed.is_empty() && self.editor.is_none(),
                    Button::primary(language.t("platform-notify-add")),
                );
                if add.clicked()
                    && let Some(kind) = allowed.first()
                {
                    self.editor = Some(Editor::new(*kind, &data.rules));
                }
                if allowed.is_empty() {
                    status_text(ui, Severity::Info, language.t("platform-notify-no-kinds"));
                }
            });
    }

    fn channel_row(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        channel: &NotificationChannel,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&channel.name).strong());
            let (status, words) = if channel.enabled {
                (Status::Done, language.t("platform-notify-enabled"))
            } else {
                (Status::Offline, language.t("platform-notify-disabled"))
            };
            ui.add(Chip::new(status, words));
            muted(
                ui,
                format!("{} {}", Kind::of(&channel.settings).name(), channel.target),
            );
        });
        ui.horizontal_wrapped(|ui| {
            let testing = self
                .test
                .as_ref()
                .is_some_and(|test| test.channel == channel.id && test.outcome.is_none());
            if ui
                .add_enabled(
                    !testing,
                    Button::secondary(language.t("platform-notify-test")),
                )
                .on_hover_text(language.t("platform-notify-test-hint"))
                .clicked()
            {
                self.test = Some(Test {
                    channel: channel.id,
                    name: channel.name.clone(),
                    outcome: None,
                });
                actions.push(Action::Test(channel.id));
            }
            if ui
                .add(Button::secondary(language.t("platform-notify-edit")))
                .clicked()
            {
                self.editor = Some(Editor::of(channel));
            }
            if ui
                .add(Button::quiet(language.t("platform-notify-delete")))
                .clicked()
            {
                self.confirm = Some((channel.id, channel.name.clone(), channel.etag.clone()));
            }
        });
        if let Some(test) = self.test.as_ref().filter(|test| test.channel == channel.id) {
            match &test.outcome {
                None => busy(
                    ui,
                    &tr!(
                        language,
                        "platform-notify-testing",
                        channel = test.name.as_str()
                    ),
                ),
                Some(Ok(())) => {
                    status_text(
                        ui,
                        Severity::Success,
                        tr!(
                            language,
                            "platform-notify-test-ok",
                            channel = test.name.as_str()
                        ),
                    );
                }
                Some(Err(error)) => {
                    status_text(ui, Severity::Danger, error.as_str());
                }
            }
        }
        ui.separator();
    }

    fn rules(ui: &mut egui::Ui, language: Language, data: &Data) {
        Card::new()
            .title(language.t("platform-notify-rules"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-notify-rules-hint"));
                for info in &data.rules {
                    let channels = data
                        .channels
                        .iter()
                        .filter(|channel| channel.rules.contains(&info.id))
                        .count();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(rule_label(info.id, language));
                        muted(
                            ui,
                            tr!(
                                language,
                                "platform-notify-rule-channels",
                                count = u64::try_from(channels).unwrap_or(0)
                            ),
                        );
                    });
                }
            });
    }

    fn deliveries(ui: &mut egui::Ui, language: Language, data: &Data) {
        Card::new()
            .title(language.t("platform-notify-deliveries"))
            .fill_width()
            .show(ui, |ui| {
                let c = &data.counters;
                muted(
                    ui,
                    tr!(
                        language,
                        "platform-notify-counters",
                        delivered = c.delivered,
                        failed = c.failed,
                        coalesced = c.coalesced,
                        dropped = c.dropped
                    ),
                );
                if data.deliveries.is_empty() {
                    muted(ui, language.t("platform-notify-no-deliveries"));
                }
                for delivery in data.deliveries.iter().take(DELIVERY_ROWS) {
                    let (severity, words) = match delivery.outcome {
                        DeliveryOutcome::Delivered => {
                            (Severity::Success, language.t("platform-notify-delivered"))
                        }
                        DeliveryOutcome::Failed => {
                            (Severity::Danger, language.t("platform-notify-failed"))
                        }
                    };
                    status_text(
                        ui,
                        severity,
                        format!(
                            "{words}: {} ({}, {})",
                            delivery.title,
                            delivery.channel_name,
                            when(delivery.at)
                        ),
                    );
                    if let Some(error) = &delivery.error {
                        muted(ui, error.as_str());
                    }
                }
            });
    }

    fn reports(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        data: &Data,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-report-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-report-hint"));
                if ui
                    .add(Button::secondary(language.t("platform-report-close")))
                    .on_hover_text(language.t("platform-report-close-hint"))
                    .clicked()
                {
                    self.closing = true;
                }
                match &self.note {
                    Some(Note::Sent(Ok((delivered, failed)))) => {
                        status_text(
                            ui,
                            if *failed == 0 {
                                Severity::Success
                            } else {
                                Severity::Warning
                            },
                            tr!(
                                language,
                                "platform-report-sent",
                                delivered = u64::from(*delivered),
                                failed = u64::from(*failed)
                            ),
                        );
                    }
                    Some(Note::Closed(Ok(()))) => {
                        status_text(ui, Severity::Success, language.t("platform-report-closed"));
                    }
                    Some(Note::Sent(Err(error)) | Note::Closed(Err(error))) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    None => {}
                }
                if data.reports.is_empty() {
                    muted(ui, language.t("platform-report-none"));
                } else if data.channels.is_empty() {
                    status_text(ui, Severity::Info, language.t("platform-report-send-needs"));
                }
                for report in data.reports.iter().take(REPORT_ROWS) {
                    ui.separator();
                    ui.label(RichText::new(when(report.closed_at)).strong());
                    muted(
                        ui,
                        tr!(
                            language,
                            "platform-report-line",
                            images = u64::from(report.images),
                            exposure = duration_text(report.exposure_s),
                            reason = close_label(report.close_reason, language),
                            targets = report.targets.join(", ")
                        ),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add(Button::secondary(language.t("platform-report-open")))
                            .clicked()
                        {
                            self.open_error = None;
                            actions.push(Action::Open(report.id));
                        }
                        let sending = self.pending;
                        if ui
                            .add_enabled(
                                !sending && !data.channels.is_empty(),
                                Button::secondary(language.t("platform-report-send")),
                            )
                            .on_hover_text(language.t("platform-report-send-hint"))
                            .clicked()
                        {
                            self.note = None;
                            actions.push(Action::Send(report.id));
                        }
                    });
                }
            });
        if self.pending && !matches!(self.load, Load::Loading) {
            busy(ui, language.t("platform-working"));
        }
    }

    fn dialogs(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        allowed: &[Kind],
        actions: &mut Vec<Action>,
    ) {
        if let Some(opened) = self.opened.clone() {
            let dialog = Dialog::new(
                "report-view",
                DialogSize::Large,
                language.t("platform-report-view"),
            )
            .form(ctx, language.t("shell-close"), |ui| {
                muted(ui, opened.id.to_string());
                ui.add(egui::Label::new(RichText::new(&opened.text).monospace()).wrap());
            });
            if dialog.close_requested {
                self.opened = None;
            }
        }
        if let Some((id, name, etag)) = self.confirm.clone() {
            let mut keep = false;
            let mut delete = false;
            let dialog = Dialog::new(
                "channel-delete",
                DialogSize::Small,
                language.t("platform-notify-delete-title"),
            )
            .show(ctx, |ui, first| {
                ui.label(tr!(
                    language,
                    "platform-notify-delete-body",
                    channel = name.as_str()
                ));
                let buttons = dialog_actions(
                    ui,
                    Button::danger(language.t("platform-notify-delete")),
                    Button::secondary(language.t("platform-notify-keep")),
                    first,
                );
                delete = buttons.commit.clicked();
                keep = buttons.safe.clicked();
            });
            if delete {
                self.pending = true;
                actions.push(Action::Delete { id, etag });
            } else if keep || dialog.close_requested {
                self.confirm = None;
            }
        }
        self.close_dialog(ctx, language, actions);
        self.editor_dialog(ctx, language, allowed, actions);
    }

    /// The question before the running session is closed.
    fn close_dialog(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        if !self.closing {
            return;
        }
        let (mut close, mut keep) = (false, false);
        let dialog = Dialog::new(
            "session-close",
            DialogSize::Small,
            language.t("platform-report-close-ask"),
        )
        .show(ctx, |ui, first| {
            ui.label(language.t("platform-report-close-hint"));
            let buttons = dialog_actions(
                ui,
                Button::danger(language.t("platform-report-close")),
                Button::secondary(language.t("platform-report-keep-open")),
                first,
            );
            close = buttons.commit.clicked();
            keep = buttons.safe.clicked();
        });
        if close {
            self.closing = false;
            self.note = None;
            actions.push(Action::CloseSession);
        } else if keep || dialog.close_requested {
            self.closing = false;
        }
    }

    fn editor_dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        allowed: &[Kind],
        actions: &mut Vec<Action>,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let title = if editor.id.is_some() {
            language.t("platform-notify-edit-title")
        } else {
            language.t("platform-notify-add-title")
        };
        let mut save = false;
        let mut cancel = false;
        let busy_saving = self.pending;
        let dialog =
            Dialog::new("channel-editor", DialogSize::Medium, title).show(ctx, |ui, first| {
                crate::theme::components::Dialog::scroll_body(ui, |ui| {
                    editor_fields(ui, language, editor, allowed);
                });
                if let Some(error) = &editor.error {
                    status_text(ui, Severity::Danger, error.as_str());
                }
                let buttons = dialog_actions(
                    ui,
                    Button::primary(language.t("platform-notify-save")).loading(busy_saving),
                    Button::secondary(language.t("platform-cancel")),
                    first,
                );
                save = buttons.commit.clicked() && !busy_saving;
                cancel = buttons.safe.clicked();
            });
        if save {
            editor.attempted = true;
            editor.error = None;
            editor.refused.clear();
            if editor.valid(language) {
                self.pending = true;
                actions.push(Action::Save {
                    id: editor.id,
                    etag: editor.etag.clone(),
                    input: Box::new(editor.input()),
                });
            }
        } else if cancel || dialog.close_requested {
            self.editor = None;
        }
    }
}

/// What a secret field asks for.
struct Needs {
    required: bool,
    /// The value is a web address.
    address: bool,
    /// What the daemon said about it.
    refused: Option<String>,
}

fn secret_field(
    ui: &mut egui::Ui,
    language: Language,
    label: &str,
    secret: &mut Secret,
    attempted: bool,
    needs: &Needs,
) {
    let missing = needs.required && attempted && !secret.will_be_set();
    let format = (needs.address && attempted)
        .then(|| Editor::url_error(&secret.value, language))
        .flatten();
    let error = missing
        .then_some(language.t("platform-notify-required"))
        .or(format)
        .or(needs.refused.as_deref());
    let hint = if secret.was_set {
        language.t("platform-notify-secret-kept")
    } else {
        ""
    };
    Field::new(label)
        .width(FieldWidth::Wide)
        .hint(hint)
        .error(error)
        .text_options(ui, &mut secret.value, 1024, true);
    if secret.was_set {
        ui.add(Check::new(
            &mut secret.clear,
            language.t("platform-notify-secret-clear"),
        ));
    }
}

/// The fields of a Pushover channel.
fn pushover_fields(
    ui: &mut egui::Ui,
    language: Language,
    editor: &mut Editor,
    refused: &dyn Fn(&str) -> Option<String>,
) {
    let attempted = editor.attempted;
    let said = refused("/settings/apiUrl");
    let api_url = attempted
        .then(|| Editor::url_error(&editor.api_url, language))
        .flatten()
        .or(said.as_deref());
    Field::new(language.t("platform-notify-api-url"))
        .width(FieldWidth::Wide)
        .error(api_url)
        .hint(language.t("platform-notify-api-url-hint"))
        .text(ui, &mut editor.api_url);
    secret_field(
        ui,
        language,
        language.t("platform-notify-app-token"),
        &mut editor.app_token,
        attempted,
        &Needs {
            required: true,
            address: false,
            refused: refused("/settings/appToken"),
        },
    );
    secret_field(
        ui,
        language,
        language.t("platform-notify-user-key"),
        &mut editor.user_key,
        attempted,
        &Needs {
            required: true,
            address: false,
            refused: refused("/settings/userKey"),
        },
    );
    Field::new(language.t("platform-notify-device"))
        .width(FieldWidth::Default)
        .text(ui, &mut editor.device);
}

/// The fields of the chosen service; `refused` gives the daemon's words for a field.
fn kind_fields(
    ui: &mut egui::Ui,
    language: Language,
    editor: &mut Editor,
    refused: &dyn Fn(&str) -> Option<String>,
) {
    let attempted = editor.attempted;
    match editor.kind {
        Kind::Ntfy => {
            let said = refused("/settings/server");
            let server = attempted
                .then(|| Editor::url_error(&editor.server, language))
                .flatten()
                .or(said.as_deref());
            Field::new(language.t("platform-notify-server"))
                .width(FieldWidth::Wide)
                .error(server)
                .hint(language.t("platform-notify-server-hint"))
                .text(ui, &mut editor.server);
            let said = refused("/settings/topic");
            let topic = attempted
                .then(|| editor.topic_error(language))
                .flatten()
                .or(said.as_deref());
            Field::new(language.t("platform-notify-topic"))
                .width(FieldWidth::Wide)
                .error(topic)
                .text(ui, &mut editor.topic);
            secret_field(
                ui,
                language,
                language.t("platform-notify-token"),
                &mut editor.token,
                attempted,
                &Needs {
                    required: false,
                    address: false,
                    refused: refused("/settings/token"),
                },
            );
        }
        Kind::Pushover => pushover_fields(ui, language, editor, refused),
        Kind::Discord => {
            secret_field(
                ui,
                language,
                language.t("platform-notify-webhook-url"),
                &mut editor.discord,
                attempted,
                &Needs {
                    required: true,
                    address: true,
                    refused: refused("/settings/webhookUrl"),
                },
            );
        }
        Kind::Webhook => {
            secret_field(
                ui,
                language,
                language.t("platform-notify-webhook-url"),
                &mut editor.url_secret,
                attempted,
                &Needs {
                    required: true,
                    address: true,
                    refused: refused("/settings/url"),
                },
            );
            secret_field(
                ui,
                language,
                language.t("platform-notify-token"),
                &mut editor.token,
                attempted,
                &Needs {
                    required: false,
                    address: false,
                    refused: refused("/settings/token"),
                },
            );
        }
    }
}

fn editor_fields(ui: &mut egui::Ui, language: Language, editor: &mut Editor, allowed: &[Kind]) {
    let attempted = editor.attempted;
    // The fields borrow the editor while they are drawn.
    let fields = editor.refused.clone();
    let refused = |pointer: &str| {
        fields
            .iter()
            .find(|(field, _)| field == pointer)
            .map(|(_, why)| why.clone())
    };
    let said = refused("/name");
    Field::new(language.t("platform-notify-name"))
        .width(FieldWidth::Wide)
        .error(
            attempted
                .then(|| editor.name_error(language))
                .flatten()
                .or(said.as_deref()),
        )
        .text_options(ui, &mut editor.name, 64, false);
    if editor.id.is_none() {
        let options: Vec<(Kind, &str)> = allowed.iter().map(|kind| (*kind, kind.name())).collect();
        Field::new(language.t("platform-notify-kind")).choice(ui, &mut editor.kind, &options);
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(language.t("platform-notify-kind"));
            ui.label(RichText::new(editor.kind.name()).strong());
        });
    }
    kind_fields(ui, language, editor, &refused);
    let mut enabled = editor.enabled;
    ui.add(Check::new(
        &mut enabled,
        language.t("platform-notify-enabled-check"),
    ));
    editor.enabled = enabled;
    ui.label(RichText::new(language.t("platform-notify-rules")).strong());
    for (rule, on) in &mut editor.rules {
        ui.add(Check::new(on, rule_label(*rule, language)));
    }
}

/// A banner for a daemon that lists no channel kind (it predates notifications).
pub(crate) fn unavailable(ui: &mut egui::Ui, language: Language) {
    Banner::new(Severity::Info, language.t("platform-notify-unavailable")).show(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx as _;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable as _};

    type Bench = (Panel, Vec<Action>);

    fn harness(panel: Panel) -> Harness<'static, Bench> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 1400.0))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut Bench| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                sent.extend(panel.show(ui, Language::English, true, &[]));
                            },
                        );
                    }
                },
                (panel, Vec::new()),
            );
        h.run_steps(5);
        h
    }

    fn press(h: &mut Harness<'_, Bench>, label: &str) {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(label).click();
        h.run_steps(4);
    }

    fn empty() -> Panel {
        let mut panel = Panel::default();
        panel.set_data(Data {
            channels: Vec::new(),
            rules: Vec::new(),
            deliveries: Vec::new(),
            counters: NotificationCounters::default(),
            reports: Vec::new(),
        });
        panel
    }

    #[test]
    fn closing_the_session_asks_first_and_old_errors_go() {
        let mut panel = empty();
        panel.open_error = Some("It did not work".to_owned());
        let mut h = harness(panel);
        let close = Language::English.t("platform-report-close");
        h.get_by_label(close).click();
        h.run_steps(4);
        assert!(h.state().1.is_empty(), "nothing is sent yet");
        assert!(h.state().0.open_error.is_some());
        // The dialog's button is the last one with this name.
        h.get_all_by_label(close).last().unwrap().click();
        h.run_steps(4);
        assert!(matches!(h.state().1[..], [Action::CloseSession]));
        assert!(h.state().0.open_error.is_none());
    }

    #[test]
    fn wrong_values_are_said_at_their_field() {
        let l = Language::English;
        let mut panel = empty();
        panel.open_new(Kind::Ntfy);
        let editor = panel.editor.as_mut().unwrap();
        editor.name = "Phone".to_owned();
        editor.topic = "has space".to_owned();
        editor.server = "ntfy.sh".to_owned();
        let mut h = harness(panel);
        let save = l.t("platform-notify-save");
        press(&mut h, save);
        assert!(h.state().1.is_empty(), "nothing is sent yet");
        for id in [
            "platform-notify-topic-invalid",
            "platform-notify-url-invalid",
        ] {
            assert!(
                h.query_all_by_label_contains(l.t(id)).next().is_some(),
                "{id}"
            );
        }
        let editor = h.state_mut().0.editor.as_mut().unwrap();
        editor.topic = "roof".to_owned();
        editor.server.clear();
        h.run_steps(3);
        press(&mut h, save);
        assert!(matches!(h.state().1[..], [Action::Save { .. }]));
        h.state_mut().0.apply(Update::Saved(Err(Refused {
            text: "Refused".to_owned(),
            fields: vec![("/settings/topic".to_owned(), "Taken already".to_owned())],
        })));
        h.run_steps(4);
        assert!(
            h.query_all_by_label_contains("Taken already")
                .next()
                .is_some()
        );
    }
}
