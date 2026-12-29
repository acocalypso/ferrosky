// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Plugins: what is installed, what the catalogue offers, and a package from a file.
//! The question for the permissions comes from the daemon and appears in the prompt layer.

use crate::i18n::tr;
use crate::path_picker::{Kind, Picker};
use crate::platform::{busy, card_gap, local_time, muted, web::Failure};
use crate::theme;
use crate::theme::components::{
    Banner, Button, Card, Dialog, DialogSize, Field, FieldWidth, Severity, TitleLevel,
    dialog_actions, status_text, title,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError, PluginUpload};
use ferrosky_proto::plugin::PluginRunState;
use ferrosky_proto::{
    Job, JobState, PluginCatalogDto, PluginCatalogEntryDto, PluginCatalogReleaseDto, PluginDto,
    PluginInstallRequest, PluginPermissionsDto, PluginTrustDto, PluginUpdateRequest, Scope,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How often the open page reads the list again, besides the events.
const REFRESH: Duration = Duration::from_secs(30);
/// Longest wait for a job: a download, the question for the permissions (10 minutes) and the
/// installation.
const JOB: Duration = Duration::from_mins(30);
/// Lines of the log on the screen.
const LOG_LINES: usize = 300;

/// A request to run against the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the installed plugins and the saved catalogue.
    Load,
    /// Download the catalogue.
    Refresh,
    /// Read what a package file says about itself. Needs no daemon.
    Inspect(PathBuf),
    /// Read the log of a plugin.
    Log(String),
    /// Change something; one at a time.
    Change(Change),
}

/// A change of the installed plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// Run the plugin now and with every start of Ferrosky.
    Enable(String),
    /// Stop it and leave it off.
    Disable(String),
    /// Try again after a failure.
    Start(String),
    Install(String),
    Update(String),
    Rollback(String),
    Remove(String),
    Upload(Upload),
}

/// A package file to install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Upload {
    path: PathBuf,
    id: String,
    /// The author's key, when the catalogue does not know the plugin.
    key: Option<String>,
    /// The plugin is installed: replace it.
    update: bool,
}

impl Change {
    /// The plugin the change is about.
    fn plugin(&self) -> &str {
        match self {
            Self::Enable(id)
            | Self::Disable(id)
            | Self::Start(id)
            | Self::Install(id)
            | Self::Update(id)
            | Self::Rollback(id)
            | Self::Remove(id)
            | Self::Upload(Upload { id, .. }) => id,
        }
    }
}

/// What a package file says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Package {
    id: String,
    name: String,
    version: String,
    /// The `.minisig` file is beside it.
    signed: bool,
}

/// How a change ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    /// The user refused the permissions or cancelled the job.
    Cancelled,
}

/// The answer to an [`Action`].
pub(crate) enum Update {
    Loaded(Result<Box<(Vec<PluginDto>, PluginCatalogDto)>, Failure>),
    Refreshed(Result<Box<PluginCatalogDto>, String>),
    Inspected(PathBuf, Option<Package>),
    Log(String, Result<Vec<String>, String>),
    Changed(Change, Result<Outcome, String>),
}

fn words(error: &ClientError) -> String {
    crate::i18n::client_error_text(error)
}

/// The signature file that belongs to a package.
fn signature_of(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_owned();
    name.push(".minisig");
    name.into()
}

impl Action {
    /// Run the request.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::Load => Update::Loaded(load(&client).await.map_err(Into::into)),
            Self::Refresh => Update::Refreshed(
                client
                    .plugin_catalog(true)
                    .await
                    .map(Box::new)
                    .map_err(|error| words(&error)),
            ),
            Self::Inspect(path) => {
                let file = path.clone();
                let package = tokio::task::spawn_blocking(move || inspect(&file)).await;
                Update::Inspected(path, package.ok().flatten())
            }
            Self::Log(id) => {
                let lines = client.plugin_logs(&id, Some(LOG_LINES)).await;
                let lines = lines.map(|log| log.lines).map_err(|error| words(&error));
                Update::Log(id, lines)
            }
            Self::Change(change) => {
                let result = change.execute(&client).await;
                Update::Changed(change, result)
            }
        }
    }
}

async fn load(client: &Client) -> Result<Box<(Vec<PluginDto>, PluginCatalogDto)>, ClientError> {
    let (plugins, catalogue) = tokio::join!(client.list_plugins(), client.plugin_catalog(false));
    Ok(Box::new((plugins?.items, catalogue?)))
}

fn inspect(path: &Path) -> Option<Package> {
    let manifest = ferrosky_plugin_meta::read_manifest(path).ok()?;
    Some(Package {
        id: manifest.id,
        name: manifest.name,
        version: manifest.version,
        signed: signature_of(path).is_file(),
    })
}

impl Change {
    async fn execute(&self, client: &Client) -> Result<Outcome, String> {
        let job = match self {
            Self::Enable(id) => return switched(client.enable_plugin(id).await),
            Self::Disable(id) => return switched(client.disable_plugin(id).await),
            Self::Start(id) => return switched(client.start_plugin(id).await),
            Self::Install(id) => {
                let request = PluginInstallRequest {
                    id: id.clone(),
                    version: None,
                    enable: None,
                };
                client.install_plugin(&request, false).await
            }
            Self::Update(id) => {
                let newest = PluginUpdateRequest::default();
                client.update_plugin(id, &newest, false).await
            }
            Self::Rollback(id) => client.rollback_plugin(id).await,
            Self::Remove(id) => client.remove_plugin(id).await,
            Self::Upload(upload) => {
                let package = upload.read().await?;
                if upload.update {
                    client
                        .upload_plugin_update(&upload.id, &package, false)
                        .await
                } else {
                    client.upload_plugin(&package, false).await
                }
            }
        };
        let job = job.map_err(|error| words(&error))?;
        finished(client.wait_job(job.id, JOB).await)
    }
}

fn switched(answer: Result<PluginDto, ClientError>) -> Result<Outcome, String> {
    answer.map(|_| Outcome::Done).map_err(|error| words(&error))
}

fn finished(job: Result<Job, ClientError>) -> Result<Outcome, String> {
    let job = job.map_err(|error| words(&error))?;
    match (job.state, &job.error) {
        (JobState::Cancelled, _) => Ok(Outcome::Cancelled),
        (_, Some(problem)) => Err(crate::i18n::problem_text(problem)),
        _ => Ok(Outcome::Done),
    }
}

impl Upload {
    async fn read(&self) -> Result<PluginUpload, String> {
        let failed = |error: std::io::Error| error.to_string();
        Ok(PluginUpload {
            file_name: self
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            archive: tokio::fs::read(&self.path).await.map_err(failed)?.into(),
            signature: tokio::fs::read_to_string(signature_of(&self.path))
                .await
                .map_err(failed)?,
            public_key: self.key.clone(),
            enable: true,
        })
    }
}

/// A window over the page.
enum Open {
    Log(String, Option<Result<Vec<String>, String>>),
    Remove(String),
}

/// State of the page.
#[derive(Default)]
pub(crate) struct Manager {
    plugins: Option<Result<Vec<PluginDto>, Failure>>,
    catalogue: PluginCatalogDto,
    loading: bool,
    next_load: Option<Instant>,
    refreshing: bool,
    refresh_error: Option<String>,
    /// The change under way.
    working: Option<Change>,
    /// The last change and how it ended.
    ended: Option<(Change, Result<Outcome, String>)>,
    /// The plugin whose details are open.
    details: Option<String>,
    open: Option<Open>,
    search: String,
    picker: Picker,
    file: String,
    /// The file that was read, and what it is.
    package: Option<(PathBuf, Option<Package>)>,
    inspecting: bool,
    key: String,
}

impl Manager {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A plugin started, stopped or changed.
    pub(crate) fn mark_stale(&mut self) {
        self.next_load = None;
    }

    /// Take an answer.
    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Loaded(result) => {
                self.loading = false;
                self.next_load = Some(Instant::now() + REFRESH);
                self.plugins = Some(result.map(|both| {
                    let (plugins, catalogue) = *both;
                    self.catalogue = catalogue;
                    plugins
                }));
            }
            Update::Refreshed(result) => {
                self.refreshing = false;
                match result {
                    Ok(catalogue) => self.catalogue = *catalogue,
                    Err(error) => self.refresh_error = Some(error),
                }
            }
            Update::Inspected(path, package) => {
                self.inspecting = false;
                self.package = Some((path, package));
            }
            Update::Log(id, lines) => {
                if let Some(Open::Log(shown, answer)) = &mut self.open
                    && *shown == id
                {
                    *answer = Some(lines);
                }
            }
            Update::Changed(change, result) => {
                self.working = None;
                self.next_load = None;
                if matches!(change, Change::Upload(_)) && result == Ok(Outcome::Done) {
                    self.file.clear();
                    self.key.clear();
                    self.package = None;
                }
                self.ended = Some((change, result));
            }
        }
    }

    fn installed(&self, id: &str) -> Option<&PluginDto> {
        self.plugins
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|plugin| plugin.id == id)
    }

    /// The newest release for this Ferrosky, when it is not the installed one.
    fn newer(&self, plugin: &PluginDto) -> Option<&PluginCatalogReleaseDto> {
        let entry = self.catalogue.entries.iter().find(|e| e.id == plugin.id)?;
        let release = newest(entry)?;
        is_newer(&release.version, &plugin.version).then_some(release)
    }

    /// Draw the page. `connected` is false without a usable connection.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return actions;
        }
        if !self.loading && self.next_load.is_none_or(|at| Instant::now() >= at) {
            self.loading = true;
            actions.push(Action::Load);
        }
        ui.ctx().request_repaint_after(REFRESH);
        match &self.plugins {
            None => {
                Card::new().fill_width().show(ui, |ui| {
                    busy(ui, language.t("platform-loading"));
                });
                return actions;
            }
            Some(Err(failure)) => {
                let text = match failure {
                    Failure::Unsupported => language.t("plugins-unsupported"),
                    Failure::Text(text) => text.as_str(),
                };
                let retry = Banner::new(Severity::Warning, text)
                    .action(language.t("platform-retry"))
                    .show(ui)
                    .action;
                if retry {
                    self.plugins = None;
                    self.next_load = None;
                }
                return actions;
            }
            Some(Ok(plugins)) => {
                let plugins = plugins.clone();
                self.installed_card(ui, language, &plugins, &mut actions);
            }
        }
        card_gap(ui);
        self.catalogue_card(ui, language, &mut actions);
        card_gap(ui);
        self.file_card(ui, language, &mut actions);
        self.window(ui.ctx(), language, &mut actions);
        actions
    }

    fn change(&mut self, change: Change, actions: &mut Vec<Action>) {
        self.working = Some(change.clone());
        self.ended = None;
        actions.push(Action::Change(change));
    }

    /// What happens to a plugin now, or how the last change ended.
    fn progress(&self, ui: &mut egui::Ui, language: Language, belongs: impl Fn(&Change) -> bool) {
        if let Some(change) = self.working.as_ref().filter(|change| belongs(change)) {
            busy(
                ui,
                language.t(match change {
                    Change::Install(_) | Change::Update(_) | Change::Upload(_) => {
                        "plugins-installing"
                    }
                    _ => "plugins-working",
                }),
            );
        }
        match self.ended.as_ref().filter(|(change, _)| belongs(change)) {
            Some((_, Err(error))) => {
                status_text(ui, Severity::Danger, error.as_str());
            }
            Some((_, Ok(Outcome::Cancelled))) => {
                status_text(ui, Severity::Info, language.t("plugins-cancelled"));
            }
            Some((Change::Install(_) | Change::Update(_) | Change::Upload(_), Ok(_))) => {
                status_text(ui, Severity::Success, language.t("plugins-installed-now"));
            }
            _ => {}
        }
    }

    fn installed_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        plugins: &[PluginDto],
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("plugins-installed"))
            .fill_width()
            .show(ui, |ui| {
                if plugins.is_empty() {
                    muted(ui, language.t("plugins-none"));
                }
                for (index, plugin) in plugins.iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    ui.push_id(&plugin.id, |ui| self.plugin(ui, language, plugin, actions));
                }
                // The result of removing a plugin has no row of its own any more.
                let gone = |change: &Change| {
                    matches!(change, Change::Remove(id) if !plugins.iter().any(|p| p.id == *id))
                };
                if let Some((_, Ok(Outcome::Done))) =
                    self.ended.as_ref().filter(|(change, _)| gone(change))
                {
                    status_text(ui, Severity::Success, language.t("plugins-removed"));
                }
            });
    }

    fn plugin(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        plugin: &PluginDto,
        actions: &mut Vec<Action>,
    ) {
        let name = plugin.name.as_str();
        title(ui, TitleLevel::Section, name);
        muted(
            ui,
            tr!(
                language,
                "plugins-version-and-origin",
                version = plugin.version.as_str(),
                origin = origin(plugin.trust, language)
            ),
        );
        let (severity, state) = state(plugin, language);
        status_text(ui, severity, state);
        let trouble = plugin
            .health
            .as_ref()
            .filter(|health| !health.ok)
            .and_then(|health| health.message.as_ref());
        if let Some(error) = plugin.state.error.as_ref().or(trouble) {
            ui.add(egui::Label::new(error).wrap());
        }
        let update = self.newer(plugin).map(|release| release.version.clone());
        if let Some(version) = &update {
            let text = tr!(
                language,
                "plugins-update-available",
                version = version.as_str()
            );
            status_text(ui, Severity::Info, text);
        }
        let free = self.working.is_none() && !plugin.in_use;
        let mut chosen = self.buttons(ui, language, plugin, update.is_some(), free);
        if plugin.in_use {
            muted(ui, language.t("plugins-in-use"));
        }
        self.progress(ui, language, |change| change.plugin() == plugin.id);
        if self.details.as_deref() == Some(plugin.id.as_str()) {
            chosen = self
                .plugin_details(ui, language, plugin, free, actions)
                .or(chosen);
        }
        if let Some(change) = chosen {
            self.change(change, actions);
        }
    }

    /// The buttons of an installed plugin; the main action comes first.
    fn buttons(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        plugin: &PluginDto,
        update: bool,
        free: bool,
    ) -> Option<Change> {
        let id = plugin.id.clone();
        let name = plugin.name.as_str();
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            let mut button =
                |ui: &mut egui::Ui, label: &'static str, primary: bool, change: Change| {
                    let kind = if primary {
                        Button::primary
                    } else {
                        Button::secondary
                    };
                    let button = kind(label).accessible_name(tr!(
                        language,
                        "plugins-button-of",
                        action = label,
                        plugin = name
                    ));
                    if ui.add_enabled(free, button).clicked() {
                        chosen = Some(change);
                    }
                };
            if update {
                button(
                    ui,
                    language.t("plugins-update"),
                    true,
                    Change::Update(id.clone()),
                );
            }
            match (plugin.state.state, plugin.enabled) {
                (PluginRunState::Stopped, false) => {
                    let first = !update;
                    button(
                        ui,
                        language.t("plugins-turn-on"),
                        first,
                        Change::Enable(id.clone()),
                    );
                }
                (PluginRunState::Stopped | PluginRunState::Failed, _) => {
                    button(
                        ui,
                        language.t("plugins-start"),
                        true,
                        Change::Start(id.clone()),
                    );
                    button(
                        ui,
                        language.t("plugins-turn-off"),
                        false,
                        Change::Disable(id.clone()),
                    );
                }
                _ => button(
                    ui,
                    language.t("plugins-turn-off"),
                    false,
                    Change::Disable(id.clone()),
                ),
            }
            let open = self.details.as_deref() == Some(id.as_str());
            let label = language.t(if open {
                "plugins-less"
            } else {
                "plugins-details"
            });
            let toggle = Button::quiet(label).accessible_name(tr!(
                language,
                "plugins-button-of",
                action = label,
                plugin = name
            ));
            if ui.add(toggle).clicked() {
                self.details = (!open).then(|| id.clone());
            }
        });
        chosen
    }

    fn plugin_details(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        plugin: &PluginDto,
        free: bool,
        actions: &mut Vec<Action>,
    ) -> Option<Change> {
        ui.add_space(theme::tokens(ui.ctx()).space.inline);
        ui.label(language.t("plugins-may"));
        permission_list(ui, language, plugin.scope, &plugin.permissions);
        let extensions = &plugin.extensions;
        let steps = extensions.instructions.iter().chain(&extensions.triggers);
        let steps: Vec<_> = steps.map(|item| item.name.as_str()).collect();
        if !steps.is_empty() {
            let steps = steps.join(", ");
            let text = tr!(language, "plugins-adds-steps", steps = steps.as_str());
            ui.add(egui::Label::new(text).wrap());
        }
        muted(
            ui,
            tr!(
                language,
                "plugins-licence",
                licence = plugin.license.as_str()
            ),
        );
        ui.hyperlink_to(language.t("plugins-homepage"), &plugin.repository);
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(Button::secondary(language.t("plugins-log")))
                .clicked()
            {
                self.open = Some(Open::Log(plugin.id.clone(), None));
                actions.push(Action::Log(plugin.id.clone()));
            }
            if let Some(version) = &plugin.previous_version {
                let label = tr!(language, "plugins-rollback", version = version.as_str());
                if ui.add_enabled(free, Button::secondary(label)).clicked() {
                    chosen = Some(Change::Rollback(plugin.id.clone()));
                }
            }
            let remove = Button::danger(language.t("plugins-remove"));
            if ui.add_enabled(free, remove).clicked() {
                self.open = Some(Open::Remove(plugin.id.clone()));
            }
        });
        chosen
    }

    fn catalogue_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("plugins-find"))
            .fill_width()
            .show(ui, |ui| {
                if self.catalogue.url.is_none() {
                    muted(ui, language.t("plugins-no-catalogue"));
                    return;
                }
                muted(ui, language.t("plugins-find-intro"));
                ui.horizontal_wrapped(|ui| {
                    let button = Button::secondary(language.t("plugins-refresh"));
                    if ui
                        .add_enabled(!self.refreshing, button.loading(self.refreshing))
                        .clicked()
                    {
                        self.refreshing = true;
                        self.refresh_error = None;
                        actions.push(Action::Refresh);
                    }
                    let made = self.catalogue.generated_at.as_deref();
                    if let Some(made) = made.and_then(|at| at.parse::<jiff::Timestamp>().ok()) {
                        let day = local_time(made, "%Y-%m-%d");
                        muted(ui, tr!(language, "plugins-list-of", day = day.as_str()));
                    }
                });
                if let Some(error) = &self.refresh_error {
                    status_text(ui, Severity::Danger, error.as_str());
                }
                if !self.catalogue.cached {
                    return;
                }
                Field::new(language.t("plugins-search"))
                    .width(FieldWidth::Wide)
                    .text(ui, &mut self.search);
                self.offers(ui, language, actions);
            });
    }

    fn offers(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        let words = self.search.trim().to_lowercase();
        let offers: Vec<_> = self
            .catalogue
            .entries
            .iter()
            .filter(|entry| entry.installed.is_none() && matches(entry, &words))
            .cloned()
            .collect();
        if offers.is_empty() {
            muted(
                ui,
                language.t(if words.is_empty() {
                    "plugins-nothing-new"
                } else {
                    "plugins-nothing-found"
                }),
            );
        }
        for entry in offers {
            ui.separator();
            ui.push_id(&entry.id, |ui| self.offer(ui, language, &entry, actions));
        }
    }

    fn offer(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        entry: &PluginCatalogEntryDto,
        actions: &mut Vec<Action>,
    ) {
        title(ui, TitleLevel::Section, &entry.id);
        ui.add(egui::Label::new(&entry.description).wrap());
        muted(
            ui,
            tr!(
                language,
                "plugins-by-and-origin",
                author = entry.owner.as_str(),
                origin = origin(entry.trust, language)
            ),
        );
        ui.hyperlink_to(language.t("plugins-homepage"), &entry.repository);
        if let Some(release) = newest(entry) {
            let label = tr!(
                language,
                "plugins-install-version",
                version = release.version.as_str()
            );
            let button = Button::secondary(&label).accessible_name(tr!(
                language,
                "plugins-button-of",
                action = label.as_str(),
                plugin = entry.id.as_str()
            ));
            if ui.add_enabled(self.working.is_none(), button).clicked() {
                self.change(Change::Install(entry.id.clone()), actions);
            }
        } else {
            status_text(ui, Severity::Info, language.t("plugins-not-compatible"));
        }
        self.progress(
            ui,
            language,
            |change| matches!(change, Change::Install(id) if *id == entry.id),
        );
    }

    fn file_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("plugins-from-file"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("plugins-from-file-intro"));
                self.picker.field(
                    ui,
                    language,
                    language.t("plugins-file"),
                    &mut self.file,
                    Kind::Plugin,
                    "star-counter-1.0.0.zip",
                );
                self.chosen_file(ui, language, actions);
                // An old answer does not belong to a file chosen since.
                let file = PathBuf::from(self.file.trim());
                let done = self.file.is_empty();
                self.progress(ui, language, |change| {
                    matches!(change, Change::Upload(upload) if done || upload.path == file)
                });
            });
    }

    fn chosen_file(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        let path = PathBuf::from(self.file.trim());
        if self.file.trim().is_empty() {
            return;
        }
        let Some((_, package)) = self.package.clone().filter(|(read, _)| *read == path) else {
            if !self.inspecting {
                self.inspecting = true;
                actions.push(Action::Inspect(path));
            }
            return;
        };
        let Some(package) = package else {
            status_text(ui, Severity::Warning, language.t("plugins-no-package"));
            return;
        };
        let installed = self.installed(&package.id).map(|p| p.version.clone());
        let listed = self.catalogue.entries.iter().any(|e| e.id == package.id);
        let text = match &installed {
            Some(old) => tr!(
                language,
                "plugins-file-replaces",
                name = package.name.as_str(),
                version = package.version.as_str(),
                old = old.as_str()
            ),
            None => tr!(
                language,
                "plugins-file-is",
                name = package.name.as_str(),
                version = package.version.as_str()
            ),
        };
        ui.add(egui::Label::new(text).wrap());
        if !package.signed {
            status_text(ui, Severity::Warning, language.t("plugins-no-signature"));
            return;
        }
        // The daemon knows the key of a listed or installed plugin.
        let needs_key = !listed && installed.is_none();
        if needs_key {
            Field::new(language.t("plugins-key"))
                .width(FieldWidth::Wide)
                .help(language.t("plugins-key-help"))
                .text(ui, &mut self.key);
            status_text(
                ui,
                Severity::Warning,
                language.t("plugins-unlisted-warning"),
            );
        }
        let key = self.key.trim();
        let ready = self.working.is_none() && !(needs_key && key.is_empty());
        let label = language.t(if installed.is_some() {
            "plugins-update"
        } else {
            "plugins-install"
        });
        let clicked = ui.add_enabled(ready, Button::primary(label)).clicked();
        if needs_key && key.is_empty() {
            status_text(ui, Severity::Info, language.t("plugins-key-missing"));
        }
        if clicked {
            let upload = Upload {
                path,
                id: package.id,
                key: (needs_key && !key.is_empty()).then(|| key.to_owned()),
                update: installed.is_some(),
            };
            self.change(Change::Upload(upload), actions);
        }
    }

    fn window(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        match self.open.take() {
            Some(Open::Log(id, lines)) => {
                let name = self.installed(&id).map_or(id.as_str(), |p| p.name.as_str());
                let heading = tr!(language, "plugins-log-of", plugin = name);
                let dialog = Dialog::new("plugin-log", DialogSize::Large, &heading);
                let shown = dialog.form(ctx, language.t("plugins-close"), |ui| match &lines {
                    None => busy(ui, language.t("platform-loading")),
                    Some(Err(error)) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    Some(Ok(lines)) if lines.is_empty() => {
                        muted(ui, language.t("plugins-log-empty"));
                    }
                    Some(Ok(lines)) => {
                        let text = RichText::new(lines.join("\n")).monospace();
                        ui.add(egui::Label::new(text).wrap().selectable(true));
                    }
                });
                if !shown.close_requested {
                    self.open = Some(Open::Log(id, lines));
                }
            }
            Some(Open::Remove(id)) => {
                let Some(name) = self.installed(&id).map(|p| p.name.clone()) else {
                    return;
                };
                let heading = tr!(language, "plugins-remove-question", plugin = name.as_str());
                let dialog = Dialog::new("plugin-remove", DialogSize::Small, &heading);
                let shown = dialog.show(ctx, |ui, first| {
                    ui.add(egui::Label::new(language.t("plugins-remove-text")).wrap());
                    ui.add_space(theme::tokens(ctx).space.section);
                    let remove = Button::danger(language.t("plugins-remove"));
                    let keep = Button::secondary(language.t("common-cancel"));
                    let chosen = dialog_actions(ui, remove, keep, first);
                    (chosen.commit.clicked(), chosen.safe.clicked())
                });
                let (remove, keep) = shown.inner;
                if remove {
                    self.change(Change::Remove(id), actions);
                } else if !keep && !shown.close_requested {
                    self.open = Some(Open::Remove(id));
                }
            }
            None => {}
        }
    }
}

/// The newest release this Ferrosky can run.
fn newest(entry: &PluginCatalogEntryDto) -> Option<&PluginCatalogReleaseDto> {
    entry
        .releases
        .iter()
        .filter(|release| release.compatible)
        .reduce(|best, next| {
            if is_newer(&next.version, &best.version) {
                next
            } else {
                best
            }
        })
}

fn is_newer(version: &str, than: &str) -> bool {
    match (
        semver::Version::parse(version),
        semver::Version::parse(than),
    ) {
        (Ok(version), Ok(than)) => version > than,
        _ => false,
    }
}

/// Whether every word of the search is in the entry. `words` is in lower case.
fn matches(entry: &PluginCatalogEntryDto, words: &str) -> bool {
    let text = format!(
        "{} {} {} {}",
        entry.id,
        entry.description,
        entry.owner,
        entry.categories.join(" ")
    )
    .to_lowercase();
    words.split_whitespace().all(|word| text.contains(word))
}

/// How far the catalogue vouches for a plugin.
pub(crate) fn origin(trust: PluginTrustDto, language: Language) -> &'static str {
    language.t(match trust {
        PluginTrustDto::Official => "plugins-origin-official",
        PluginTrustDto::Catalog => "plugins-origin-catalogue",
        PluginTrustDto::Unlisted => "plugins-origin-unlisted",
    })
}

fn state(plugin: &PluginDto, language: Language) -> (Severity, &'static str) {
    let healthy = plugin.health.as_ref().is_none_or(|health| health.ok);
    let (severity, id) = match (plugin.state.state, plugin.enabled) {
        (PluginRunState::Running, _) if healthy => (Severity::Success, "plugins-state-running"),
        (PluginRunState::Running, _) => (Severity::Warning, "plugins-state-trouble"),
        (PluginRunState::Starting, _) => (Severity::Info, "plugins-state-starting"),
        (PluginRunState::Stopping, _) => (Severity::Info, "plugins-state-stopping"),
        (PluginRunState::Stopped, true) => (Severity::Info, "plugins-state-stopped"),
        (PluginRunState::Stopped, false) => (Severity::Info, "plugins-state-off"),
        (PluginRunState::Failed, _) => (Severity::Danger, "plugins-state-failed"),
    };
    (severity, language.t(id))
}

/// What a plugin may do, one line each in plain words.
pub(crate) fn permission_list(
    ui: &mut egui::Ui,
    language: Language,
    scope: Scope,
    permissions: &PluginPermissionsDto,
) {
    let mut lines = vec![
        language
            .t(match scope {
                Scope::Read => "plugins-may-read",
                Scope::Control => "plugins-may-control",
                Scope::Admin => "plugins-may-everything",
            })
            .to_owned(),
    ];
    if !permissions.devices.is_empty() {
        let names: Vec<_> = permissions
            .devices
            .iter()
            .map(|kind| device_name(kind, language))
            .collect();
        let names = names.join(", ");
        lines.push(tr!(
            language,
            "plugins-may-devices",
            devices = names.as_str()
        ));
    }
    if permissions.frame_stream {
        lines.push(language.t("plugins-may-frames").to_owned());
    }
    if permissions.network {
        lines.push(language.t("plugins-may-network").to_owned());
    }
    for line in lines {
        ui.add(egui::Label::new(format!("- {line}")).wrap());
    }
}

/// The name of a device kind of a manifest; an unknown one as it is.
fn device_name(kind: &str, language: Language) -> &str {
    language.t(match kind {
        "camera" => "equipment-kind-camera",
        "mount" => "equipment-kind-mount",
        "focuser" => "equipment-kind-focuser",
        "filterWheel" => "equipment-kind-filter-wheel",
        "rotator" => "equipment-kind-rotator",
        "guider" => "equipment-kind-guider",
        "dome" => "equipment-kind-dome",
        "switch" => "equipment-kind-switch",
        "weather" => "equipment-kind-weather",
        "flatPanel" => "equipment-kind-flat-device",
        "safety" => "equipment-kind-safety-monitor",
        other => return other,
    })
}

#[cfg(test)]
pub(crate) mod tests;
