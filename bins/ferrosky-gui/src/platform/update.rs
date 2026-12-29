// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Updates: the version of the connected Ferrosky and of this program, what is new in
//! a newer one, and installing it after a confirmation.

use super::{busy, card_gap, muted, web::Failure, when};
use crate::desktop_update::{Next, Run};
use crate::i18n::{problem_text, tr};
use crate::theme::components::{
    Button, Card, Check, Dialog, DialogSize, Severity, TitleLevel, dialog_actions, progress,
    status_text, title,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_app::updates::installation::Installation;
use ferrosky_app::updates::{Channel, JOB, Release, UpdateError, installed_version};
use ferrosky_client::Client;
use ferrosky_proto::update::{
    UpdateChangesDto, UpdateChannel, UpdateInstallRequest, UpdateMethod, UpdateOutcome,
    UpdateReleaseDto, UpdateResultDto, UpdateSettingsRequest, UpdateStateDto,
};
use ferrosky_proto::{Job, JobListQuery, Timestamp, Uuid};
use semver::Version;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a running update is read again.
const FOLLOW: Duration = Duration::from_secs(1);
/// How often the open page reads the state again; changes are reported as events.
const REFRESH: Duration = Duration::from_mins(1);

/// A request to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the state of the connected Ferrosky.
    Load,
    /// The connected Ferrosky looks for a new version.
    Check,
    /// Its daily look, and which releases it offers.
    Settings(UpdateSettingsRequest),
    /// It installs this version.
    Install(String),
    /// It stops the download.
    Cancel(Uuid),
    /// This program looks for a new version.
    Look,
    /// This program installs this version on this computer.
    InstallHere(Version),
}

/// The answer of the connected Ferrosky.
pub(crate) enum Update {
    /// The state and the last update job.
    Loaded(Result<(Box<UpdateStateDto>, Option<Box<Job>>), Failure>),
    /// The state after a look or a changed switch.
    Changed(Result<Box<UpdateStateDto>, Failure>),
    /// An update started.
    Started(Result<Box<Job>, Failure>),
}

impl Action {
    /// Run a request against the daemon. `None` for the two that this program answers itself.
    pub(crate) async fn execute(self, client: Client) -> Option<Update> {
        Some(match self {
            Self::Load => Update::Loaded(load(&client).await),
            Self::Check => Update::Changed(changed(client.check_update().await)),
            Self::Settings(request) => {
                Update::Changed(changed(client.set_update_settings(&request).await))
            }
            Self::Install(version) => Update::Started(
                client
                    .install_update(&UpdateInstallRequest { version })
                    .await
                    .map(Box::new)
                    .map_err(Into::into),
            ),
            // A refusal is shown; otherwise the next reading shows whether it stopped.
            Self::Cancel(id) => match client.cancel_job(id).await {
                Ok(_) => Update::Loaded(load(&client).await),
                Err(error) => Update::Changed(Err(error.into())),
            },
            Self::Look | Self::InstallHere(_) => return None,
        })
    }
}

fn changed(
    result: Result<UpdateStateDto, ferrosky_client::ClientError>,
) -> Result<Box<UpdateStateDto>, Failure> {
    result.map(Box::new).map_err(Into::into)
}

async fn load(client: &Client) -> Result<(Box<UpdateStateDto>, Option<Box<Job>>), Failure> {
    let state = client.update_state().await?;
    let query = JobListQuery {
        kind: Some(JOB.to_owned()),
        ..JobListQuery::default()
    };
    let jobs = client.jobs(&query).await?.items;
    let last = jobs.into_iter().max_by_key(|job| job.created_at.0);
    Ok((Box::new(state), last.map(Box::new)))
}

/// Where the connected Ferrosky runs, and whether it can be interrupted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    /// There is a usable connection.
    pub(crate) connected: bool,
    /// It goes to this computer.
    pub(crate) local: bool,
    /// The equipment is working.
    pub(crate) busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    Check,
    Settings,
    Install,
}

/// What a confirmation is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    Connected(String),
    Here(Version),
}

/// The programs of this computer.
struct Here {
    installed: Version,
    /// This program can replace itself.
    supported: bool,
    /// Linux packages: the system asks for the password and nothing can be shown in between.
    command: bool,
    looking: bool,
    /// What the last look found, and whether there was one.
    looked: Option<Result<Option<Release>, &'static str>>,
    step: Step,
}

/// Where an update of this computer is.
#[derive(Default)]
enum Step {
    #[default]
    None,
    Running(Arc<Run>),
    /// The package is there; this program closes as soon as the local daemon has ended.
    Closing,
    /// Reason id of the failure.
    Failed(&'static str),
    /// The disk image is open.
    ByHand,
}

/// State of the page.
pub(crate) struct Panel {
    state: Option<Result<Box<UpdateStateDto>, Failure>>,
    job: Option<Box<Job>>,
    loading: bool,
    next_load: Option<Instant>,
    working: Option<Working>,
    error: Option<String>,
    ask: Option<Ask>,
    here: Here,
}

impl Panel {
    /// The page of a program that came onto this computer as `installation`.
    pub(crate) fn new(installation: &Installation) -> Self {
        Self {
            state: None,
            job: None,
            loading: false,
            next_load: None,
            working: None,
            error: None,
            ask: None,
            here: Here {
                installed: installed_version(),
                supported: crate::desktop_update::supported(installation),
                command: installation.is_linux_package(),
                looking: false,
                looked: None,
                step: Step::None,
            },
        }
    }

    /// Forget the connected Ferrosky. An update of this computer goes on.
    pub(crate) fn disconnected(&mut self) {
        self.state = None;
        self.job = None;
        self.loading = false;
        self.next_load = None;
        self.working = None;
        self.error = None;
        if matches!(self.ask, Some(Ask::Connected(_))) {
            self.ask = None;
        }
    }

    /// The daemon reported a change.
    pub(crate) fn poke(&mut self) {
        self.next_load = None;
    }

    /// Take an answer of the daemon.
    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Loaded(result) => {
                self.loading = false;
                let wait = if self.running() { FOLLOW } else { REFRESH };
                self.next_load = Some(Instant::now() + wait);
                match result {
                    Ok((state, job)) => {
                        self.job = job;
                        self.state = Some(Ok(state));
                        if self.running() {
                            self.next_load = Some(Instant::now() + FOLLOW);
                        }
                    }
                    // The daemon restarts during an update; what is known stays on the screen.
                    Err(_) if self.state.is_some() => {}
                    Err(error) => self.state = Some(Err(error)),
                }
            }
            Update::Changed(result) => {
                self.working = None;
                match result {
                    Ok(state) => self.state = Some(Ok(state)),
                    Err(error) => self.fail(error),
                }
            }
            Update::Started(result) => {
                self.working = None;
                match result {
                    Ok(job) => {
                        self.job = Some(job);
                        self.next_load = None;
                    }
                    Err(error) => self.fail(error),
                }
            }
        }
    }

    fn fail(&mut self, failure: Failure) {
        match failure {
            Failure::Text(text) => self.error = Some(text),
            Failure::Unsupported => self.state = Some(Err(Failure::Unsupported)),
        }
    }

    /// The daemon installs an update.
    fn running(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| !job.state.is_terminal())
    }

    /// The version to name on Tonight.
    pub(crate) fn news(&self) -> Option<&str> {
        let state = self.state.as_ref()?.as_ref().ok()?;
        state.available.as_ref().map(|next| next.version.as_str())
    }

    /// The version for the top bar: one the connected Ferrosky can get, or one this program lacks.
    pub(crate) fn newer(&self) -> Option<String> {
        self.news()
            .map(str::to_owned)
            .or_else(|| self.next_here().map(|version| version.to_string()))
    }

    /// The version of the connected Ferrosky, when this program has another one.
    pub(crate) fn other_version(&self) -> Option<&str> {
        let state = self.state.as_ref()?.as_ref().ok()?;
        Some(state.installed_version.as_str())
            .filter(|version| *version != self.here.installed.to_string())
    }

    /// The state is due to be read. Marks it as being read.
    pub(crate) fn due(&mut self) -> bool {
        let due = !self.loading
            && self.working.is_none()
            && self.next_load.is_none_or(|at| Instant::now() >= at);
        self.loading |= due;
        due
    }

    /// A look of this program started.
    /// The channel is the one of the connected Ferrosky.
    pub(crate) fn look_started(&mut self) -> Channel {
        self.here.looking = true;
        self.here.step = Step::None;
        let state = self.state.as_ref().and_then(|state| state.as_ref().ok());
        match state.and_then(|state| state.channel) {
            Some(UpdateChannel::Stable) => Channel::Stable,
            Some(UpdateChannel::Beta) => Channel::Beta,
            Some(UpdateChannel::Unknown) | None => Channel::default(),
        }
    }

    /// The look of this program ended.
    pub(crate) fn looked(&mut self, result: Result<Option<Release>, UpdateError>) {
        self.here.looking = false;
        self.here.looked = Some(result.map_err(|error| error.reason()));
    }

    /// Installing on this computer started.
    pub(crate) fn here_started(&mut self) -> Arc<Run> {
        let run = Arc::new(Run::default());
        self.here.step = Step::Running(run.clone());
        run
    }

    /// The package is there. Returns what to do once the programs have ended.
    pub(crate) fn here_prepared(&mut self, result: Result<Next, UpdateError>) -> Option<Next> {
        match result {
            Ok(Next::ByHand) => {
                self.here.step = Step::ByHand;
                None
            }
            Ok(next) => {
                self.here.step = Step::Closing;
                Some(next)
            }
            Err(error) => {
                self.here_failed(&error);
                None
            }
        }
    }

    /// It did not work.
    pub(crate) fn here_failed(&mut self, error: &UpdateError) {
        self.here.step = Step::Failed(error.reason());
    }

    /// The newest version for this computer that is known, when it is newer than this program.
    /// After an update of the other computer that is its version.
    fn next_here(&self) -> Option<Version> {
        let looked = self
            .here
            .looked
            .as_ref()
            .and_then(|looked| looked.as_ref().ok()?.as_ref())
            .map(|release| release.version.clone());
        let connected = self.state.iter().flatten().flat_map(|state| {
            let offered = state.available.iter().map(|next| next.version.as_str());
            offered.chain([state.installed_version.as_str()])
        });
        connected
            .filter_map(|version| Version::parse(version).ok())
            .chain(looked)
            .filter(|version| *version > self.here.installed)
            .max()
    }

    /// Draw the page.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        link: Link,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if link.connected {
            if self.due() {
                actions.push(Action::Load);
            }
            let wait = if self.running() { FOLLOW } else { REFRESH };
            ui.ctx().request_repaint_after(wait);
            self.connected_card(ui, language, link, &mut actions);
        }
        // On this computer the service of a Linux package replaces this program as well.
        let own = !link.connected || !link.local || matches!(self.state, Some(Err(_)));
        if own {
            if link.connected {
                card_gap(ui);
            }
            self.here_card(ui, language, link, &mut actions);
        }
        self.changes_card(ui, language);
        if link.connected
            && let Some(Ok(state)) = &self.state
            && state.configured
        {
            card_gap(ui);
            if let Some(channel) = state.channel {
                let chosen = channels(ui, language, self.working.is_none(), channel);
                if let Some(channel) = chosen {
                    actions.push(Action::Settings(UpdateSettingsRequest {
                        daily: state.daily,
                        channel: Some(channel),
                    }));
                }
            }
            let mut daily = state.daily;
            let check = Check::new(&mut daily, language.t("platform-update-daily"));
            if ui.add_enabled(self.working.is_none(), check).changed() {
                actions.push(Action::Settings(UpdateSettingsRequest {
                    daily,
                    channel: None,
                }));
            }
            muted(ui, language.t("platform-update-daily-hint"));
        }
        if actions.iter().any(|a| matches!(a, Action::Settings(_))) {
            self.start(Working::Settings);
        }
        self.confirm(ui.ctx(), language, &mut actions);
        actions
    }

    fn start(&mut self, working: Working) {
        self.working = Some(working);
        self.error = None;
    }

    fn connected_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        link: Link,
        actions: &mut Vec<Action>,
    ) {
        let state = match &self.state {
            None => {
                Card::new().fill_width().loading(true).show(ui, |ui| {
                    busy(ui, language.t("platform-loading"));
                });
                return;
            }
            Some(Err(failure)) => {
                let text = match failure {
                    Failure::Unsupported => language.t("platform-update-unsupported"),
                    Failure::Text(text) => text.as_str(),
                };
                status_text(ui, Severity::Warning, text);
                return;
            }
            Some(Ok(state)) => state.clone(),
        };
        let next = state.available.as_ref();
        let title = card_title(
            language,
            next.map(|n| &*n.version),
            &state.installed_version,
        );
        let title = if link.local {
            title
        } else {
            tr!(language, "platform-update-connected", title = title)
        };
        Card::new().title(&title).fill_width().show(ui, |ui| {
            facts(ui, language, &state);
            if link.local && newer(&state.installed_version, &self.here.installed) {
                status_text(ui, Severity::Info, language.t("platform-update-reopen"));
            }
            if let Some(id) = self.connected_result(ui, language, state.last.as_ref()) {
                actions.push(Action::Cancel(id));
            }
            self.connected_buttons(ui, language, link, &state, actions);
            if let Some(error) = &self.error {
                status_text(ui, Severity::Danger, error.as_str());
            }
        });
    }

    /// Progress, or how the last update ended. Returns the job to stop.
    fn connected_result(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        last: Option<&UpdateResultDto>,
    ) -> Option<Uuid> {
        if !matches!(self.here.step, Step::None) {
            self.here_result(ui, language);
            return None;
        }
        let Some(job) = &self.job else {
            last_result(ui, language, last);
            return None;
        };
        if self.running() {
            if job.progress.message.as_deref() == Some("installing") {
                busy(ui, language.t("platform-update-installing"));
                muted(ui, language.t("platform-update-restarting"));
            } else {
                // Two decimals of a percentage are plenty.
                #[allow(clippy::cast_possible_truncation)]
                let fraction = job.progress.fraction.map(|f| f as f32);
                download(ui, language, fraction);
                let cancel = ui.add(Button::secondary(language.t("platform-cancel")));
                return cancel.clicked().then_some(job.id);
            }
        } else if let Some(problem) = &job.error {
            status_text(ui, Severity::Danger, problem_text(problem));
        } else {
            last_result(ui, language, last);
        }
        None
    }

    fn connected_buttons(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        link: Link,
        state: &UpdateStateDto,
        actions: &mut Vec<Action>,
    ) {
        let under_way =
            self.running() || matches!(self.here.step, Step::Running(_) | Step::Closing);
        let next = state.available.as_ref();
        let by_daemon = state.method == UpdateMethod::Daemon;
        let by_us = !by_daemon && link.local && self.here.supported;
        let ask = next.and_then(|next| {
            if by_daemon {
                next.size_bytes
                    .map(|_| Ask::Connected(next.version.clone()))
            } else if by_us {
                Version::parse(&next.version).ok().map(Ask::Here)
            } else {
                None
            }
        });
        let possible = ask.is_some();
        ui.horizontal_wrapped(|ui| {
            if let Some(next) = next
                && let Some(ask) = ask
                && !under_way
            {
                let text = install_text(language, &next.version);
                let button = Button::primary(text).loading(self.working == Some(Working::Install));
                if ui
                    .add_enabled(self.working.is_none() && !link.busy, button)
                    .clicked()
                {
                    self.ask = Some(ask);
                }
            }
            if state.configured && !under_way {
                let button = Button::secondary(language.t("platform-update-check"))
                    .loading(self.working == Some(Working::Check));
                if ui.add_enabled(self.working.is_none(), button).clicked() {
                    self.start(Working::Check);
                    actions.push(Action::Check);
                }
            }
        });
        let Some(next) = next else { return };
        if possible {
            if link.busy && !under_way {
                status_text(ui, Severity::Warning, language.t("error-update-busy"));
            }
        } else if by_daemon {
            status_text(ui, Severity::Warning, language.t("error-update-no-package"));
        } else {
            muted(ui, how(language, state.method, link.local));
            download_page(ui, language, next.page.as_deref());
        }
    }

    /// This program, when the connected Ferrosky runs elsewhere or there is none.
    fn here_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        link: Link,
        actions: &mut Vec<Action>,
    ) {
        let next = self.next_here();
        let installed = self.here.installed.to_string();
        let title = card_title(
            language,
            next.as_ref().map(ToString::to_string).as_deref(),
            &installed,
        );
        let title = tr!(language, "platform-update-here", title = title);
        // What runs on the other computer goes on while this program is replaced.
        let blocked = link.busy && link.local;
        Card::new().title(&title).fill_width().show(ui, |ui| {
            if next.is_some() {
                ui.label(tr!(
                    language,
                    "platform-update-installed",
                    version = installed
                ));
            } else if !self.here.supported {
                muted(ui, language.t("platform-update-here-unsupported"));
            } else if matches!(self.here.looked, Some(Ok(_))) {
                status_text(ui, Severity::Success, language.t("platform-update-current"));
            }
            if let Some(Err(reason)) = self.here.looked {
                reason_text(ui, language, reason);
            }
            self.here_result(ui, language);
            if !self.here.supported || matches!(self.here.step, Step::Running(_) | Step::Closing) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(next) = &next {
                    let button = Button::primary(install_text(language, &next.to_string()));
                    if ui.add_enabled(!blocked, button).clicked() {
                        self.ask = Some(Ask::Here(next.clone()));
                    }
                }
                let button = Button::secondary(language.t("platform-update-check"))
                    .loading(self.here.looking)
                    .accessible_name(language.t("platform-update-check-here"));
                if ui.add_enabled(!self.here.looking, button).clicked() {
                    actions.push(Action::Look);
                }
            });
            if blocked && next.is_some() {
                status_text(ui, Severity::Warning, language.t("error-update-busy"));
            }
        });
    }

    fn here_result(&self, ui: &mut egui::Ui, language: Language) {
        if let Step::Running(run) = &self.here.step {
            if self.here.command {
                busy(ui, language.t("platform-update-installing"));
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(200));
                download(ui, language, run.fraction());
                if ui
                    .add_enabled(
                        !run.cancel.is_cancelled(),
                        Button::secondary(language.t("platform-cancel")),
                    )
                    .clicked()
                {
                    run.cancel.cancel();
                }
            }
        } else if matches!(self.here.step, Step::Closing) {
            busy(ui, language.t("platform-update-closing"));
            muted(ui, language.t("platform-update-closing-hint"));
        } else if let Step::Failed(reason) = self.here.step {
            reason_text(ui, language, reason);
        } else if matches!(self.here.step, Step::ByHand) {
            status_text(ui, Severity::Info, language.t("platform-update-by-hand"));
        }
    }

    fn changes_card(&self, ui: &mut egui::Ui, language: Language) {
        let connected = self.state.iter().flatten();
        let known: Vec<UpdateChangesDto> = connected
            .filter_map(|state| state.available.as_ref())
            .flat_map(|next: &UpdateReleaseDto| next.changes.clone())
            .collect();
        let changes = if let (true, Some(Ok(Some(release)))) = (known.is_empty(), &self.here.looked)
        {
            release
                .changes_since(&self.here.installed)
                .into_iter()
                .map(|change| UpdateChangesDto {
                    version: change.version.to_string(),
                    notes: change.notes,
                })
                .collect()
        } else {
            known
        };
        if changes.is_empty() {
            return;
        }
        card_gap(ui);
        Card::new()
            .title(language.t("platform-update-changes"))
            .fill_width()
            .show(ui, |ui| {
                for change in &changes {
                    if changes.len() > 1 {
                        title(ui, TitleLevel::Section, &change.version);
                    }
                    for note in notes(&change.notes) {
                        match note {
                            Note::Heading(text) => {
                                ui.label(RichText::new(text).strong());
                            }
                            Note::Text(text) => {
                                ui.label(text);
                            }
                            Note::Item(text) => {
                                ui.horizontal_top(|ui| {
                                    ui.label("-");
                                    ui.add(egui::Label::new(text).wrap());
                                });
                            }
                        }
                    }
                }
            });
    }

    fn confirm(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        let Some(ask) = self.ask.clone() else { return };
        let (version, body) = match &ask {
            Ask::Connected(version) => (version.clone(), "platform-update-ask-daemon"),
            Ask::Here(version) => (
                version.to_string(),
                if self.here.command {
                    "platform-update-ask-command"
                } else if cfg!(target_os = "macos") {
                    "platform-update-ask-mac"
                } else if cfg!(windows) {
                    "platform-update-ask-windows"
                } else {
                    "platform-update-ask-appimage"
                },
            ),
        };
        let title = tr!(language, "platform-update-ask", version = version.as_str());
        let (mut commit, mut keep) = (false, false);
        let dialog = Dialog::new("update-ask", DialogSize::Small, &title).show(ctx, |ui, first| {
            ui.label(language.t(body));
            let buttons = dialog_actions(
                ui,
                Button::primary(install_text(language, &version)),
                Button::secondary(language.t("platform-cancel")),
                first,
            );
            commit = buttons.commit.clicked();
            keep = buttons.safe.clicked();
        });
        if commit {
            self.ask = None;
            match ask {
                Ask::Connected(version) => {
                    self.start(Working::Install);
                    actions.push(Action::Install(version));
                }
                Ask::Here(version) => actions.push(Action::InstallHere(version)),
            }
        } else if keep || dialog.close_requested {
            self.ask = None;
        }
    }
}

/// `version` is newer than `installed`.
fn newer(version: &str, installed: &Version) -> bool {
    Version::parse(version).is_ok_and(|version| version > *installed)
}

/// The choice between finished releases and pre-releases; the new one.
fn channels(
    ui: &mut egui::Ui,
    language: Language,
    enabled: bool,
    channel: UpdateChannel,
) -> Option<UpdateChannel> {
    ui.label(language.t("platform-update-channel"));
    let mut chosen = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (UpdateChannel::Stable, "platform-update-channel-stable"),
                (UpdateChannel::Beta, "platform-update-channel-beta"),
            ] {
                let selected = channel == value;
                if ui.selectable_label(selected, language.t(label)).clicked() && !selected {
                    chosen = Some(value);
                }
            }
        });
    });
    muted(ui, language.t("platform-update-channel-hint"));
    chosen
}

fn install_text(language: Language, version: &str) -> String {
    tr!(language, "platform-update-install", version = version)
}

fn card_title(language: Language, next: Option<&str>, installed: &str) -> String {
    match next {
        Some(version) => tr!(language, "platform-update-available", version = version),
        None => format!("Ferrosky {installed}"),
    }
}

fn facts(ui: &mut egui::Ui, language: Language, state: &UpdateStateDto) {
    if let Some(next) = &state.available {
        ui.label(tr!(
            language,
            "platform-update-installed",
            version = state.installed_version.as_str()
        ));
        let date = day(next.published);
        muted(
            ui,
            match next.size_bytes {
                Some(size) => tr!(
                    language,
                    "platform-update-published-size",
                    date = date,
                    size = language.size(size)
                ),
                None => tr!(language, "platform-update-published", date = date),
            },
        );
    } else if !state.configured {
        muted(ui, language.t("error-update-no-source"));
    } else if let Some(at) = state.checked_at {
        status_text(ui, Severity::Success, language.t("platform-update-current"));
        muted(
            ui,
            tr!(language, "platform-update-checked", date = when(at)),
        );
    }
    if state.configured
        && let Some(reason) = &state.check_error
    {
        reason_text(ui, language, reason);
    }
}

fn last_result(ui: &mut egui::Ui, language: Language, last: Option<&UpdateResultDto>) {
    let Some(last) = last else { return };
    let date = when(last.at);
    let (version, from) = (last.version.as_str(), last.from.as_str());
    let (severity, text) = match last.outcome {
        UpdateOutcome::Installed => (
            Severity::Success,
            tr!(
                language,
                "platform-update-last-installed",
                version = version,
                from = from,
                date = date
            ),
        ),
        UpdateOutcome::WentBack => (
            Severity::Warning,
            tr!(
                language,
                "platform-update-last-went-back",
                version = version,
                from = from,
                date = date
            ),
        ),
        UpdateOutcome::Failed | UpdateOutcome::Unknown => (
            Severity::Warning,
            tr!(
                language,
                "platform-update-last-failed",
                version = version,
                date = date
            ),
        ),
    };
    status_text(ui, severity, text);
    if last.outcome == UpdateOutcome::Failed
        && let Some(reason) = &last.reason
    {
        reason_text(ui, language, reason);
    }
}

fn download(ui: &mut egui::Ui, language: Language, fraction: Option<f32>) {
    busy(ui, language.t("platform-update-downloading"));
    if let Some(fraction) = fraction {
        progress(ui, fraction, None);
    }
}

/// The text of a reason id; an id from a newer daemon says that it failed.
fn reason_text(ui: &mut egui::Ui, language: Language, reason: &str) {
    let text = language
        .error_text(reason, &BTreeMap::new())
        .unwrap_or_else(|| language.t("error-update-install-failed").to_owned());
    status_text(ui, Severity::Warning, text);
}

/// Who installs it, when this program cannot.
fn how(language: Language, method: UpdateMethod, local: bool) -> &'static str {
    language.t(match method {
        UpdateMethod::DesktopApp if !local => "platform-update-how-app",
        UpdateMethod::Command => "platform-update-how-command",
        _ => "platform-update-how-manual",
    })
}

fn download_page(ui: &mut egui::Ui, language: Language, page: Option<&str>) {
    if let Some(page) = page
        && page.starts_with("https://")
        && ui
            .add(Button::secondary(language.t("platform-update-page")))
            .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(page));
    }
}

fn day(at: Timestamp) -> String {
    super::local_time(at.0, "%Y-%m-%d")
}

/// One paragraph of release notes.
#[derive(Debug, PartialEq, Eq)]
enum Note {
    Heading(String),
    Item(String),
    Text(String),
}

/// Release notes as plain paragraphs. They are Markdown from the changelog, of which only
/// headings, lists and line breaks matter here.
fn notes(markdown: &str) -> Vec<Note> {
    let mut found: Vec<Note> = Vec::new();
    let mut open = false;
    for line in markdown.lines().map(str::trim) {
        if line.is_empty() {
            open = false;
        } else if line.starts_with('#') {
            let text = line.trim_start_matches('#').trim();
            found.push(Note::Heading(text.to_owned()));
            open = false;
        } else if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            found.push(Note::Item(text.to_owned()));
            open = true;
        } else if let (true, Some(Note::Item(text) | Note::Text(text))) = (open, found.last_mut()) {
            text.push(' ');
            text.push_str(line);
        } else {
            found.push(Note::Text(line.to_owned()));
            open = true;
        }
    }
    for note in &mut found {
        let (Note::Heading(text) | Note::Item(text) | Note::Text(text)) = note;
        *text = plain(text);
    }
    found
}

/// Without the marks for bold and code, and links as their text.
fn plain(text: &str) -> String {
    let text = text.replace("**", "").replace('`', "");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(start) = rest.find('[') {
        let link = &rest[start + 1..];
        let parts = link.find("](").and_then(|middle| {
            let end = link[middle..].find(')')?;
            Some((&link[..middle], &link[middle + end + 1..]))
        });
        let Some((label, after)) = parts else { break };
        out.push_str(&rest[..start]);
        out.push_str(label);
        rest = after;
    }
    out + rest
}

/// Every state of the page with a name, for tests and the screenshot walkthrough.
#[cfg(test)]
pub(crate) fn examples() -> Vec<(&'static str, Panel)> {
    use tests::{job, loaded, state};
    let with = |state: UpdateStateDto, method| UpdateStateDto { method, ..state };
    let last = |outcome, reason: Option<&str>| {
        let mut state = state(false);
        state.last = Some(UpdateResultDto {
            outcome,
            version: "99.1.0".to_owned(),
            from: "0.2.0".to_owned(),
            reason: reason.map(str::to_owned),
            message: None,
            at: Timestamp(jiff::Timestamp::from_second(1_800_000_000).unwrap()),
        });
        state
    };
    let mut unreachable = state(false);
    unreachable.check_error = Some("update-unreachable".to_owned());
    let mut source = state(false);
    source.configured = false;
    let mut old = Panel::new(&Installation::Other);
    old.apply(Update::Loaded(Err(Failure::Unsupported)));
    let mut asking = loaded(state(true), None);
    asking.ask = Some(Ask::Connected("99.1.0".to_owned()));
    let mut here = loaded(with(state(true), UpdateMethod::DesktopApp), None);
    here.here.supported = true;
    let mut fetching = loaded(with(state(true), UpdateMethod::DesktopApp), None);
    fetching.here.supported = true;
    fetching.here_started();
    let mut closing = loaded(with(state(true), UpdateMethod::DesktopApp), None);
    closing.here.supported = true;
    closing.here_prepared(Ok(Next::Installer("Ferrosky.msi".into())));
    let mut failed = loaded(with(state(true), UpdateMethod::DesktopApp), None);
    failed.here.supported = true;
    failed.here_failed(&UpdateError::Changed(String::new()));
    let mut all = vec![
        ("update-current", loaded(state(false), None)),
        ("update-available", loaded(state(true), None)),
        ("update-asking", asking),
        (
            "update-downloading",
            loaded(state(true), Some(job("downloading"))),
        ),
        (
            "update-installing",
            loaded(state(true), Some(job("installing"))),
        ),
        (
            "update-installed",
            loaded(last(UpdateOutcome::Installed, None), None),
        ),
        (
            "update-went-back",
            loaded(last(UpdateOutcome::WentBack, None), None),
        ),
        (
            "update-failed",
            loaded(last(UpdateOutcome::Failed, Some("update-refused")), None),
        ),
        ("update-unreachable", loaded(unreachable, None)),
        ("update-no-source", loaded(source, None)),
        (
            "update-command",
            loaded(with(state(true), UpdateMethod::Command), None),
        ),
        ("update-here", here),
        ("update-here-downloading", fetching),
        ("update-here-closing", closing),
        ("update-here-failed", failed),
        ("update-unsupported", old),
    ];
    for (_, panel) in &mut all {
        // The running program does not read its own state over the example.
        panel.next_load = Some(Instant::now() + Duration::from_secs(3600));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::{JobProgress, JobState};

    type Bench = (Panel, Vec<Action>);

    pub(super) fn state(newer: bool) -> UpdateStateDto {
        let at = Timestamp(jiff::Timestamp::from_second(1_790_000_000).unwrap());
        UpdateStateDto {
            installed_version: "0.2.0".to_owned(),
            configured: true,
            daily: true,
            channel: Some(UpdateChannel::Beta),
            checked_at: Some(at),
            check_error: None,
            method: UpdateMethod::Daemon,
            available: newer.then(|| UpdateReleaseDto {
                version: "99.1.0".to_owned(),
                published: at,
                size_bytes: Some(74_000_000),
                page: Some("https://example.test/releases/tag/v99.1.0".to_owned()),
                changes: vec![
                    UpdateChangesDto {
                        version: "99.1.0".to_owned(),
                        notes: "### Added\n\n- **Dome** follows the mount\n  while guiding.\n- A [guide](https://example.test).".to_owned(),
                    },
                    UpdateChangesDto {
                        version: "99.0.0".to_owned(),
                        notes: "Faster start.".to_owned(),
                    },
                ],
            }),
            last: None,
        }
    }

    pub(super) fn job(message: &str) -> Job {
        Job {
            id: Uuid::from_u128(7),
            kind: JOB.to_owned(),
            state: JobState::Running,
            progress: JobProgress {
                fraction: Some(0.4),
                message: Some(message.to_owned()),
                detail: None,
            },
            resources: Vec::new(),
            created_at: Timestamp(jiff::Timestamp::UNIX_EPOCH),
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        }
    }

    pub(super) fn loaded(state: UpdateStateDto, job: Option<Job>) -> Panel {
        let mut panel = Panel::new(&Installation::Other);
        panel.apply(Update::Loaded(Ok((Box::new(state), job.map(Box::new)))));
        panel
    }

    const LOCAL: Link = Link {
        connected: true,
        local: true,
        busy: false,
    };
    const REMOTE: Link = Link {
        local: false,
        ..LOCAL
    };

    fn harness(panel: Panel, link: Link) -> Harness<'static, Bench> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 1000.0))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut Bench| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                sent.extend(panel.show(ui, Language::English, link));
                            },
                        );
                    }
                },
                (panel, Vec::new()),
            );
        h.run_steps(5);
        h
    }

    fn click(h: &mut Harness<'_, Bench>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    #[test]
    fn nothing_is_installed_without_a_confirmation() {
        let mut h = harness(loaded(state(true), None), LOCAL);
        assert!(
            h.query_by_label("Dome follows the mount while guiding.")
                .is_some()
        );
        click(&mut h, "Install 99.1.0");
        assert_eq!(h.state().1, []);
        click(&mut h, "Cancel");
        assert!(h.state().0.ask.is_none());
        click(&mut h, "Install 99.1.0");
        // The second button of that name is the one of the dialog.
        h.get_all_by_label("Install 99.1.0").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().1, [Action::Install("99.1.0".to_owned())]);
    }

    #[test]
    fn running_equipment_blocks_the_button_with_a_reason() {
        let mut h = harness(
            loaded(state(true), None),
            Link {
                busy: true,
                ..LOCAL
            },
        );
        assert!(h.query_by_label_contains("equipment is working").is_some());
        click(&mut h, "Install 99.1.0");
        assert!(h.state().0.ask.is_none());
    }

    #[test]
    fn the_other_computer_and_this_one_are_told_apart() {
        // The other computer is new already; this program is older.
        let mut newer = state(false);
        newer.installed_version = "99.1.0".to_owned();
        let mut panel = loaded(newer, None);
        panel.here.supported = true;
        let mut h = harness(panel, REMOTE);
        click(&mut h, "Install 99.1.0");
        h.get_all_by_label("Install 99.1.0").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().1, [Action::InstallHere(Version::new(99, 1, 0))]);
        // A program that cannot replace the other one says who can.
        let other = UpdateStateDto {
            method: UpdateMethod::Command,
            ..state(true)
        };
        let h = harness(loaded(other, None), REMOTE);
        assert!(h.query_by_label("Install 99.1.0").is_none());
        assert!(h.query_by_label_contains("ferrosky update").is_some());
    }

    #[test]
    fn the_restart_of_the_daemon_keeps_the_page() {
        let mut panel = loaded(state(true), Some(job("installing")));
        panel.apply(Update::Loaded(Err(Failure::Text("offline".to_owned()))));
        assert!(panel.running());
        let h = harness(panel, LOCAL);
        assert!(h.query_by_label_contains("restarts").is_some());
        assert!(h.query_by_label("Install 99.1.0").is_none());
    }

    #[tokio::test]
    async fn a_cancel_that_fails_is_reported() {
        // Nothing listens there.
        let client = crate::network::connect("http://127.0.0.1:9", "").unwrap();
        let answer = Action::Cancel(Uuid::from_u128(7)).execute(client).await;
        assert!(matches!(
            answer,
            Some(Update::Changed(Err(Failure::Text(_))))
        ));
    }

    #[test]
    fn release_notes_become_plain_text() {
        let found = notes("### Added\n- **One** `x`\n  more\n\nText [link](https://a.b) end [x]");
        assert_eq!(
            found,
            [
                Note::Heading("Added".to_owned()),
                Note::Item("One x more".to_owned()),
                Note::Text("Text link end [x]".to_owned()),
            ]
        );
    }
}
