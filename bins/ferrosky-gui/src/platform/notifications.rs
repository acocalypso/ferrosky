// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Notifications: channels (ntfy, Pushover, Discord, webhook, email), the rules they
//! listen to, a test that follows its job, the recent deliveries and how night reports are written.
//!
//! Secrets are write-only. The daemon only says whether a secret is set, so a field stays empty
//! (the stored value is kept), takes a new value, or is cleared with its check box.

use super::{busy, card_gap, muted, when};
use crate::i18n::tr;
use crate::theme::components::Dialog;
use crate::theme::components::{
    Banner, Button, Card, Check, Chip, DialogSize, Field, FieldWidth, Severity, Status,
    dialog_actions, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{
    ChannelSettingsInput, ChannelSettingsView, DeliveryOutcome, EmailSecurity, NotificationChannel,
    NotificationChannelInput, NotificationCounters, NotificationDelivery, NotificationRule,
    NotificationRuleInfo, NotificationSecretInput, ReportLanguage, ReportSettings, Uuid,
};
use serde_json::json;

/// Product names are the same in every language.
const NTFY: &str = "ntfy";
const PUSHOVER: &str = "Pushover";
const DISCORD: &str = "Discord";
const WEBHOOK: &str = "Webhook";

/// How many recent deliveries the page lists.
const DELIVERY_ROWS: usize = 8;

/// A kind of channel the daemon can send to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ntfy,
    Pushover,
    Discord,
    Webhook,
    Email,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Ntfy,
        Self::Pushover,
        Self::Discord,
        Self::Webhook,
        Self::Email,
    ];

    fn api(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Pushover => "pushover",
            Self::Discord => "discord",
            Self::Webhook => "webhook",
            Self::Email => "email",
        }
    }

    fn name(self, language: Language) -> &'static str {
        match self {
            Self::Ntfy => NTFY,
            Self::Pushover => PUSHOVER,
            Self::Discord => DISCORD,
            Self::Webhook => WEBHOOK,
            Self::Email => language.t("platform-notify-email"),
        }
    }

    fn of(settings: &ChannelSettingsView) -> Self {
        match settings {
            ChannelSettingsView::Ntfy { .. } => Self::Ntfy,
            ChannelSettingsView::Pushover { .. } => Self::Pushover,
            ChannelSettingsView::Discord { .. } => Self::Discord,
            ChannelSettingsView::Webhook { .. } => Self::Webhook,
            ChannelSettingsView::Email { .. } => Self::Email,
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
        NotificationRule::SequenceWarning => language.t("platform-rule-sequence-warning"),
        NotificationRule::SessionReport => language.t("platform-rule-session-report"),
    }
}

/// Everything the page lists, read in one go.
#[derive(Clone, Debug)]
pub(crate) struct Data {
    pub(crate) channels: Vec<NotificationChannel>,
    pub(crate) rules: Vec<NotificationRuleInfo>,
    pub(crate) deliveries: Vec<NotificationDelivery>,
    pub(crate) counters: NotificationCounters,
    /// How night reports are written; `None` when the daemon does not offer the choice.
    pub(crate) reports: Option<ReportSettings>,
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
    security: EmailSecurity,
    /// Empty for the usual port of the protection.
    port: String,
    username: String,
    password: Secret,
    from: String,
    /// Addresses separated by commas.
    to: String,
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
            security: EmailSecurity::Tls,
            port: String::new(),
            username: String::new(),
            password: Secret::default(),
            from: String::new(),
            to: String::new(),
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
            ChannelSettingsView::Email {
                server,
                port,
                security,
                username,
                password,
                from,
                to,
            } => {
                editor.server.clone_from(server);
                editor.security = *security;
                if *port != usual_port(*security) {
                    editor.port = port.to_string();
                }
                editor.username = username.clone().unwrap_or_default();
                editor.password = Secret::stored(password.set);
                editor.from.clone_from(from);
                editor.to = to.join(", ");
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
            Kind::Email => (self.server.trim().is_empty()
                || self.recipients().is_empty()
                || (self.username.trim().is_empty() && self.from.trim().is_empty()))
            .then_some(message),
        }
    }

    fn recipients(&self) -> Vec<String> {
        self.to
            .split([',', ';', '\n'])
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn port_error(&self, language: Language) -> Option<&'static str> {
        let port = self.port.trim();
        (!port.is_empty() && port.parse::<u16>().map_or(true, |port| port == 0))
            .then(|| language.t("platform-notify-port-invalid"))
    }

    /// The daemon needs a sender: its own field, or the user name when that is an address.
    fn sender_error(&self, language: Language) -> Option<&'static str> {
        let (from, username) = (self.from.trim(), self.username.trim());
        if from.is_empty() && username.is_empty() {
            Some(language.t("platform-notify-required"))
        } else if from.is_empty() && !username.contains('@') {
            Some(language.t("platform-notify-from-needed"))
        } else if !from.is_empty() && !from.contains('@') {
            Some(language.t("platform-notify-address-invalid"))
        } else {
            None
        }
    }

    fn to_error(&self, language: Language) -> Option<&'static str> {
        let to = self.recipients();
        if to.is_empty() {
            Some(language.t("platform-notify-required"))
        } else if to.len() > 10 {
            Some(language.t("platform-notify-too-many"))
        } else if to.iter().any(|address| !address.contains('@')) {
            Some(language.t("platform-notify-address-invalid"))
        } else {
            None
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
            Kind::Email => self
                .port_error(language)
                .or_else(|| self.sender_error(language))
                .or_else(|| self.to_error(language)),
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
            Kind::Email => ChannelSettingsInput::Email {
                server: self.server.trim().to_owned(),
                port: self.port.trim().parse().ok(),
                security: Some(self.security),
                username: text(&self.username),
                password: self.password.input(),
                from: text(&self.from),
                to: self.recipients(),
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

/// The port the daemon takes when none is given.
fn usual_port(security: EmailSecurity) -> u16 {
    match security {
        EmailSecurity::Tls => 465,
        EmailSecurity::StartTls => 587,
        EmailSecurity::None => 25,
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
    Reports(ReportSettings),
}

/// The result of an [`Action`].
#[derive(Clone, Debug)]
pub(crate) enum Update {
    Loaded(Result<Box<Data>, String>),
    Saved(Result<(), Refused>),
    Deleted(Result<(), String>),
    Tested(Uuid, Result<(), String>),
    Reports(Result<ReportSettings, String>),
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
            Self::Reports(settings) => Update::Reports(
                client
                    .replace_report_settings(&settings)
                    .await
                    .map_err(|e| text(&e)),
            ),
        }
    }
}

async fn load(client: &Client) -> Result<Data, ferrosky_client::ClientError> {
    let (channels, rules, deliveries) = tokio::try_join!(
        client.notification_channels(),
        client.notification_rules(),
        client.notification_deliveries(Some(20), None),
    )?;
    // A daemon before 0.2.56 has no such settings; the rest of the page still works with it.
    let reports = client.report_settings().await.ok();
    Ok(Data {
        channels: channels.items,
        rules: rules.items,
        deliveries: deliveries.items,
        counters: deliveries.counters,
        reports,
    })
}

/// State of Settings > Notifications.
#[derive(Default)]
pub(crate) struct Panel {
    load: Load,
    editor: Option<Editor>,
    confirm: Option<(Uuid, String, String)>,
    test: Option<Test>,
    open_error: Option<String>,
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
            Update::Reports(result) => match result {
                Ok(settings) => {
                    if let Load::Ready(data) = &mut self.load {
                        data.reports = Some(settings);
                    }
                }
                Err(error) => self.open_error = Some(error),
            },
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
                        if let Some(settings) = data.reports {
                            card_gap(ui);
                            self.reports(ui, language, settings, &mut actions);
                        }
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
                format!(
                    "{} {}",
                    Kind::of(&channel.settings).name(language),
                    channel.target
                ),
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

    /// How night reports are written. A change is saved at once.
    fn reports(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        settings: ReportSettings,
        actions: &mut Vec<Action>,
    ) {
        let mut edited = settings;
        Card::new()
            .title(language.t("nights-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-report-hint"));
                ui.add_enabled_ui(!self.pending, |ui| {
                    Field::new(language.t("platform-report-language")).choice(
                        ui,
                        &mut edited.language,
                        &[
                            (ReportLanguage::En, "English"),
                            (ReportLanguage::De, "Deutsch"),
                        ],
                    );
                    ui.add(Check::new(
                        &mut edited.save_page,
                        language.t("platform-report-save-page"),
                    ));
                    ui.add(Check::new(
                        &mut edited.attach_page,
                        language.t("platform-report-attach-page"),
                    ));
                });
            });
        if edited != settings {
            // The page shows the choice at once and the stored one after the answer.
            if let Load::Ready(data) = &mut self.load {
                data.reports = Some(edited);
            }
            self.pending = true;
            self.stale = true;
            actions.push(Action::Reports(edited));
        }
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
        self.editor_dialog(ctx, language, allowed, actions);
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

/// The fields of an email channel.
fn email_fields(
    ui: &mut egui::Ui,
    language: Language,
    editor: &mut Editor,
    refused: &dyn Fn(&str) -> Option<String>,
) {
    let attempted = editor.attempted;
    let required = language.t("platform-notify-required");
    let said = refused("/settings/server");
    let error = (attempted && editor.server.trim().is_empty()).then_some(required);
    Field::new(language.t("platform-notify-mail-server"))
        .width(FieldWidth::Wide)
        .hint("smtp.example.org")
        .error(error.or(said.as_deref()))
        .text(ui, &mut editor.server);
    Field::new(language.t("platform-notify-security")).choice(
        ui,
        &mut editor.security,
        &[
            (
                EmailSecurity::Tls,
                language.t("platform-notify-security-tls"),
            ),
            (
                EmailSecurity::StartTls,
                language.t("platform-notify-security-starttls"),
            ),
            (
                EmailSecurity::None,
                language.t("platform-notify-security-none"),
            ),
        ],
    );
    let said = refused("/settings/port");
    let error = attempted.then(|| editor.port_error(language)).flatten();
    let usual = usual_port(editor.security).to_string();
    Field::new(language.t("platform-notify-port"))
        .width(FieldWidth::Narrow)
        .hint(&usual)
        .error(error.or(said.as_deref()))
        .text(ui, &mut editor.port);
    let said = refused("/settings/username");
    Field::new(language.t("platform-notify-username"))
        .width(FieldWidth::Wide)
        .error(said.as_deref())
        .text(ui, &mut editor.username);
    secret_field(
        ui,
        language,
        language.t("platform-notify-password"),
        &mut editor.password,
        attempted,
        &Needs {
            required: false,
            address: false,
            refused: refused("/settings/password"),
        },
    );
    muted(ui, language.t("platform-notify-password-hint"));
    let said = refused("/settings/from");
    let error = attempted.then(|| editor.sender_error(language)).flatten();
    Field::new(language.t("platform-notify-from"))
        .width(FieldWidth::Wide)
        .hint(editor.username.trim())
        .error(error.or(said.as_deref()))
        .text(ui, &mut editor.from);
    let said = refused("/settings/to")
        .or_else(|| (0..10).find_map(|n| refused(&format!("/settings/to/{n}"))));
    let error = attempted.then(|| editor.to_error(language)).flatten();
    Field::new(language.t("platform-notify-to"))
        .width(FieldWidth::Wide)
        .help(language.t("platform-notify-to-help"))
        .error(error.or(said.as_deref()))
        .text(ui, &mut editor.to);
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
        Kind::Email => email_fields(ui, language, editor, refused),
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
        let options: Vec<(Kind, &str)> = allowed
            .iter()
            .map(|kind| (*kind, kind.name(language)))
            .collect();
        Field::new(language.t("platform-notify-kind")).choice(ui, &mut editor.kind, &options);
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(language.t("platform-notify-kind"));
            ui.label(RichText::new(editor.kind.name(language)).strong());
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
            reports: Some(ReportSettings::default()),
        });
        panel
    }

    #[test]
    fn report_settings_are_saved_at_once_and_old_errors_go() {
        let mut panel = empty();
        panel.open_error = Some("It did not work".to_owned());
        let mut h = harness(panel);
        press(&mut h, Language::English.t("platform-report-save-page"));
        let [Action::Reports(sent)] = h.state().1[..] else {
            panic!("{:?}", h.state().1);
        };
        assert!(!sent.save_page && sent.attach_page);
        assert!(h.state().0.open_error.is_none());
        h.state_mut().0.apply(Update::Reports(Ok(sent)));
        assert_eq!(h.state().0.data().unwrap().reports, Some(sent));
    }

    #[test]
    fn a_mail_channel_needs_a_server_a_sender_and_recipients() {
        let l = Language::English;
        let mut panel = empty();
        panel.open_new(Kind::Email);
        panel.editor.as_mut().unwrap().name = "Mail".to_owned();
        let mut h = harness(panel);
        let save = l.t("platform-notify-save");
        press(&mut h, save);
        assert!(h.state().1.is_empty(), "nothing is sent yet");
        let editor = h.state_mut().0.editor.as_mut().unwrap();
        editor.server = "smtp.example.org".to_owned();
        editor.username = "me@example.org".to_owned();
        editor.to = "me@example.org; you@example.org,".to_owned();
        editor.port = "70000".to_owned();
        assert_eq!(
            editor.format_error(l),
            Some(l.t("platform-notify-port-invalid"))
        );
        editor.port.clear();
        h.run_steps(3);
        press(&mut h, save);
        let [Action::Save { input, .. }] = &h.state().1[..] else {
            panic!("{:?}", h.state().1);
        };
        let ChannelSettingsInput::Email { to, port, from, .. } = &input.settings else {
            panic!("{input:?}");
        };
        assert_eq!(to, &["me@example.org", "you@example.org"]);
        assert_eq!((port, from), (&None, &None));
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
