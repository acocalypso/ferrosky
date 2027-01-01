// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Equipment chooser and profile controls.

use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use crate::devices::connector;
use crate::i18n::tr;
use crate::theme::components::{Banner, Button, Dialog, DialogSize, Severity, dialog_actions};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    DeviceDescriptorDto, DeviceKindDto as Kind, DeviceSummaryDto, DevicesSummaryDto,
    GenericDeviceStateDto, GuiderConnectionRequest, GuiderSourceDto, Job, ProfileCreateRequest,
    ProfileDto, ProfilePatch, ProfileSummary, Uuid,
};
use serde_json::{Value, json};

mod names;
mod profiles;

const JOB_TIMEOUT: Duration = Duration::from_secs(90);

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent in-flight and dialog flags"
)]
pub(super) struct Panel {
    kind: Kind,
    choices: Option<Vec<DeviceDescriptorDto>>,
    selected: Option<String>,
    profiles: Vec<ProfileSummary>,
    profile: Option<ProfileDto>,
    name: String,
    copy: bool,
    pending: bool,
    refresh: bool,
    scan: Option<Scan>,
    /// Slots whose devices were scanned since the profile was loaded.
    scanned: HashSet<Kind>,
    /// The last failure and the slot it belongs to, for the banner under that connector.
    error: Option<(Kind, String)>,
    /// The slot of the request in flight.
    request_kind: Option<Kind>,
    /// A rescan is in flight.
    rescanning: bool,
    /// A Connect all (`true`) or Disconnect all is in flight.
    batch_pending: bool,
    #[allow(
        clippy::option_option,
        reason = "outer: summary pending, inner: the job reported a failure"
    )]
    /// A Connect all has ended; the job's failure text, if it reported one.
    connect_summary: Option<Option<String>>,
    /// A disconnect that waits for a yes because a job uses the rig.
    confirm_disconnect: Option<Disconnect>,
    profile_dialog: profiles::DialogState,
    names: names::Names,
    /// The faulted slot that was asked for its error, and the answer.
    fault: Option<(Kind, Option<String>)>,
}

/// What a disconnect ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Disconnect {
    /// Every device.
    All,
    /// The device of one slot.
    One(Kind),
}

enum Scan {
    Cached,
    Refresh,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            kind: Kind::Camera,
            choices: None,
            selected: None,
            profiles: Vec::new(),
            profile: None,
            name: String::new(),
            copy: false,
            pending: false,
            refresh: true,
            scan: Some(Scan::Cached),
            scanned: HashSet::new(),
            error: None,
            request_kind: None,
            rescanning: false,
            batch_pending: false,
            connect_summary: None,
            confirm_disconnect: None,
            profile_dialog: profiles::DialogState::default(),
            names: names::Names::default(),
            fault: None,
        }
    }
}

pub(super) enum Request {
    Profiles,
    Create(String, Option<Uuid>),
    Rename(Uuid, String),
    Duplicate(Uuid, String),
    Delete(Uuid),
    Activate(Uuid),
    Devices(Kind, bool),
    Save(Uuid, Kind, Option<String>),
    Connect(Kind, String),
    Setup(Kind, String),
    Disconnect(Kind),
    Batch(bool),
    /// Store the choice in the profile, then connect (kinds the daemon does not remember).
    SaveAndConnect(Uuid, Kind, String),
    /// Cancel a connect job.
    CancelJob(Uuid),
    /// Ask a faulted slot for its error.
    Fault(Kind),
    /// Give the device `id` an own name, or `None` for the name of its driver.
    Name(Kind, String, Option<String>),
}

pub(super) enum Update {
    /// The active profile, all profiles and the own names of devices, if the daemon has them.
    Profiles(
        ProfileDto,
        Vec<ProfileSummary>,
        Option<BTreeMap<String, String>>,
    ),
    Names(BTreeMap<String, String>),
    Fault(Kind, String),
    Devices(Kind, Vec<DeviceDescriptorDto>),
    Action,
    Batch(bool, Option<String>),
    ProfileChanged,
    Error(String),
}

impl Request {
    /// Whether the request connects a chosen device.
    pub(super) fn connects(&self) -> bool {
        matches!(self, Self::Connect(..) | Self::SaveAndConnect(..))
    }

    pub(super) async fn execute(self, client: &Client) -> Update {
        let batch = match &self {
            Self::Batch(connect) => Some(*connect),
            _ => None,
        };
        let result = self.run(client).await.map_err(|error| {
            let text = crate::i18n::client_error_text(&error);
            // The banner finds the device by its slot, which a translated text lacks.
            let slot = error
                .problem()
                .and_then(|problem| problem.extensions.get("slot")?.as_str());
            match slot {
                Some(slot) if !text.contains(&format!("{slot}: ")) => format!("{slot}: {text}"),
                _ => text,
            }
        });
        match batch {
            Some(connect) => Update::Batch(connect, result.err()),
            None => result.unwrap_or_else(Update::Error),
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per request kind")]
    async fn run(self, client: &Client) -> Result<Update, ClientError> {
        match self {
            Self::Profiles => profiles(client).await,
            Self::Create(name, clone_from) => {
                let created = client
                    .create_profile(&ProfileCreateRequest { name, clone_from })
                    .await?;
                client.activate_profile(created.id).await?;
                profiles(client).await
            }
            Self::Activate(id) => {
                client.activate_profile(id).await?;
                profiles(client).await
            }
            Self::Rename(id, name) => {
                client
                    .patch_profile(
                        id,
                        &ProfilePatch {
                            name: Some(name),
                            description: None,
                        },
                    )
                    .await?;
                Ok(Update::ProfileChanged)
            }
            Self::Duplicate(id, name) => {
                client
                    .create_profile(&ProfileCreateRequest {
                        name,
                        clone_from: Some(id),
                    })
                    .await?;
                Ok(Update::ProfileChanged)
            }
            Self::Delete(id) => {
                client.delete_profile(id).await?;
                Ok(Update::ProfileChanged)
            }
            Self::Devices(kind, _) if kind == Kind::Guider => Ok(Update::Devices(kind, Vec::new())),
            Self::Devices(kind, refresh) => {
                let devices = if refresh {
                    client.rescan(kind).await?
                } else {
                    client.available(kind).await?
                };
                Ok(Update::Devices(kind, devices.items))
            }
            Self::Save(profile, kind, id) => {
                let mut patch = json!({ "devices": { kind.json_name(): { "deviceId": id } } });
                if kind == Kind::Guider
                    && let Some(source) = id.as_deref().and_then(guider_source)
                {
                    patch["guiding"] = json!({ "source": source });
                }
                client.patch_profile_settings(profile, &patch).await?;
                profiles(client).await
            }
            Self::Connect(Kind::Guider, id) => {
                let job = client
                    .guider_connect(
                        &GuiderConnectionRequest {
                            source: guider_source(&id),
                        },
                        None,
                    )
                    .await?;
                finish(client, job).await
            }
            Self::Connect(kind, id) => {
                client
                    .connect_and_wait(kind, Some(&id), JOB_TIMEOUT)
                    .await?;
                Ok(Update::Action)
            }
            Self::SaveAndConnect(profile, kind, id) => {
                let mut patch = json!({ "devices": { kind.json_name(): { "deviceId": id } } });
                if kind == Kind::Guider
                    && let Some(source) = guider_source(&id)
                {
                    patch["guiding"] = json!({ "source": source });
                }
                client.patch_profile_settings(profile, &patch).await?;
                Box::pin(Self::Connect(kind, id).run(client)).await
            }
            Self::Fault(kind) => {
                let state = client.device_state::<GenericDeviceStateDto>(kind).await?;
                let why = state.last_error_reason.and_then(|reason| {
                    crate::i18n::error_language().error_text(&reason, &state.last_error_reason_args)
                });
                Ok(Update::Fault(
                    kind,
                    why.or(state.last_error).unwrap_or_default(),
                ))
            }
            Self::Name(_, id, name) => {
                let known = client.set_device_name(&id, name.as_deref()).await?;
                Ok(Update::Names(known.names))
            }
            Self::CancelJob(id) => {
                client.cancel_job(id).await?;
                Ok(Update::Action)
            }
            Self::Setup(kind, id) => {
                finish(client, client.setup_dialog(kind, Some(&id)).await?).await
            }
            Self::Disconnect(Kind::Guider) => {
                client.guider_disconnect().await?;
                Ok(Update::Action)
            }
            Self::Disconnect(kind) => {
                client.disconnect(kind).await?;
                Ok(Update::Action)
            }
            Self::Batch(connect) => {
                let job = if connect {
                    client.connect_profile_equipment().await?
                } else {
                    client.disconnect_profile_equipment().await?
                };
                finish(client, job).await
            }
        }
    }
}

async fn profiles(client: &Client) -> Result<Update, ClientError> {
    let (list, profile) = tokio::try_join!(client.profiles(), client.active_profile())?;
    // An older daemon has no names; the devices keep those of their drivers.
    let names = client.device_names().await.ok().map(|known| known.names);
    Ok(Update::Profiles(profile, list.items, names))
}

async fn finish(client: &Client, job: Job) -> Result<Update, ClientError> {
    let terminal = if job.state.is_terminal() {
        job
    } else {
        client.wait_job(job.id, JOB_TIMEOUT).await?
    };
    job_result::<Value>(&terminal)?;
    Ok(Update::Action)
}

/// Guider choices: device id, message id of the name, and source.
const GUIDERS: [(&str, &str, GuiderSourceDto); 6] = [
    (
        "guider:internal",
        "equipment-guider-native",
        GuiderSourceDto::Internal,
    ),
    (
        "guider:phd2",
        "equipment-guider-phd2",
        GuiderSourceDto::Phd2,
    ),
    (
        "guider:direct",
        "equipment-guider-direct",
        GuiderSourceDto::Direct,
    ),
    (
        "guider:mgen2",
        "equipment-guider-mgen2",
        GuiderSourceDto::Mgen2,
    ),
    (
        "guider:mgen3",
        "equipment-guider-mgen3",
        GuiderSourceDto::Mgen3,
    ),
    (
        "guider:simulator",
        "equipment-guider-simulator",
        GuiderSourceDto::Simulator,
    ),
];

fn guider_source(id: &str) -> Option<GuiderSourceDto> {
    GUIDERS
        .iter()
        .find(|(key, _, _)| *key == id)
        .map(|(_, _, source)| *source)
}

/// The guider choices: device id and name.
pub(super) fn guiders(language: Language) -> impl Iterator<Item = (&'static str, &'static str)> {
    GUIDERS
        .iter()
        .map(move |(id, name, _)| (*id, language.t(name)))
}

/// A device whose name is not known yet is saved as `sim:mount` or `ascom:ASCOM.OnStep.Telescope`:
/// show the part people recognize.
pub(super) fn readable(name: &str) -> String {
    match name.split_once(':') {
        Some(("sim", _)) => "Simulator".to_owned(),
        Some(("ascom", program)) => program
            .trim_start_matches("ASCOM.")
            .split('.')
            .next()
            .unwrap_or(program)
            .to_owned(),
        // The address of the server says more than the number of the device on it.
        Some(("alpaca", server)) => server
            .split_once("://")
            .and_then(|(_, address)| address.split('/').next())
            .map_or_else(|| "Alpaca".to_owned(), |host| format!("Alpaca, {host}")),
        _ => name.to_owned(),
    }
}

/// The name of the guider choice `id`, else the id itself.
pub(super) fn guider_name(id: &str, language: Language) -> String {
    guiders(language)
        .find(|(key, _)| *key == id)
        .map_or(id, |(_, name)| name)
        .to_owned()
}

/// The name of a found device. A connection that only may lead to the device says so.
pub(super) fn device_label(device: &DeviceDescriptorDto, language: Language) -> String {
    if !device.unverified {
        return device.display_name.clone();
    }
    tr!(
        language,
        "equipment-maybe",
        name = device.display_name.as_str(),
        driver = connector::backend_label(&device.backend, language)
    )
}

impl Panel {
    pub(super) fn profile_choices(&self) -> &[ProfileSummary] {
        &self.profiles
    }

    /// Name of the loaded equipment profile for the global connection bar.
    pub(super) fn active_profile_name(&self) -> Option<&str> {
        self.profile.as_ref().map(|profile| profile.name.as_str())
    }

    pub(super) fn active_profile_id(&self) -> Option<Uuid> {
        self.profile.as_ref().map(|profile| profile.id)
    }

    /// Names of the Alpaca devices of the current type found by the last scan.
    pub(super) fn alpaca_found(&self) -> Vec<String> {
        self.choices
            .iter()
            .flatten()
            .filter(|choice| choice.backend == "alpaca")
            .map(|choice| choice.display_name.clone())
            .collect()
    }

    pub(super) fn busy(&self) -> bool {
        self.pending
    }

    pub(super) fn invalidate_profiles(&mut self) {
        self.refresh = true;
    }

    pub(super) fn invalidate_discovery(&mut self) {
        self.scan.get_or_insert(Scan::Cached);
    }

    /// Search again after a server was added or removed. The other slots search when they open.
    pub(super) fn rescan(&mut self) {
        self.scanned.clear();
        self.scan = (self.kind != Kind::Guider).then_some(Scan::Refresh);
    }

    pub(super) fn apply(&mut self, update: Update) {
        // A delayed profile or discovery reply must not consume the batch result.
        if matches!(update, Update::Batch(..)) {
            self.batch_pending = false;
        }
        self.pending = self.batch_pending;
        self.rescanning = false;
        let kind = if self.batch_pending {
            self.kind
        } else {
            self.request_kind.take().unwrap_or(self.kind)
        };
        match update {
            Update::Fault(kind, why) => self.fault = Some((kind, Some(why))),
            Update::Names(names) => {
                self.names.saved(names);
                self.invalidate_discovery();
            }
            Update::Profiles(profile, profiles, names) => {
                self.names.loaded(names);
                if self.profile.as_ref().is_none_or(|previous| {
                    previous.id != profile.id || self.selected == selection(previous, self.kind)
                }) {
                    self.selected = selection(&profile, self.kind);
                }
                self.profile = Some(profile);
                self.profiles = profiles;
            }
            Update::Devices(kind, devices) if self.kind == kind => self.choices = Some(devices),
            Update::Devices(..) => {}
            Update::Action => self.refresh = true,
            Update::Batch(connect, error) => {
                self.refresh = true;
                if connect {
                    self.connect_summary = Some(error);
                } else if let Some(error) = error {
                    self.error = Some((kind, error));
                }
            }
            Update::ProfileChanged => {
                self.profile_dialog.changed();
                self.refresh = true;
            }
            Update::Error(error) => self.error = Some((kind, error)),
        }
    }

    /// Show the device page of `kind`: load its saved choice and scan for devices once.
    pub(super) fn select(&mut self, kind: Kind) {
        if self.kind == kind {
            return;
        }
        self.kind = kind;
        self.selected = self
            .profile
            .as_ref()
            .and_then(|profile| selection(profile, kind));
        self.choices = None;
        self.scan = (kind != Kind::Guider).then(|| {
            // The cached list of a slot that was never rescanned holds at most the profile's
            // saved device, which hides the other drivers: scan afresh the first time.
            if self.scanned.contains(&kind) {
                Scan::Cached
            } else {
                Scan::Refresh
            }
        });
    }

    /// The id the profile saved for `kind`.
    pub(super) fn saved(&self, kind: Kind) -> Option<String> {
        self.profile
            .as_ref()
            .and_then(|profile| selection(profile, kind))
    }

    /// The autofocus step size of the active profile, which sizes the focuser's moves.
    pub(super) fn focus_step(&self) -> i64 {
        self.profile
            .as_ref()
            .and_then(|profile| profile.settings.0["autofocus"]["stepSize"].as_i64())
            .filter(|step| *step > 0)
            .unwrap_or(100)
    }

    /// The own name of the device `id`, else its name in the last scan of `kind`, else the id.
    pub(super) fn device_name(&self, kind: Kind, id: &str, language: Language) -> String {
        if kind == Kind::Guider {
            return guider_name(id, language);
        }
        if let Some(own) = self.names.of(id) {
            return own.to_owned();
        }
        self.choices
            .iter()
            .flatten()
            .find(|choice| choice.id == id && self.kind == kind)
            .map_or_else(|| id.to_owned(), |choice| choice.display_name.clone())
    }

    /// Slots the profile has a device for.
    pub(super) fn configured(&self) -> Vec<Kind> {
        self.profile.as_ref().map_or_else(Vec::new, |profile| {
            Kind::ALL
                .into_iter()
                .filter(|kind| selection(profile, *kind).is_some())
                .collect()
        })
    }

    /// Disconnect `kind` from the page header (the connector is folded away while connected).
    pub(super) fn disconnect(&mut self, kind: Kind) -> Option<Request> {
        self.issue(Some(Request::Disconnect(kind)))
    }

    /// Connect the device the profile has for `kind`.
    pub(super) fn reconnect(&mut self, kind: Kind) -> Option<Request> {
        let id = self.saved(kind)?;
        let request = if kind == Kind::Guider {
            Request::SaveAndConnect(self.active_profile_id()?, kind, id)
        } else {
            Request::Connect(kind, id)
        };
        self.issue(Some(request))
    }

    /// Disconnect `kind`, after a question when a job uses the rig.
    pub(super) fn ask_disconnect(&mut self, kind: Kind, rig_busy: bool) -> Option<Request> {
        if rig_busy {
            self.confirm_disconnect = Some(Disconnect::One(kind));
            return None;
        }
        self.disconnect(kind)
    }

    /// Say why the device of `kind` stopped; asks the daemon once per fault.
    pub(super) fn fault(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        devices: &DevicesSummaryDto,
        language: Language,
    ) -> Option<Request> {
        if !summary(devices, kind).faulted {
            if self.fault.as_ref().is_some_and(|(slot, _)| *slot == kind) {
                self.fault = None;
            }
            return None;
        }
        if let Some((slot, why)) = &self.fault
            && *slot == kind
        {
            let why = why.as_deref().filter(|why| !why.is_empty());
            let text = why.unwrap_or_else(|| language.t("equipment-device-fault"));
            Banner::new(Severity::Danger, text).show(ui);
            return None;
        }
        if self.pending {
            return None;
        }
        self.fault = Some((kind, None));
        self.issue(Some(Request::Fault(kind)))
    }

    /// Why the last request for `kind` failed.
    pub(super) fn failure(&self, ui: &mut egui::Ui, kind: Kind) {
        if let Some((failed, message)) = &self.error
            && *failed == kind
        {
            Banner::new(Severity::Danger, message).show(ui);
        }
    }

    /// Why the last request failed, on a page that shows no single device.
    pub(super) fn any_failure(&self, ui: &mut egui::Ui) {
        if let Some((_, message)) = &self.error {
            Banner::new(Severity::Danger, message).show(ui);
        }
    }

    /// Claim a request: it runs now, so the panel is busy until its update arrives.
    fn issue(&mut self, request: Option<Request>) -> Option<Request> {
        let request = request?;
        // Asking for a fault must not hide why the connection failed.
        if !matches!(request, Request::Fault(_)) {
            self.error = None;
        }
        self.pending = true;
        self.request_kind = Some(match &request {
            Request::Devices(kind, _)
            | Request::Save(_, kind, _)
            | Request::Connect(kind, _)
            | Request::Setup(kind, _)
            | Request::Disconnect(kind)
            | Request::Name(kind, ..)
            | Request::Fault(kind)
            | Request::SaveAndConnect(_, kind, _) => *kind,
            _ => self.kind,
        });
        self.rescanning = matches!(request, Request::Devices(_, true));
        self.batch_pending = matches!(request, Request::Batch(_));
        if matches!(request, Request::Batch(true)) {
            self.connect_summary = None;
        }
        Some(request)
    }

    /// The scan, refresh and profile reload that are due.
    pub(super) fn poll(&mut self, usable: bool) -> Option<Request> {
        if !usable || self.pending {
            return None;
        }
        let request = if std::mem::take(&mut self.refresh) {
            Some(Request::Profiles)
        } else {
            self.scan
                .take()
                .map(|scan| Request::Devices(self.kind, matches!(scan, Scan::Refresh)))
        };
        if let Some(Request::Devices(kind, _)) = &request {
            self.scanned.insert(*kind);
        }
        self.issue(request)
    }

    /// The profile choice and its management.
    pub(super) fn profile_bar(
        &mut self,
        ui: &mut egui::Ui,
        rig_connected: bool,
        usable: bool,
        language: Language,
    ) -> Option<Request> {
        let ready = usable && !self.pending;
        let request = ui
            .add_enabled_ui(ready, |ui| {
                self.profile_selector(ui, language, rig_connected)
            })
            .inner;
        let active = self.active_profile_id();
        if ui
            .add_enabled(
                ready && active.is_some(),
                Button::quiet(language.t("equipment-manage-profiles")),
            )
            .clicked()
        {
            // An older failure of a device has nothing to do with the profiles.
            self.error = None;
            self.profile_dialog.open(active);
        }
        let create = if rig_connected {
            None
        } else {
            ui.add_enabled_ui(ready, |ui| self.create_profile_menu(ui, language))
                .inner
        };
        let request = request.or(create).or_else(|| self.poll(usable));
        let request = self.issue(request);
        if self.pending {
            ui.spinner();
        }
        request
    }

    /// Connect missing devices and offer disconnect even on a partially connected rig.
    /// `rig_busy` asks before disconnecting because a job uses the rig.
    pub(super) fn all_button(
        &mut self,
        ui: &mut egui::Ui,
        devices: &DevicesSummaryDto,
        usable: bool,
        rig_busy: bool,
        language: Language,
    ) -> Option<Request> {
        let configured = self.configured();
        let connected = |kind: &Kind| summary(devices, *kind).connected;
        let ready = usable && !self.pending;
        if configured.iter().any(|kind| !connected(kind)) {
            let connect = Button::primary(language.t("equipment-connect-all"));
            let clicked = ui.add_enabled(ready, connect).clicked();
            if clicked {
                return self.issue(Some(Request::Batch(true)));
            }
        }
        if !Kind::ALL.iter().any(connected) {
            return None;
        }
        let disconnect = Button::secondary(language.t("equipment-disconnect-all"));
        let clicked = ui.add_enabled(ready, disconnect).clicked();
        if clicked && rig_busy {
            self.confirm_disconnect = Some(Disconnect::All);
            return None;
        }
        self.issue(clicked.then_some(Request::Batch(false)))
    }

    /// The Connect all summary banner. Returns the slot "Show" asks for.
    pub(super) fn connect_summary(
        &mut self,
        ui: &mut egui::Ui,
        devices: &DevicesSummaryDto,
        language: Language,
    ) -> Option<Kind> {
        let error = self.connect_summary.as_ref()?;
        let configured = self.configured();
        let failed: Vec<Kind> = configured
            .iter()
            .copied()
            .filter(|kind| !summary(devices, *kind).connected)
            .collect();
        if failed.is_empty() && error.is_none() {
            self.connect_summary = None;
            return None;
        }
        // The job names the device it stopped at; otherwise the first one still down.
        let first = failed
            .iter()
            .copied()
            .find(|kind| {
                error
                    .as_deref()
                    .is_some_and(|message| message.contains(&format!("{}: ", kind.path())))
            })
            .or_else(|| failed.first().copied());
        let detail = error.as_deref().map(|message| {
            let message = first
                .and_then(|kind| {
                    let marker = format!("{}: ", kind.path());
                    message
                        .find(&marker)
                        .map(|at| &message[at + marker.len()..])
                })
                .unwrap_or(message);
            match first {
                Some(kind) => tr!(
                    language,
                    "equipment-connect-failure",
                    device = label(kind, language),
                    error = message
                ),
                None => message.to_owned(),
            }
        });
        let text = {
            let connected = configured.len() - failed.len();
            let head = tr!(
                language,
                "equipment-connect-summary",
                connected = connected,
                total = configured.len()
            );
            match detail {
                Some(detail) => format!("{head} {detail}"),
                None => head,
            }
        };
        let show = first.map(|kind| {
            tr!(
                language,
                "equipment-show-device",
                device = label(kind, language)
            )
        });
        let mut banner =
            Banner::new(Severity::Warning, &text).dismiss(language.t("equipment-dismiss"));
        if let Some(show) = &show {
            banner = banner.action(show);
        }
        let response = banner.show(ui);
        if response.dismissed {
            self.connect_summary = None;
        }
        (response.action).then_some(first).flatten()
    }

    /// Disconnect all asked for a confirmation: draw it. Returns the request once confirmed.
    pub(super) fn disconnect_dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
    ) -> Option<Request> {
        let what = self.confirm_disconnect?;
        let (question, action) = match what {
            Disconnect::All => (
                language.t("equipment-disconnect-all-question").to_owned(),
                language.t("equipment-disconnect-all"),
            ),
            Disconnect::One(kind) => (
                tr!(
                    language,
                    "equipment-disconnect-one-question",
                    device = label(kind, language)
                ),
                language.t("equipment-disconnect"),
            ),
        };
        let dialog = Dialog::new("rig-disconnect-all", DialogSize::Small, &question).show(
            ctx,
            |ui, first_frame| {
                ui.label(language.t("equipment-disconnect-all-detail"));
                dialog_actions(
                    ui,
                    Button::danger(action),
                    Button::secondary(language.t("equipment-keep-connected")),
                    first_frame,
                )
            },
        );
        let commit = dialog.inner.commit.clicked();
        if commit || dialog.inner.safe.clicked() || dialog.close_requested {
            self.confirm_disconnect = None;
            ctx.request_repaint();
        }
        let request = commit.then_some(match what {
            Disconnect::All => Request::Batch(false),
            Disconnect::One(kind) => Request::Disconnect(kind),
        });
        self.issue(request)
    }

    /// The connector row of the shown slot, with its failure banner.
    pub(super) fn connector(
        &mut self,
        ui: &mut egui::Ui,
        devices: &DevicesSummaryDto,
        connecting: Option<Uuid>,
        usable: bool,
        language: Language,
    ) -> Option<Request> {
        let kind = self.kind;
        let device = summary(devices, kind);
        let guiders: Vec<(String, &str)> = if kind == Kind::Guider {
            guiders(language)
                .map(|(id, name)| (id.to_owned(), name))
                .collect()
        } else {
            Vec::new()
        };
        // A connected device is the choice, whatever the profile remembers.
        let saved = if device.connected {
            device.device_id.clone().or_else(|| self.saved(kind))
        } else {
            self.saved(kind)
        };
        let input = connector::Input {
            choices: self.choices.as_deref(),
            fixed: (kind == Kind::Guider).then_some(guiders.as_slice()),
            saved: saved.as_deref(),
            connected: device.connected,
            connected_name: device.display_name.as_deref().or(device.name.as_deref()),
            connecting,
            rescanning: self.rescanning,
            busy: !usable || self.pending,
        };
        if device.connected && self.selected.is_none() {
            self.selected.clone_from(&device.device_id);
        }
        let output = connector::show(ui, &mut self.selected, &input, language);
        if let Some((error_kind, message)) = &self.error
            && *error_kind == kind
        {
            Banner::new(Severity::Danger, message).show(ui);
        }
        let request = if output.cleared {
            self.profile
                .as_ref()
                .map(|profile| Request::Save(profile.id, kind, None))
        } else {
            output.action.and_then(|action| match action {
                connector::Action::Connect(id) if kind == Kind::Guider => self
                    .profile
                    .as_ref()
                    .map(|profile| Request::SaveAndConnect(profile.id, kind, id)),
                connector::Action::Connect(id) => Some(Request::Connect(kind, id)),
                connector::Action::Cancel(job) => Some(Request::CancelJob(job)),
                connector::Action::Disconnect => Some(Request::Disconnect(kind)),
                connector::Action::Rescan => Some(Request::Devices(kind, true)),
                connector::Action::Setup(id) => Some(Request::Setup(kind, id)),
            })
        };
        self.issue(request)
    }

    fn profile_selector(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        rig_connected: bool,
    ) -> Option<Request> {
        let active = self.profile.as_ref();
        let width = crate::theme::tokens(ui.ctx()).size.field_width[1].min(ui.available_width());
        let label = active.map_or_else(
            || language.t("equipment-select-profile").to_owned(),
            |profile| {
                tr!(
                    language,
                    "equipment-profile-named",
                    name = profile.name.as_str()
                )
            },
        );
        let output = ui
            .add_enabled_ui(!rig_connected, |ui| {
                egui::ComboBox::from_id_salt("equipment-profile")
                    .selected_text(label)
                    .width(width)
                    .truncate()
                    .show_ui(ui, |ui| {
                        self.profiles.iter().find_map(|profile| {
                            let clicked =
                                ui.selectable_label(profile.active, &profile.name).clicked();
                            (clicked && !profile.active).then_some(Request::Activate(profile.id))
                        })
                    })
            })
            .inner;
        crate::theme::components::named(output.response, language.t("equipment-profile"))
            .on_disabled_hover_text(
                language.t("equipment-disconnect-rig-before-switching-profiles"),
            );
        output.inner.flatten()
    }

    fn create_profile_menu(&mut self, ui: &mut egui::Ui, language: Language) -> Option<Request> {
        ui.menu_button(language.t("equipment-new-profile"), |ui| {
            let label = ui.label(language.t("equipment-profile-name"));
            ui.text_edit_singleline(&mut self.name)
                .labelled_by(label.id);
            ui.checkbox(&mut self.copy, language.t("equipment-copy-active-profile"));
            if ui
                .add_enabled(
                    !self.name.trim().is_empty(),
                    Button::primary(language.t("equipment-create-activate")),
                )
                .clicked()
            {
                let copy = self.active_profile_id().filter(|_| self.copy);
                ui.close();
                Some(Request::Create(
                    std::mem::take(&mut self.name).trim().to_owned(),
                    copy,
                ))
            } else {
                None
            }
        })
        .inner
        .flatten()
    }

    /// Keep a profile operation on screen until the daemon confirms it or reports an error.
    pub(super) fn profile_dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        online: bool,
    ) -> Option<Request> {
        let request = self.profile_dialog.show(
            ctx,
            &self.profiles,
            language,
            online && !self.pending,
            self.error.as_ref().map(|(_, message)| message.as_str()),
        );
        if request.is_some() {
            self.pending = true;
            self.error = None;
        }
        request
    }
}

fn selection(profile: &ProfileDto, kind: Kind) -> Option<String> {
    profile.settings.0["devices"][kind.json_name()]["deviceId"]
        .as_str()
        .map(str::to_owned)
}

pub(super) fn label(kind: Kind, language: Language) -> &'static str {
    language.t(match kind {
        Kind::Camera => "equipment-kind-camera",
        Kind::GuideCamera => "equipment-kind-guide-camera",
        Kind::Mount => "equipment-kind-mount",
        Kind::Focuser => "equipment-kind-focuser",
        Kind::FilterWheel => "equipment-kind-filter-wheel",
        Kind::Rotator => "equipment-kind-rotator",
        Kind::Dome => "equipment-kind-dome",
        Kind::FlatDevice => "equipment-kind-flat-device",
        Kind::Guider => "equipment-kind-guider",
        Kind::SafetyMonitor => "equipment-kind-safety-monitor",
        Kind::Switch => "equipment-kind-switch",
        Kind::Weather => "equipment-kind-weather",
    })
}

/// Device summary for an equipment slot.
pub(super) fn summary(devices: &DevicesSummaryDto, kind: Kind) -> &DeviceSummaryDto {
    match kind {
        Kind::Camera => &devices.camera,
        Kind::GuideCamera => &devices.guide_camera,
        Kind::Mount => &devices.mount,
        Kind::Focuser => &devices.focuser,
        Kind::FilterWheel => &devices.filter_wheel,
        Kind::Rotator => &devices.rotator,
        Kind::Dome => &devices.dome,
        Kind::FlatDevice => &devices.flat_device,
        Kind::Guider => &devices.guider,
        Kind::SafetyMonitor => &devices.safety_monitor,
        Kind::Switch => &devices.switch,
        Kind::Weather => &devices.weather,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_discovery_does_not_consume_connect_all_failure() {
        let mut panel = Panel::default();
        assert!(panel.issue(Some(Request::Batch(true))).is_some());
        panel.apply(Update::Devices(Kind::Mount, Vec::new()));
        assert!(panel.pending);
        assert!(panel.connect_summary.is_none());
        let failure = "filterwheel: unavailable".to_owned();
        panel.apply(Update::Batch(true, Some(failure.clone())));
        assert!(!panel.pending);
        assert_eq!(panel.connect_summary, Some(Some(failure)));
    }
}
