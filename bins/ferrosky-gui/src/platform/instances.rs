// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Instances and group: create, start, stop and open further instances on the
//! computer of the daemon, and set up the group of several cameras on one mount.

use super::{busy, card_gap, muted, web::Failure};
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Check, Chip, Dialog, DialogSize, Field, FieldWidth, Severity, Status,
    dialog_actions, status_text,
};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::InstanceRole;
use ferrosky_proto::coord::{CoordinationDto, OnLeaderLostDto, PeerLink};
use ferrosky_proto::instances::{
    CreateInstanceRequest, DevicesOfInstanceDto, GroupInvitationDto, GroupInviteRequest,
    GroupJoinRequest, GroupRequest, GroupRulesDto, GroupSetupDto, GroupSource, InstanceAccessDto,
    InstanceAccessRequest, InstancesDto, LocalInstanceDto, LocalInstanceState,
};
use ferrosky_proto::{DeviceDescriptorDto, DeviceKindDto};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

mod devices;
#[cfg(test)]
mod tests;

/// How often the open page reads the list: the daemon sends no events about other instances.
const REFRESH: Duration = Duration::from_secs(2);
/// How often the list is read for the switch in the top bar while the page is closed.
const WATCH: Duration = Duration::from_secs(20);
/// Name length the daemon accepts for instances and groups.
const NAME_MAX: usize = 32;

/// A request to run against the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the list and the group.
    Load,
    /// Create an instance and start it.
    Create(String),
    /// Start a stopped instance.
    Start(String),
    /// Stop an instance.
    Stop { name: String, force: bool },
    /// Remove an instance from the list.
    Remove { name: String, force: bool },
    /// Get in to another instance. `main` says that it is the main one, `devices` that its device
    /// page is wanted.
    Open {
        name: String,
        main: bool,
        devices: bool,
    },
    /// Show the device page of this instance; the app does that itself.
    ShowDevices,
    /// Search the devices of a kind.
    Search(DeviceKindDto),
    /// Choose the device of a slot of an instance.
    Assign {
        name: String,
        kind: DeviceKindDto,
        device: Option<String>,
    },
    /// Set up the group or change it.
    Form { request: GroupRequest, force: bool },
    /// Dissolve the group, or leave the group of another computer.
    Dissolve { force: bool },
    /// A code for an instance on another computer.
    Invite(String),
    /// Join the group of another computer.
    Join { code: String, force: bool },
}

/// Everything the page shows.
#[derive(Clone, Debug)]
pub(crate) struct Reading {
    list: InstancesDto,
    /// `None` when the daemon manages no instances.
    group: Option<GroupSetupDto>,
    live: Option<CoordinationDto>,
    /// The devices of each instance; empty with an older daemon.
    rigs: Vec<DevicesOfInstanceDto>,
}

/// Why an action failed.
#[derive(Clone, Debug)]
pub(crate) enum Refusal {
    /// This instance is working; the action can be repeated with force.
    Busy(String),
    /// Readable text.
    Text(String),
}

impl From<ClientError> for Refusal {
    fn from(error: ClientError) -> Self {
        let busy = error
            .problem()
            .filter(|p| p.reason.as_deref() == Some("instance-busy"))
            .and_then(|p| p.reason_args.get("instance").cloned());
        busy.map_or_else(
            || Self::Text(crate::i18n::client_error_text(&error)),
            Self::Busy,
        )
    }
}

/// Where to go.
pub(crate) struct Door {
    /// Port and credential of the instance.
    pub(crate) access: InstanceAccessDto,
    /// It is the main instance.
    pub(crate) main: bool,
    /// Go on to its device page.
    pub(crate) devices: bool,
}

/// The answer of the daemon.
pub(crate) enum Update {
    /// The state after [`Action::Load`].
    Loaded(Result<Box<Reading>, Failure>),
    /// The answer to an action that changes something.
    Done(Action, Result<(), Refusal>),
    /// The way in to an instance.
    Opened(Result<Door, Refusal>),
    /// The devices of a kind that were found.
    Found(DeviceKindDto, Result<Vec<DeviceDescriptorDto>, Refusal>),
    /// The code for another computer.
    Invited(Result<GroupInvitationDto, Refusal>),
}

async fn load(client: &Client) -> Result<Box<Reading>, Failure> {
    let list = client.instances().await?;
    let (group, live) = if list.supported {
        (
            Some(client.group_setup().await?),
            client.coordination().await.ok(),
        )
    } else {
        (None, None)
    };
    let rigs = client.instance_devices().await;
    Ok(Box::new(Reading {
        list,
        group,
        live,
        rigs: rigs.map_or_default(|answer| answer.instances),
    }))
}

impl Action {
    /// Run the request. `device` names this computer in the access list of the instance.
    pub(crate) async fn execute(self, client: Client, device: String) -> Update {
        let result = match &self {
            Self::Load => return Update::Loaded(load(&client).await),
            Self::Open {
                name,
                main,
                devices,
            } => {
                let (main, devices) = (*main, *devices);
                let request = InstanceAccessRequest {
                    client_name: device,
                };
                let access = client.access_instance(name, &request).await;
                return Update::Opened(
                    access
                        .map(|access| Door {
                            access,
                            main,
                            devices,
                        })
                        .map_err(Into::into),
                );
            }
            Self::Invite(name) => {
                let request = GroupInviteRequest { name: name.clone() };
                return Update::Invited(
                    client
                        .invite_group_member(&request)
                        .await
                        .map_err(Into::into),
                );
            }
            Self::Search(kind) => {
                let found = client.rescan(*kind).await;
                return Update::Found(*kind, found.map(|list| list.items).map_err(Into::into));
            }
            Self::Assign { name, kind, device } => {
                client
                    .assign_instance_device(name, *kind, device.as_deref())
                    .await
            }
            Self::ShowDevices => Ok(()),
            Self::Create(name) => client
                .create_instance(&CreateInstanceRequest { name: name.clone() })
                .await
                .map(drop),
            Self::Start(name) => client.start_instance(name).await,
            Self::Stop { name, force } => client.stop_instance(name, *force).await,
            Self::Remove { name, force } => client.remove_instance(name, *force).await,
            Self::Form { request, force } => client.form_group(request, *force).await,
            Self::Dissolve { force } => client.dissolve_group(*force).await,
            Self::Join { code, force } => {
                let request = GroupJoinRequest { code: code.clone() };
                client.join_group(&request, *force).await
            }
        };
        Update::Done(self, result.map_err(Into::into))
    }

    /// The same request, whatever is running.
    fn forced(mut self) -> Self {
        if let Self::Stop { force, .. }
        | Self::Remove { force, .. }
        | Self::Form { force, .. }
        | Self::Dissolve { force }
        | Self::Join { force, .. } = &mut self
        {
            *force = true;
        }
        self
    }
}

/// The group as the form shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Draft {
    name: String,
    leader: String,
    members: BTreeSet<String>,
    remote: Vec<String>,
    rules: GroupRulesDto,
}

impl Draft {
    fn read(reading: &Reading) -> Self {
        let grouped = reading
            .group
            .as_ref()
            .filter(|setup| setup.role != InstanceRole::Standalone);
        let group = grouped.and_then(|setup| setup.name.clone());
        let own = reading
            .list
            .instances
            .iter()
            .find(|i| i.current)
            .map_or_else(String::new, |i| i.name.clone());
        let leader = grouped.and_then(|_| {
            reading
                .usable()
                .find(|i| i.group == group && i.role == InstanceRole::Leader)
                .map(|i| i.name.clone())
        });
        Self {
            leader: leader.unwrap_or(own),
            members: reading
                .usable()
                .filter(|i| grouped.is_none() || i.group == group)
                .map(|i| i.name.clone())
                .collect(),
            remote: grouped
                .into_iter()
                .flat_map(|setup| &setup.followers)
                .filter(|member| member.remote)
                .map(|member| member.name.clone())
                .collect(),
            rules: reading.group.as_ref().map_or(
                GroupRulesDto {
                    max_wait_s: 600,
                    on_leader_lost: OnLeaderLostDto::Continue,
                    follow_target: false,
                    follow_group_sequence: false,
                },
                |setup| setup.rules,
            ),
            name: group.unwrap_or_else(|| "obs".to_owned()),
        }
    }

    fn request(&self) -> GroupRequest {
        GroupRequest {
            name: tidy(&self.name),
            leader: self.leader.clone(),
            followers: self
                .members
                .iter()
                .filter(|name| **name != self.leader)
                .cloned()
                .collect(),
            remote: self.remote.clone(),
            rules: self.rules,
        }
    }
}

impl Reading {
    /// The instances this daemon can put into a group.
    fn usable(&self) -> impl Iterator<Item = &LocalInstanceDto> {
        self.list.instances.iter().filter(|i| i.main || i.managed)
    }
}

/// Names are lower case.
fn tidy(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Why the daemon would refuse this name (`[a-z0-9-]{1,32}`), as the message id to show;
/// `missing` is the one for an empty name.
fn name_problem(name: &str, missing: &'static str) -> Option<&'static str> {
    let name = tidy(name);
    let allowed = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    if name.is_empty() {
        Some(missing)
    } else if name.len() > NAME_MAX || !name.bytes().all(allowed) {
        Some("instances-name-rule")
    } else {
        None
    }
}

/// The line under a blocked button.
fn reason(ui: &mut egui::Ui, language: Language, problem: Option<&'static str>) {
    if let Some(problem) = problem {
        status_text(ui, Severity::Info, language.t(problem));
    }
}

/// A question before an action.
#[derive(Clone, Debug)]
enum Question {
    Remove(String),
    /// Dissolve the group with this name; the flag is false for the group of another computer.
    Dissolve(String, bool),
    /// This instance is working.
    Busy(String, Action),
}

/// State of the page.
#[derive(Default)]
pub(crate) struct Panel {
    state: Option<Result<Box<Reading>, Failure>>,
    loading: bool,
    next_load: Option<Instant>,
    /// When the last answer to a load came.
    heard: Option<Instant>,
    /// The action in flight.
    working: Option<Action>,
    question: Option<Question>,
    /// The instance whose list of devices is open.
    opened: Option<String>,
    /// A device is being chosen.
    choice: Option<devices::Choice>,
    /// Name of the instance to create.
    name: String,
    /// The group form once the user changed something.
    draft: Option<Draft>,
    guest: String,
    invitation: Option<GroupInvitationDto>,
    copied: bool,
    code: String,
    /// What the last action did or why it failed.
    said: Option<(Severity, String)>,
}

impl Panel {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Tell something at the top of the page.
    pub(crate) fn tell(&mut self, severity: Severity, text: String) {
        self.said = Some((severity, text));
    }

    /// Take an answer. Returns where to go.
    pub(crate) fn apply(&mut self, update: Update, language: Language) -> Option<Door> {
        match update {
            Update::Loaded(result) => {
                self.loading = false;
                self.heard = Some(Instant::now());
                self.next_load = Some(Instant::now() + REFRESH);
                // A group being set up restarts instances: keep what is known meanwhile.
                if result.is_ok() || !matches!(self.state, Some(Ok(_))) {
                    self.state = Some(result);
                }
                return None;
            }
            Update::Done(action, result) => {
                self.working = None;
                self.next_load = None;
                match result {
                    Ok(()) => self.done(action, language),
                    Err(refusal) => self.refused(refusal, Some(action)),
                }
            }
            Update::Opened(result) => {
                self.working = None;
                match result {
                    Ok(door) => return Some(door),
                    Err(refusal) => self.refused(refusal, None),
                }
            }
            Update::Found(kind, result) => {
                let choice = self.choice.as_mut().filter(|choice| choice.kind == kind);
                match (choice, result) {
                    (Some(choice), Ok(found)) => choice.found = Some(found),
                    (Some(_), Err(refusal)) => {
                        self.choice = None;
                        self.refused(refusal, None);
                    }
                    (None, _) => {}
                }
            }
            Update::Invited(result) => {
                self.working = None;
                match result {
                    Ok(invitation) => {
                        self.invitation = Some(invitation);
                        self.copied = false;
                        self.guest.clear();
                    }
                    Err(refusal) => self.refused(refusal, None),
                }
            }
        }
        None
    }

    fn done(&mut self, action: Action, language: Language) {
        let text = match action {
            Action::Create(name) => {
                self.name.clear();
                tr!(language, "instances-created", name = name.as_str())
            }
            Action::Form { .. } | Action::Dissolve { .. } | Action::Join { .. } => {
                self.draft = None;
                self.invitation = None;
                self.code.clear();
                language.t("instances-group-forming").to_owned()
            }
            _ => return,
        };
        self.said = Some((Severity::Success, text));
    }

    fn refused(&mut self, refusal: Refusal, action: Option<Action>) {
        match (refusal, action) {
            (Refusal::Busy(name), Some(action)) => {
                self.question = Some(Question::Busy(name, action));
            }
            (Refusal::Busy(text) | Refusal::Text(text), _) => {
                self.said = Some((Severity::Danger, text));
            }
        }
    }

    fn run(&mut self, action: Action, actions: &mut Vec<Action>) {
        self.said = None;
        self.working = Some(action.clone());
        actions.push(action);
    }

    /// Whether to read the list now for the switch in the top bar.
    pub(crate) fn watch(&mut self, ctx: &egui::Context) -> Option<Action> {
        if self.loading {
            return None;
        }
        let wait = self
            .heard
            .map_or(Duration::ZERO, |at| WATCH.saturating_sub(at.elapsed()));
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return None;
        }
        self.loading = true;
        Some(Action::Load)
    }

    /// The running instances for the top bar; empty when there is nothing to choose.
    pub(crate) fn running(&self) -> Vec<&LocalInstanceDto> {
        let Some(Ok(reading)) = &self.state else {
            return Vec::new();
        };
        let running: Vec<_> = reading
            .list
            .instances
            .iter()
            .filter(|instance| instance.current || instance.state == LocalInstanceState::Running)
            .collect();
        if running.len() > 1 && running.iter().any(|instance| instance.current) {
            running
        } else {
            Vec::new()
        }
    }

    /// Go to another instance from outside the page.
    pub(crate) fn open(&mut self, port: u16) -> Option<Action> {
        if self.working.is_some() {
            return None;
        }
        let running = self.running();
        let instance = running.iter().find(|instance| instance.port == port)?;
        let action = Action::Open {
            name: instance.name.clone(),
            main: instance.main,
            devices: false,
        };
        self.said = None;
        self.working = Some(action.clone());
        Some(action)
    }

    /// The device page of this instance is shown.
    pub(crate) fn shown_devices(&mut self) {
        self.working = None;
    }

    /// Why the last action failed.
    pub(crate) fn problem(&self) -> Option<&str> {
        match &self.said {
            Some((Severity::Danger, text)) => Some(text),
            _ => None,
        }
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
        let due = self.next_load.is_none_or(|at| Instant::now() >= at);
        if due && !self.loading {
            self.loading = true;
            actions.push(Action::Load);
        }
        ui.ctx().request_repaint_after(REFRESH);
        egui::ScrollArea::vertical()
            .id_salt("instances-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(720.0));
                if let Some((severity, text)) = &self.said {
                    Banner::new(*severity, text).show(ui);
                    card_gap(ui);
                }
                let reading = match &self.state {
                    None => {
                        Card::new().loading(true).show(ui, |ui| {
                            busy(ui, language.t("platform-loading"));
                        });
                        return;
                    }
                    Some(Err(failure)) => {
                        let text = match failure {
                            Failure::Unsupported => language.t("instances-too-old"),
                            Failure::Text(text) => text.as_str(),
                        };
                        let retry = Banner::new(Severity::Warning, text)
                            .action(language.t("platform-retry"))
                            .show(ui)
                            .action;
                        if retry {
                            self.state = None;
                            self.next_load = None;
                        }
                        return;
                    }
                    Some(Ok(reading)) => reading.clone(),
                };
                self.list_card(ui, language, &reading, &mut actions);
                if let Some(setup) = &reading.group {
                    card_gap(ui);
                    self.group_card(ui, language, &reading, setup, &mut actions);
                    match setup.role {
                        InstanceRole::Leader => {
                            card_gap(ui);
                            self.invite_card(ui, language, &mut actions);
                        }
                        InstanceRole::Standalone => {
                            card_gap(ui);
                            self.join_card(ui, language, &mut actions);
                        }
                        InstanceRole::Follower => {}
                    }
                }
            });
        self.ask(ui.ctx(), language, &mut actions);
        self.choose(ui.ctx(), language, &mut actions);
        actions
    }

    fn list_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        reading: &Reading,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("instances-title"))
            .fill_width()
            .show(ui, |ui| {
                if !reading.list.supported {
                    muted(ui, language.t("instances-unsupported"));
                }
                if reading.list.supported {
                    muted(ui, language.t("instances-intro"));
                }
                for instance in &reading.list.instances {
                    ui.separator();
                    self.row(ui, language, reading, instance, actions);
                }
                if !reading.list.supported {
                    return;
                }
                ui.separator();
                let entered = Field::new(language.t("instances-name"))
                    .help(language.t("instances-name-help"))
                    .text_options(ui, &mut self.name, NAME_MAX, false)
                    .lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let problem = name_problem(&self.name, "instances-name-missing");
                let name = tidy(&self.name);
                let ready = self.working.is_none() && problem.is_none();
                let creating = matches!(self.working, Some(Action::Create(_)));
                let button = Button::primary(language.t("instances-create")).loading(creating);
                if ui.add_enabled(ready, button).clicked() || (entered && ready) {
                    self.run(Action::Create(name), actions);
                }
                reason(ui, language, problem);
            });
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        reading: &Reading,
        instance: &LocalInstanceDto,
        actions: &mut Vec<Action>,
    ) {
        let name = instance.name.as_str();
        let (status, state) = match instance.state {
            LocalInstanceState::Stopped => (Status::Idle, "instances-state-stopped"),
            LocalInstanceState::Starting => (Status::Running, "instances-state-starting"),
            LocalInstanceState::Running => (Status::Done, "instances-state-running"),
            LocalInstanceState::Stopping => (Status::Running, "instances-state-stopping"),
            LocalInstanceState::Failed => (Status::Failed, "instances-state-failed"),
        };
        let mut facts = Vec::new();
        if instance.current {
            facts.push(language.t("instances-here").to_owned());
        }
        if instance.main {
            facts.push(language.t("instances-main").to_owned());
        }
        if instance.port != 0 {
            facts.push(tr!(
                language,
                "instances-port",
                port = instance.port.to_string()
            ));
        }
        ui.horizontal_wrapped(|ui| {
            heading(ui, name);
            muted(ui, facts.join(", "));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(Chip::new(status, language.t(state)));
            if instance.busy {
                ui.add(Chip::new(Status::NeedsYou, language.t("instances-busy")));
            }
        });
        if let Some(error) = &instance.error {
            status_text(
                ui,
                Severity::Danger,
                tr!(language, "instances-error", error = error.as_str()),
            );
        }
        if !instance.managed && !instance.main {
            muted(ui, language.t("instances-foreign"));
        }
        let open = self.opened.as_deref() == Some(name);
        devices::summary(ui, language, reading, instance, open);
        if open {
            self.devices(ui, language, reading, instance, actions);
        }
        let known = reading
            .rigs
            .iter()
            .any(|rig| rig.instance == name && rig.known);
        self.buttons(ui, language, instance, known.then_some(open), actions);
    }

    /// Devices, open, start or stop, and remove. `opened` tells whether the list of devices is
    /// open; `None` when there is none.
    fn buttons(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        instance: &LocalInstanceDto,
        opened: Option<bool>,
        actions: &mut Vec<Action>,
    ) {
        let name = instance.name.as_str();
        let idle = self.working.is_none();
        ui.horizontal_wrapped(|ui| {
            if let Some(open) = opened {
                let button = Button::secondary(language.t("instances-short-devices"))
                    .accessible_name(tr!(language, "instances-devices", name = name));
                if ui.add(button).clicked() {
                    self.opened = (!open).then(|| name.to_owned());
                }
            }
            let mut button =
                |ui: &mut egui::Ui, text: &str, label: String, action: Action, quiet: bool| {
                    let loading = self.working.as_ref() == Some(&action);
                    let button = if quiet {
                        Button::quiet(text)
                    } else {
                        Button::secondary(text)
                    }
                    .accessible_name(label);
                    if ui.add_enabled(idle, button.loading(loading)).clicked() {
                        if let Action::Remove { name, .. } = action {
                            self.question = Some(Question::Remove(name));
                        } else {
                            self.said = None;
                            self.working = Some(action.clone());
                            actions.push(action);
                        }
                    }
                };
            let running = instance.state == LocalInstanceState::Running;
            if opened == Some(true) && (instance.current || running) {
                let action = if instance.current {
                    Action::ShowDevices
                } else {
                    Action::Open {
                        name: name.to_owned(),
                        main: instance.main,
                        devices: true,
                    }
                };
                button(
                    ui,
                    language.t("instances-open-devices"),
                    tr!(language, "instances-open-devices-named", name = name),
                    action,
                    false,
                );
            }
            if !instance.current && running {
                let action = Action::Open {
                    name: name.to_owned(),
                    main: instance.main,
                    devices: false,
                };
                button(
                    ui,
                    language.t("instances-short-open"),
                    tr!(language, "instances-open", name = name),
                    action,
                    false,
                );
            }
            if !instance.managed {
                return;
            }
            let (text, label, action) = match instance.state {
                LocalInstanceState::Stopped | LocalInstanceState::Failed => (
                    language.t("instances-short-start"),
                    tr!(language, "instances-start", name = name),
                    Action::Start(name.to_owned()),
                ),
                _ => (
                    language.t("instances-short-stop"),
                    tr!(language, "instances-stop", name = name),
                    Action::Stop {
                        name: name.to_owned(),
                        force: false,
                    },
                ),
            };
            button(ui, text, label, action, false);
            let remove = Action::Remove {
                name: name.to_owned(),
                force: false,
            };
            button(
                ui,
                language.t("instances-short-remove"),
                tr!(language, "instances-remove", name = name),
                remove,
                true,
            );
        });
    }

    fn group_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        reading: &Reading,
        setup: &GroupSetupDto,
        actions: &mut Vec<Action>,
    ) {
        let grouped = setup.role != InstanceRole::Standalone;
        let group = setup.name.clone().unwrap_or_default();
        let leads_here =
            |i: &&LocalInstanceDto| i.role == InstanceRole::Leader && i.group == setup.name;
        let local = !grouped || reading.usable().any(|i| leads_here(&i));
        let other = reading
            .usable()
            .find(|i| i.role == InstanceRole::Leader && i.group.is_some());
        Card::new()
            .title(language.t("instances-group-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("instances-group-intro"));
                if grouped {
                    membership(ui, language, reading, setup);
                }
                if let Some(other) = other.filter(|_| !grouped) {
                    ui.label(tr!(
                        language,
                        "instances-group-other",
                        group = other.group.as_deref().unwrap_or_default(),
                        name = other.name.as_str()
                    ));
                } else if local {
                    self.form(ui, language, reading, grouped, actions);
                }
                if grouped {
                    let label = language.t(if local {
                        "instances-group-dissolve"
                    } else {
                        "instances-group-leave"
                    });
                    let working = matches!(self.working, Some(Action::Dissolve { .. }));
                    if ui
                        .add_enabled(
                            self.working.is_none(),
                            Button::danger(label).loading(working),
                        )
                        .clicked()
                    {
                        self.question = Some(Question::Dissolve(group, local));
                    }
                }
            });
    }

    fn form(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        reading: &Reading,
        grouped: bool,
        actions: &mut Vec<Action>,
    ) {
        let names: Vec<&str> = reading.usable().map(|i| i.name.as_str()).collect();
        let known = self.draft.clone().unwrap_or_else(|| Draft::read(reading));
        let mut draft = known.clone();
        if names.len() < 2 && !grouped {
            status_text(ui, Severity::Info, language.t("instances-group-need-two"));
        }
        Field::new(language.t("instances-group-name")).text_options(
            ui,
            &mut draft.name,
            NAME_MAX,
            false,
        );
        let options: Vec<(String, &str)> = names.iter().map(|n| ((*n).to_owned(), *n)).collect();
        Field::new(language.t("instances-group-leader")).choice(ui, &mut draft.leader, &options);
        if names.len() > 1 {
            heading(ui, language.t("instances-group-followers"));
            for name in names.iter().filter(|name| **name != draft.leader) {
                let mut on = draft.members.contains(*name);
                if ui.add(Check::new(&mut on, name)).changed() {
                    if on {
                        draft.members.insert((*name).to_owned());
                    } else {
                        draft.members.remove(*name);
                    }
                }
            }
        }
        if !draft.remote.is_empty() {
            heading(ui, language.t("instances-group-remote"));
            let mut dropped = None;
            for name in &draft.remote {
                ui.horizontal_wrapped(|ui| {
                    ui.label(name);
                    let label = tr!(language, "instances-group-drop", name = name.as_str());
                    if ui.add(Button::quiet(label)).clicked() {
                        dropped = Some(name.clone());
                    }
                });
            }
            draft.remote.retain(|name| Some(name) != dropped.as_ref());
        }
        rules(ui, language, &mut draft.rules);
        muted(ui, language.t("instances-group-restart"));
        let forming = matches!(self.working, Some(Action::Form { .. }));
        let button = Button::primary(language.t(if grouped {
            "instances-group-change"
        } else {
            "instances-group-form"
        }))
        .loading(forming);
        let problem = name_problem(&draft.name, "instances-group-name-missing");
        let ready = self.working.is_none() && problem.is_none();
        let clicked = ui.add_enabled(ready, button).clicked();
        reason(ui, language, problem);
        let request = draft.request();
        // With one instance the line above already says it.
        if names.len() > 1 && request.followers.is_empty() && request.remote.is_empty() {
            status_text(ui, Severity::Info, language.t("instances-group-alone"));
        }
        if draft != known {
            self.draft = Some(draft);
        }
        if clicked {
            self.run(
                Action::Form {
                    request,
                    force: false,
                },
                actions,
            );
        }
    }

    fn invite_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("instances-group-invite-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("instances-group-invite-text"));
                Field::new(language.t("instances-group-invite-name")).text_options(
                    ui,
                    &mut self.guest,
                    NAME_MAX,
                    false,
                );
                let problem = name_problem(&self.guest, "instances-name-missing");
                let name = tidy(&self.guest);
                let working = matches!(self.working, Some(Action::Invite(_)));
                let button =
                    Button::secondary(language.t("instances-group-invite")).loading(working);
                let ready = self.working.is_none() && problem.is_none();
                if ui.add_enabled(ready, button).clicked() {
                    self.run(Action::Invite(name), actions);
                }
                reason(ui, language, problem);
                let Some(invitation) = &self.invitation else {
                    return;
                };
                ui.separator();
                heading(
                    ui,
                    &tr!(
                        language,
                        "instances-group-code",
                        name = invitation.name.as_str()
                    ),
                );
                ui.add(egui::Label::new(RichText::new(&invitation.code).monospace()).wrap());
                muted(ui, language.t("instances-group-code-help"));
                if ui
                    .add(Button::secondary(language.t("instances-group-copy")))
                    .clicked()
                {
                    ui.ctx().copy_text(invitation.code.clone());
                    self.copied = true;
                }
                if self.copied {
                    status_text(ui, Severity::Success, language.t("instances-group-copied"));
                }
            });
    }

    fn join_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("instances-group-join-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("instances-group-join-text"));
                Field::new(language.t("instances-group-join-code"))
                    .width(FieldWidth::Wide)
                    .text(ui, &mut self.code);
                let working = matches!(self.working, Some(Action::Join { .. }));
                let missing = self.code.trim().is_empty();
                let ready = self.working.is_none() && !missing;
                let button = Button::secondary(language.t("instances-group-join")).loading(working);
                if ui.add_enabled(ready, button).clicked() {
                    let code = self.code.trim().to_owned();
                    self.run(Action::Join { code, force: false }, actions);
                }
                reason(
                    ui,
                    language,
                    missing.then_some("instances-group-code-missing"),
                );
            });
    }

    /// The question before an action, over the window.
    fn ask(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        let Some(question) = self.question.clone() else {
            return;
        };
        let (title, text, commit, action) = match question {
            Question::Remove(name) => (
                tr!(language, "instances-remove-ask", name = name.as_str()),
                "instances-remove-text",
                tr!(language, "instances-remove", name = name.as_str()),
                Action::Remove { name, force: false },
            ),
            Question::Dissolve(group, true) => (
                tr!(
                    language,
                    "instances-group-dissolve-ask",
                    group = group.as_str()
                ),
                "instances-group-dissolve-text",
                language.t("instances-group-dissolve").to_owned(),
                Action::Dissolve { force: false },
            ),
            Question::Dissolve(group, false) => (
                tr!(
                    language,
                    "instances-group-leave-ask",
                    group = group.as_str()
                ),
                "instances-group-leave-text",
                language.t("instances-group-leave").to_owned(),
                Action::Dissolve { force: false },
            ),
            Question::Busy(name, action) => (
                tr!(language, "instances-busy-ask", name = name.as_str()),
                "instances-busy-text",
                language.t("instances-anyway").to_owned(),
                action.forced(),
            ),
        };
        let mut answer = None;
        let response =
            Dialog::new("instances-question", DialogSize::Small, &title).show(ctx, |ui, first| {
                ui.label(language.t(text));
                ui.add_space(theme::space(ui).section);
                let buttons = dialog_actions(
                    ui,
                    Button::danger(commit),
                    Button::secondary(language.t("instances-cancel")),
                    first,
                );
                if buttons.commit.clicked() {
                    answer = Some(true);
                } else if buttons.safe.clicked() {
                    answer = Some(false);
                }
            });
        if response.close_requested {
            answer = Some(false);
        }
        if let Some(yes) = answer {
            self.question = None;
            if yes {
                self.run(action, actions);
            }
        }
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).text_style(egui::TextStyle::Button));
}

/// The role of this instance and how many followers are linked.
fn membership(ui: &mut egui::Ui, language: Language, reading: &Reading, setup: &GroupSetupDto) {
    let group = setup.name.as_deref().unwrap_or_default();
    if setup.role == InstanceRole::Leader {
        ui.label(tr!(language, "instances-group-leads", group = group));
        let up = reading.live.iter().flat_map(|live| &live.peers);
        let up = up
            .filter(|peer| peer.role == InstanceRole::Follower && peer.link == PeerLink::Up)
            .count();
        ui.label(tr!(
            language,
            "instances-group-linked",
            up = up,
            total = setup.followers.len()
        ));
    } else {
        let url = setup.leader_url.as_deref().unwrap_or_default();
        ui.label(tr!(
            language,
            "instances-group-follows",
            group = group,
            url = url
        ));
    }
    if setup.source == GroupSource::File {
        muted(ui, language.t("instances-group-file"));
    }
}

fn rules(ui: &mut egui::Ui, language: Language, rules: &mut GroupRulesDto) {
    let mut wait = f64::from(rules.max_wait_s);
    let changed = Field::new(language.t("instances-group-wait"))
        .help(language.t("instances-group-wait-help"))
        .number(ui, &mut wait, 0.0..=3600.0, Some("s"))
        .changed();
    if changed {
        // The field keeps the number within its range.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let seconds = wait.round() as u32;
        rules.max_wait_s = seconds;
    }
    Field::new(language.t("instances-group-lost")).choice(
        ui,
        &mut rules.on_leader_lost,
        &[
            (
                OnLeaderLostDto::Continue,
                language.t("instances-group-lost-continue"),
            ),
            (
                OnLeaderLostDto::Pause,
                language.t("instances-group-lost-pause"),
            ),
            (
                OnLeaderLostDto::Abort,
                language.t("instances-group-lost-abort"),
            ),
        ],
    );
    ui.add(Check::new(
        &mut rules.follow_target,
        language.t("instances-group-target"),
    ));
    ui.add(Check::new(
        &mut rules.follow_group_sequence,
        language.t("instances-group-sequence"),
    ));
}

/// Every state of the page, for tests and pictures.
#[cfg(test)]
pub(crate) fn examples() -> Vec<(&'static str, Panel)> {
    tests::examples()
}
