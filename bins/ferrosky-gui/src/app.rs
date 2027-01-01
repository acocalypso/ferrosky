// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Desktop workstation: equipment, imaging, viewer, jobs and target search. All network I/O
//! runs on the tokio runtime; the UI thread only drains a channel and paints.

use crate::coach::{self, Panel as CoachPanel};
use crate::desktop::{self, LocalConnection};
use crate::diagnostics::{self, Panel as DiagnosticsPanel};
use crate::guide_log::{self, Panel as GuideLogPanel};
use crate::guiding_controls;
use crate::i18n::tr;
use crate::incidents::{self, Panel as IncidentsPanel};
use crate::launch::{self, Start};
use crate::network::{self, Snapshot, Target};
use crate::polar::{self, Panel as PolarPanel};
use crate::remote::{self, RemoteConnection};
use crate::shell::{Area, GuidingTab, duration_text, jobs_panel::job_label};
use crate::{prompts, sequence, shell};

mod rig;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(crate) enum SettingsTab {
    /// Site, time and GPS.
    #[default]
    SiteTime,
    Telescope,
    /// Saving images.
    Images,
    Guiding,
    Solvers,
    Planning,
    Planetarium,
    /// Sky pictures of the Atlas.
    Surveys,
    Notifications,
    /// Phone and web.
    Web,
    Instances,
    /// Access for AI clients.
    Mcp,
    /// Panels of plugins; listed only while there are some.
    Plugins,
    /// New versions.
    Updates,
    /// Restart and shut down.
    Power,
    /// Appearance of this window.
    Workstation,
    Help,
}

/// The two views of the Capture workspace once the daemon offers live stacking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum CaptureTab {
    #[default]
    Frames,
    /// Star size, background and guiding of the pictures of a night.
    Night,
    /// Tilt inspector.
    Tilt,
    LiveStack,
    /// Panels of plugins, where they have no room beside the image.
    Plugins,
}
mod atlas;
#[cfg(test)]
mod platform_tests;
mod platform_views;
mod plugin_views;
#[cfg(test)]
mod scheduler_tests;
mod settings_area;
#[cfg(test)]
mod sky_simulator;
#[cfg(test)]
mod survey_tests;
mod targets_panel;
mod tonight;
mod update_views;
pub(crate) use tonight::exposure_text;
#[cfg(test)]
mod visual_devices;
#[cfg(test)]
mod visual_focus;
#[cfg(test)]
mod visual_judging;
#[cfg(test)]
mod visual_newcomer;
#[cfg(test)]
mod visual_polar;
#[cfg(test)]
mod visual_slice4;
#[cfg(test)]
mod visual_slice5;
#[cfg(test)]
mod visual_slice6;
mod workstation;
use crate::settings_panel;
use crate::setup;
use crate::theme::Theme;
use crate::ui_preferences::{self, Change as InterfaceChange, Language, Mode as InterfaceMode};
use crate::{capture, viewer};
use crate::{devices, equipment, equipment_discovery, flats, focus, observatory_open, session_end};
use eframe::egui;
use ferrosky_client::{Client, ClientError, TargetFavorite};
use ferrosky_proto::Uuid;
use ferrosky_proto::catalog::CatalogVisibility;
use std::future::Future;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

const POLL: Duration = Duration::from_secs(2);

enum Update {
    Local(Result<LocalConnection, String>),
    Setup(Result<setup::Preferences, String>),
    SetupSite(Option<setup::Site>),
    /// The saved connection for a remote address chosen without a token, if any.
    SavedConnection(Option<RemoteConnection>),
    Remote(Box<remote::Update>),
    InterfaceSaved(Result<(), String>),
    Settings(Box<settings_panel::Update>),
    /// The Rig page's driver properties of one slot.
    RigProperties(
        ferrosky_proto::DeviceKindDto,
        Result<Vec<ferrosky_proto::DevicePropertyDto>, String>,
    ),
    Sequence(Box<sequence::Update>),
    Prompts(prompts::Update),
    Snapshot(Result<Box<Snapshot>, String>),
    Capture(Box<capture::Update>),
    Targets(u64, Result<Vec<Target>, String>),
    TargetMotion(targets_panel::MotionUpdate),
    TargetLibrary(targets_panel::LibraryUpdate),
    NinaImport(crate::nina_import::Update),
    Visibility(Result<(String, CatalogVisibility), String>),
    Favourites(Result<Vec<TargetFavorite>, String>),
    Polar(Box<polar::Update>),
    Focus(Box<focus::Update>),
    GuideTelemetry(Box<guiding_controls::Update>),
    Flats(Box<flats::Update>),
    Equipment(Box<equipment::Update>),
    EquipmentDiscovery(Box<equipment_discovery::Update>),
    RigDevices(devices::Update),
    EndSession(Box<session_end::Update>),
    OpenObservatory(Box<observatory_open::Update>),
    GuideLog(Box<guide_log::Update>),
    Coach(Box<coach::Update>),
    Incidents(Box<incidents::Update>),
    Diagnostics(Box<diagnostics::Update>),
    Action(Result<(), String>),
    /// A capture job was accepted (its id) or refused.
    CaptureStarted(Result<Uuid, String>),
    /// A long guiding request (connect, start, dither) finished.
    Guiding(Result<Option<ferrosky_proto::SettleResultDto>, String>),
    GuidingStop(Result<(), String>),
    Night(Box<tonight::Reading>),
    /// Picture and values of Tonight, with the panel generation that asked.
    TonightSession(u64, Box<tonight::SessionReading>),
    Atlas(Box<atlas::Reply>),
    Survey(Box<crate::surveys::Update>),
    SolverSettings(Box<crate::solver_settings::Update>),
    /// What the daemon offers (`GET /system/capabilities`).
    Capabilities(Result<ferrosky_proto::platform::SystemCapabilitiesDto, String>),
    Notifications(Box<crate::platform::notifications::Update>),
    SiteSync(Box<crate::platform::site_sync::Update>),
    Web(Box<crate::platform::web::Update>),
    Instances(Box<crate::platform::instances::Update>),
    Updates(Option<crate::platform::update::Update>),
    Power(crate::platform::power::Answer),
    Mcp(crate::platform::mcp::Update),
    /// The panels of all running plugins.
    PluginPanels(Result<Vec<crate::plugins::Described>, crate::plugins::Failure>),
    /// An answer for the page that manages plugins.
    PluginManager(Box<crate::plugins::manager::Update>),
    /// An answer for one panel of a plugin.
    PluginPanel(crate::plugins::PanelId, crate::plugins::PanelUpdate),
    /// An event of a plugin: topic and payload.
    PluginEvent(String, serde_json::Value),
    Load(Option<Box<ferrosky_proto::platform::SystemMetricsDto>>),
    Planetarium(Box<crate::platform::planetarium::Update>),
    Livestack(Box<crate::platform::livestack::Update>),
    Catalogue(Result<Vec<ferrosky_proto::catalog::CatalogPackDto>, String>),
    /// The event stream reported a change; refresh now.
    Poke(String),
    /// The daemon refused a command sent over the socket (a `mount.jog`); the localized reason.
    JogRefused(Option<String>),
    /// The instance name the daemon reported when the event stream opened.
    Instance(Option<String>),
}

struct Message {
    generation: u64,
    update: Update,
}

/// Frames and exposure of a capture started from this window.
#[derive(Clone, Copy)]
struct CapturePlan {
    job: Option<Uuid>,
    count: u32,
    exposure_s: f64,
}

impl CapturePlan {
    /// Current frame (1-based) and seconds left from the job's whole-capture fraction.
    fn position(self, fraction: f64) -> (u32, f64) {
        let fraction = fraction.clamp(0.0, 1.0);
        let count = f64::from(self.count.max(1));
        // `fraction * count` lies in 0..=count, so the cast cannot truncate meaningfully.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let done = (fraction * count).floor() as u32;
        let frame = (done + 1).min(self.count.max(1));
        let left = (1.0 - fraction) * count * self.exposure_s;
        (frame, left.max(0.0))
    }

    /// Frames not yet finished.
    fn remaining(self, fraction: f64) -> u32 {
        let (frame, _) = self.position(fraction);
        self.count.max(1) - frame + 1
    }
}

/// Which daemon this window uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    /// Nothing chosen yet (the connection screen, or a test fixture).
    None,
    /// The daemon on this computer: bundled and leased, or an installed service.
    Local,
    /// A daemon addressed directly; never starts or leases a local daemon.
    Remote,
}

// UI state flags (polling, pending requests, panels) are independent toggles, not a state machine.
#[allow(clippy::struct_excessive_bools)]
pub(super) struct App {
    runtime: Runtime,
    incoming: mpsc::Receiver<Message>,
    outgoing: mpsc::Sender<Message>,
    client: Option<Client>,
    watcher: Option<JoinHandle<()>>,
    local_job: Option<JoinHandle<()>>,
    local: Option<LocalConnection>,
    /// Earliest time to repeat the local rendezvous after a leased connection failed.
    local_retry_at: Instant,
    credential: Option<RemoteConnection>,
    link: Link,
    launch: launch::Screen,
    /// Read and write the user's workstation and connection files (off in tests).
    user_files: bool,
    /// No workstation settings existed at startup.
    first_run: bool,
    remote: remote::Panel,
    setup_preferences: setup::Preferences,
    setup: setup::Panel,
    settings: settings_panel::Panel,
    night: tonight::Panel,
    settings_tab: SettingsTab,
    mcp: crate::platform::mcp::Panel,
    plugin_panels: crate::plugins::Panels,
    plugin_manager: crate::plugins::manager::Manager,
    host_load: crate::host_load::HostLoad,
    atlas: atlas::Panel,
    surveys: crate::surveys::Panel,
    solvers: crate::solver_settings::Panel,
    features: crate::platform::Features,
    notifications: crate::platform::notifications::Panel,
    site_sync: crate::platform::site_sync::Panel,
    web: crate::platform::web::Panel,
    instances: crate::platform::instances::Panel,
    /// When another instance was opened from this window.
    opened_at: Instant,
    planetarium: crate::platform::planetarium::Panel,
    livestack: crate::platform::livestack::Panel,
    capture_tab: CaptureTab,
    sequence: sequence::Panel,
    generation: u64,
    theme: Theme,
    interface: ui_preferences::Preferences,
    preference_writer: Arc<tokio::sync::Mutex<()>>,
    shell: shell::Shell,
    prompts: prompts::Panel,
    address: String,
    token: String,
    max_texture: u32,
    snapshot: Option<Box<Snapshot>>,
    snapshot_at: Option<Instant>,
    next_poll: Instant,
    polling: bool,
    connection_error: Option<String>,
    notice: Option<String>,
    capture: capture::Panel,
    browse_bench: Option<Box<crate::browse_bench::Bench>>,
    confirm_exit: bool,
    exit_approved: bool,
    action_pending: bool,
    /// A connect, start or dither request of the guider is running; only guiding waits for it.
    guiding_pending: bool,
    guide_telemetry: guiding_controls::Telemetry,
    guide_recalibrate: Option<egui::Id>,
    /// The capture this window started, for "Frame 2 of 3, 5 s left".
    capture_plan: Option<CapturePlan>,
    target_picker: crate::targets::Picker,
    catalogue: targets_panel::Catalogue,
    focus_target_coordinates: bool,
    target_motion: targets_panel::Motion,
    sync_on_center: bool,
    target_library: targets_panel::Library,
    nina_import: crate::nina_import::Import,
    manual_ra: String,
    manual_dec: String,
    /// The last removed favourite, for Undo.
    removed_favourite: Option<TargetFavorite>,
    selected: Option<Target>,
    visibility: Option<CatalogVisibility>,
    /// The target [`Self::visibility`] is asked for; empty when there is nothing to wait for.
    visibility_id: String,
    favourites: Vec<TargetFavorite>,
    target_name: Option<String>,
    polar: PolarPanel,
    focus: focus::Panel,
    flats: flats::Panel,
    guide_log: GuideLogPanel,
    coach: CoachPanel,
    incidents: IncidentsPanel,
    diagnostics: DiagnosticsPanel,
    updates: crate::platform::update::Panel,
    power: crate::platform::power::Panel,
    /// The end of an update on this computer; it outlives a connection.
    update_steps: (
        mpsc::Sender<update_views::Step>,
        mpsc::Receiver<update_views::Step>,
    ),
    equipment: equipment::Panel,
    equipment_discovery: equipment_discovery::Panel,
    rig_devices: devices::Panel,
    rig_state: rig::State,
    /// Name of the daemon instance, from the event stream greeting.
    own_instance: Option<String>,
    /// The command sender of the open event stream (`mount.jog`).
    jog_commands: devices::CommandSlot,
    session_end: session_end::Panel,
    observatory_open: observatory_open::Panel,
}

/// The address to try first.
fn first_address() -> String {
    std::env::var("FERROSKY_URL").unwrap_or_else(|_| "http://127.0.0.1:7420".into())
}

impl App {
    pub(super) fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: Runtime,
        flag: Result<Option<launch::Flag>, String>,
    ) -> Self {
        let max_texture = cc.wgpu_render_state.as_ref().map_or(0, viewer::install);
        let mut app = Self::build(&cc.egui_ctx, runtime, max_texture);
        app.user_files = true;
        match ui_preferences::Preferences::load() {
            Ok(preferences) => {
                crate::theme::set_night_brightness(preferences.night_brightness);
                crate::theme::configure(
                    &cc.egui_ctx,
                    preferences.density,
                    preferences.reduce_motion,
                );
                app.theme = preferences.theme;
                app.theme.apply(&cc.egui_ctx);
                app.interface = preferences;
            }
            Err(error) => {
                app.notice = Some(tr!(
                    app.interface.language,
                    "app-read-interface-failed",
                    error = error.to_string()
                ));
            }
        }
        let saved = match setup::Preferences::load() {
            Ok(Some(preferences)) => Some(preferences),
            Ok(None) => {
                app.first_run = true;
                None
            }
            Err(error) => {
                app.notice = Some(tr!(
                    app.interface.language,
                    "app-read-workstation-failed",
                    error = error.to_string()
                ));
                None
            }
        };
        if let Some(preferences) = &saved {
            app.setup_preferences = preferences.clone();
        }
        let start = match flag {
            Ok(flag) => launch::resolve(
                flag.as_ref(),
                std::env::var("FERROSKY_URL").ok().as_deref(),
                saved.as_ref(),
            ),
            Err(error) => {
                app.launch.set_notice(error);
                Start::Screen
            }
        };
        let token = std::env::var("FERROSKY_TOKEN").unwrap_or_default();
        app.start(&cc.egui_ctx, &start, token, false);
        app
    }

    /// Begin with `start`. Only `Start::Local` may start or lease a daemon on this computer.
    /// `remember` saves the choice as the last connection.
    fn start(&mut self, ctx: &egui::Context, start: &Start, token: String, remember: bool) {
        match start {
            Start::Screen => {
                let always = self.setup_preferences.auto_connect;
                self.launch.open(always);
                return;
            }
            Start::Local => self.connect_local(ctx),
            Start::Remote(address) => self.connect_remote(ctx, address, token),
        }
        if remember {
            launch::remember(&mut self.setup_preferences, start, self.launch.always);
            self.save_launch(ctx);
        }
    }

    /// Use the daemon on this computer: an installed service, or the bundled daemon under a
    /// lease held by this window.
    fn connect_local(&mut self, ctx: &egui::Context) {
        self.link = Link::Local;
        self.launch.open = false;
        self.credential = None;
        self.token.clear();
        // Stop the current connection while the local rendezvous runs.
        if let Some(watcher) = self.watcher.take() {
            watcher.abort();
        }
        self.client = None;
        self.snapshot = None;
        self.connection_error = None;
        let leased = self
            .local
            .as_ref()
            .filter(|local| local.lease.is_some())
            .map(|local| local.address.clone());
        if let Some(address) = leased {
            self.address = address;
            self.reconnect(ctx);
        } else {
            self.local = None;
            self.start_local(ctx);
        }
        if std::mem::take(&mut self.first_run) {
            self.setup.open(&self.setup_preferences);
        }
    }

    /// Use a daemon by address. Releases any local lease, so a local desktop daemon is free to
    /// stop when idle, and never starts one.
    fn connect_remote(&mut self, ctx: &egui::Context, address: &str, token: String) {
        // Ready for a sign-in, should the daemon ask for one.
        self.remote.set_address(address);
        self.release_local();
        self.credential = None;
        address.trim().clone_into(&mut self.address);
        self.token = token;
        self.reconnect(ctx);
        if self.token.trim().is_empty() && self.user_files {
            let address = launch::normalise(&self.address);
            self.dispatch(ctx, async move {
                Update::SavedConnection(remote::saved_connection(address).await)
            });
        }
    }

    /// Switch to a remote link: stop a running local rendezvous and drop the local lease.
    fn release_local(&mut self) {
        self.link = Link::Remote;
        self.launch.open = false;
        if let Some(job) = self.local_job.take() {
            job.abort();
        }
        self.local = None;
    }

    fn save_launch(&self, ctx: &egui::Context) {
        if !self.user_files {
            return;
        }
        let preferences = self.setup_preferences.clone();
        let language = self.interface.language;
        self.dispatch(ctx, async move {
            let result = tokio::task::spawn_blocking(move || preferences.save())
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| {
                    result.map_err(|error| {
                        tr!(
                            language,
                            "app-save-workstation-failed",
                            error = error.to_string()
                        )
                    })
                });
            // Reported like any other settings write.
            Update::InterfaceSaved(result)
        });
    }

    /// Use the saved token for a remote address chosen without a token.
    fn apply_saved_connection(&mut self, ctx: &egui::Context, found: Option<RemoteConnection>) {
        if let Some(connection) = found.filter(|found| {
            self.link == Link::Remote
                && self.token.trim().is_empty()
                && same_address(&found.address, &self.address)
        }) {
            self.credential = Some(connection);
            self.reconnect(ctx);
        }
    }

    fn launch_action(&mut self, ctx: &egui::Context, action: launch::Action) {
        match action {
            launch::Action::Local => self.start(ctx, &Start::Local, String::new(), true),
            launch::Action::Remote { address, token } => {
                if let Err(error) = network::connect(&address, &token) {
                    self.launch.open = true;
                    self.launch.set_address(&address);
                    self.launch.set_notice(error);
                    return;
                }
                self.start(ctx, &Start::Remote(address), token, true);
            }
            launch::Action::Saved(address) => {
                let request = remote::Request::Select(address);
                let client = self.client.clone();
                self.dispatch(ctx, async move {
                    Update::Remote(Box::new(request.execute(client.as_ref()).await))
                });
            }
            launch::Action::SignIn => self.remote.open(),
            launch::Action::Close => {}
            launch::Action::Theme(theme) => {
                self.apply_interface(ctx, InterfaceChange::Theme(theme));
            }
        }
    }

    /// The connection screen, painted instead of the workspaces.
    fn connection_screen(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if let Some(request) = self.remote.load_request() {
            self.dispatch(ctx, async move {
                Update::Remote(Box::new(request.execute(None).await))
            });
        }
        let current = match self.link {
            Link::None => None,
            Link::Local => Some(
                self.interface
                    .language
                    .t("app-current-this-computer")
                    .to_owned(),
            ),
            Link::Remote => Some(launch::host_label(&self.address)),
        };
        let recent = self.setup_preferences.recent.clone();
        let view = launch::View {
            language: self.interface.language,
            theme: self.theme,
            saved: self.remote.saved(),
            recent: &recent,
            current,
            error: self
                .connection_error
                .as_deref()
                .filter(|_| self.link != Link::None),
        };
        if let Some(action) = self.launch.show(ui, &view) {
            self.launch_action(ctx, action);
        }
    }

    /// Text of the connection chip in the header: the computer, and the instance when it is not
    /// the usual one.
    fn link_label(&self) -> String {
        let computer = self.link_computer();
        match self.own_instance.as_deref() {
            Some(name) if name != ferrosky_app::instance::DEFAULT_INSTANCE => {
                format!("{name}, {computer}")
            }
            _ => computer,
        }
    }

    fn link_computer(&self) -> String {
        match self.link {
            Link::Remote if !launch::loopback(&self.address) => launch::host_label(&self.address),
            Link::None if self.client.is_some() && !launch::loopback(&self.address) => {
                launch::host_label(&self.address)
            }
            Link::None if self.client.is_none() => {
                self.interface.language.t("app-not-connected").to_owned()
            }
            _ => self
                .interface
                .language
                .t("app-link-this-computer")
                .to_owned(),
        }
    }

    /// Construct the application state without a window (also used by the headless tests).
    pub(super) fn build(ctx: &egui::Context, runtime: Runtime, max_texture: u32) -> Self {
        let (outgoing, incoming) = mpsc::channel();
        let theme = Theme::Dark;
        theme.apply(ctx);
        Self {
            runtime,
            incoming,
            outgoing,
            client: None,
            watcher: None,
            local_job: None,
            local: None,
            local_retry_at: Instant::now(),
            credential: None,
            link: Link::None,
            launch: launch::Screen::default(),
            user_files: false,
            first_run: false,
            remote: remote::Panel::default(),
            setup_preferences: setup::Preferences::default(),
            setup: setup::Panel::default(),
            settings: settings_panel::Panel::default(),
            night: tonight::Panel::default(),
            settings_tab: SettingsTab::default(),
            mcp: crate::platform::mcp::Panel::default(),
            plugin_panels: crate::plugins::Panels::default(),
            plugin_manager: crate::plugins::manager::Manager::default(),
            host_load: crate::host_load::HostLoad::default(),
            atlas: atlas::Panel::default(),
            surveys: crate::surveys::Panel::default(),
            solvers: crate::solver_settings::Panel::default(),
            features: crate::platform::Features::default(),
            notifications: crate::platform::notifications::Panel::default(),
            site_sync: crate::platform::site_sync::Panel::default(),
            web: crate::platform::web::Panel::default(),
            instances: crate::platform::instances::Panel::default(),
            opened_at: Instant::now(),
            planetarium: crate::platform::planetarium::Panel::default(),
            livestack: crate::platform::livestack::Panel::default(),
            capture_tab: CaptureTab::default(),
            sequence: sequence::Panel::default(),
            generation: 0,
            theme,
            interface: ui_preferences::Preferences::default(),
            preference_writer: Arc::new(tokio::sync::Mutex::new(())),
            shell: shell::Shell::default(),
            prompts: prompts::Panel::default(),
            address: first_address(),
            token: std::env::var("FERROSKY_TOKEN").unwrap_or_default(),
            max_texture,
            snapshot: None,
            snapshot_at: None,
            next_poll: Instant::now(),
            polling: false,
            connection_error: None,
            notice: None,
            capture: capture::Panel::default(),
            browse_bench: crate::browse_bench::Bench::from_env(),
            confirm_exit: false,
            exit_approved: false,
            action_pending: false,
            guiding_pending: false,
            guide_telemetry: guiding_controls::Telemetry::default(),
            guide_recalibrate: None,
            capture_plan: None,
            target_picker: crate::targets::Picker::default(),
            catalogue: targets_panel::Catalogue::default(),
            focus_target_coordinates: false,
            target_motion: targets_panel::Motion::default(),
            sync_on_center: true,
            target_library: targets_panel::Library::default(),
            nina_import: crate::nina_import::Import::default(),
            manual_ra: String::new(),
            manual_dec: String::new(),
            removed_favourite: None,
            selected: None,
            visibility: None,
            visibility_id: String::new(),
            favourites: Vec::new(),
            target_name: None,
            polar: PolarPanel::default(),
            focus: focus::Panel::default(),
            flats: flats::Panel::default(),
            guide_log: GuideLogPanel::default(),
            coach: CoachPanel::default(),
            incidents: IncidentsPanel::default(),
            diagnostics: DiagnosticsPanel::default(),
            power: crate::platform::power::Panel::default(),
            updates: crate::platform::update::Panel::new(
                &ferrosky_app::updates::installation::Installation::detect(),
            ),
            update_steps: mpsc::channel(),
            equipment: equipment::Panel::default(),
            equipment_discovery: equipment_discovery::Panel::default(),
            rig_devices: devices::Panel::default(),
            rig_state: rig::State::default(),
            own_instance: None,
            jog_commands: devices::CommandSlot::default(),
            session_end: session_end::Panel::default(),
            observatory_open: observatory_open::Panel::default(),
        }
    }

    /// The data directory of the daemon on this computer, when it is not the usual one.
    fn local_data_dir(&self) -> Option<std::path::PathBuf> {
        // The environment overrides are for development builds only.
        std::env::var_os("FERROSKY_DATA_DIR")
            .filter(|_| cfg!(debug_assertions))
            .map(Into::into)
            .or_else(|| self.setup_preferences.data_dir.clone())
    }

    fn start_local(&mut self, ctx: &egui::Context) {
        // A remote connection never starts or leases a local daemon.
        if self.local_job.is_some() || self.link != Link::Local {
            return;
        }
        let data_dir = self.local_data_dir();
        let simulate = self.setup_preferences.simulator
            || (cfg!(debug_assertions)
                && std::env::var("FERROSKY_SIM").is_ok_and(|value| value == "1"));
        let ctx = ctx.clone();
        let outgoing = self.outgoing.clone();
        let generation = self.generation;
        self.local_job = Some(self.runtime.spawn(async move {
            let update = Update::Local(desktop::connect(data_dir, simulate).await);
            if outgoing.send(Message { generation, update }).is_ok() {
                ctx.request_repaint();
            }
        }));
    }

    /// A desktop daemon that restarted has a new port and token. While this GUI still holds
    /// its lease, run the local rendezvous again instead of staying offline.
    fn recover_local(&mut self, ctx: &egui::Context) {
        self.leave_silent_instance(ctx);
        let leased = self.local.as_ref().is_some_and(|local| {
            local.lease.is_some() && same_address(&local.address, &self.address)
        });
        if leased
            && self.link == Link::Local
            && self.local_job.is_none()
            && Instant::now() >= self.local_retry_at
        {
            self.local_retry_at = Instant::now() + Duration::from_secs(5);
            self.start_local(ctx);
        }
    }

    fn reset_workspaces(&mut self) {
        self.capture.reconnect();
        self.action_pending = false;
        self.guiding_pending = false;
        self.guide_telemetry = guiding_controls::Telemetry::default();
        self.guide_recalibrate = None;
        self.focus = focus::Panel::default();
        self.capture_plan = None;
        self.shell.confirm = None;
        self.reset_targets();
        self.polar.clear_session();
        self.flats.reconnected();
        self.guide_log.clear();
        self.night.invalidate();
        self.surveys = crate::surveys::Panel::default();
        self.solvers = crate::solver_settings::Panel::default();
        self.features.clear();
        self.notifications.clear();
        self.site_sync.clear();
        self.web.clear();
        self.instances.clear();
        self.updates.disconnected();
        self.mcp.clear();
        self.plugin_panels.clear();
        self.plugin_manager.clear();
        self.host_load.clear();
        self.planetarium.clear();
        self.livestack.clear();
        self.capture_tab = CaptureTab::default();
        self.settings.clear();
        self.sequence = sequence::Panel::default();
        self.coach.clear();
        self.incidents.clear();
        self.diagnostics.clear();
        self.equipment = equipment::Panel::default();
        self.equipment_discovery = equipment_discovery::Panel::default();
        self.rig_devices = devices::Panel::default();
        self.rig_state.reset();
        self.session_end.reset();
        self.observatory_open.reset();
    }

    #[allow(clippy::too_many_lines)] // one step per workspace to reload
    fn reconnect(&mut self, ctx: &egui::Context) {
        self.generation = self.generation.wrapping_add(1);
        self.prompts.clear();
        if let Some(job) = self.local_job.take() {
            job.abort();
        }
        if self
            .credential
            .as_ref()
            .is_some_and(|saved| !same_address(&saved.address, &self.address))
        {
            self.credential = None;
        }
        if !self.at_sibling()
            && self
                .local
                .as_ref()
                .is_some_and(|local| !same_address(&local.address, &self.address))
        {
            self.local = None;
        }
        if let Some(watcher) = self.watcher.take() {
            watcher.abort();
        }
        self.polling = false;
        if let Some(request) = self.capture.abandon_live() {
            self.run_capture(ctx, request);
        }
        self.reset_workspaces();
        self.snapshot = None;
        self.snapshot_at = None;
        self.own_instance = None;
        self.notice = None;
        self.shell.toasts.clear();
        self.next_poll = Instant::now();
        let local = self.local.as_ref().filter(|local| local.lease.is_some());
        let token = self
            .credential
            .as_ref()
            .map(|saved| saved.token.as_str())
            .or_else(|| local.map(|local| local.token.as_str()))
            .unwrap_or(&self.token);
        (self.client, self.connection_error) = match network::connect(&self.address, token) {
            Ok(client) => (Some(client), None),
            Err(error) => (None, Some(error)),
        };
        if let Some(client) = self.client.clone() {
            let outgoing = self.outgoing.clone();
            let generation = self.generation;
            let repaint = ctx.clone();
            self.jog_commands = devices::CommandSlot::default();
            self.rig_devices.set_commands(self.jog_commands.clone());
            self.rig_devices.set_jog_rate(self.interface.jog_rate);
            self.watcher = Some(self.runtime.spawn(network::watch(
                client.clone(),
                self.jog_commands.clone(),
                move |topic, data| {
                    let update = if topic == "flats.frame" {
                        match serde_json::from_value(data.clone()) {
                            Ok(frame) => Update::Flats(Box::new(flats::Update::Frame(frame))),
                            Err(_) => return,
                        }
                    } else if topic == "sequence.node" {
                        match serde_json::from_value::<sequence::NodeEvent>(data.clone()) {
                            Ok(event) => {
                                Update::Sequence(Box::new(sequence::Update::NodeEvent(event)))
                            }
                            Err(_) => return,
                        }
                    } else if topic == network::HELLO {
                        Update::Instance(
                            data.get("instance")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned),
                        )
                    } else if topic == network::COMMAND_REFUSED {
                        Update::JogRefused(
                            data.get("detail")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned),
                        )
                    } else if topic.starts_with("autofocus.") {
                        let Some(update) = focus::event(topic, data) else {
                            return;
                        };
                        Update::Focus(Box::new(update))
                    } else if topic.starts_with("plugin.") && topic != "plugin.state" {
                        Update::PluginEvent(topic.to_owned(), data.clone())
                    } else {
                        Update::Poke(topic.to_owned())
                    };
                    if outgoing.send(Message { generation, update }).is_ok() {
                        repaint.request_repaint();
                    }
                },
            )));
            let caps = client.clone();
            self.run(
                ctx,
                async move { caps.system_capabilities().await },
                Update::Capabilities,
            );
            self.run(
                ctx,
                async move { network::favourites(&client).await },
                Update::Favourites,
            );
        }
    }

    fn run<T: Send + 'static>(
        &self,
        ctx: &egui::Context,
        future: impl Future<Output = Result<T, ClientError>> + Send + 'static,
        message: impl FnOnce(Result<T, String>) -> Update + Send + 'static,
    ) {
        self.dispatch(ctx, async move {
            message(
                future
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            )
        });
    }

    fn dispatch(&self, ctx: &egui::Context, future: impl Future<Output = Update> + Send + 'static) {
        let ctx = ctx.clone();
        let outgoing = self.outgoing.clone();
        let generation = self.generation;
        drop(self.runtime.spawn(async move {
            let update = future.await;
            if outgoing.send(Message { generation, update }).is_ok() {
                ctx.request_repaint();
            }
        }));
    }

    #[allow(clippy::too_many_lines)] // one arm per update
    fn apply(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Local(result) => {
                self.local_job = None;
                match result {
                    Ok(local) if self.link == Link::Local => {
                        self.address.clone_from(&local.address);
                        let prompt = local.requires_credentials
                            && self.token.trim().is_empty()
                            && self.credential.is_none();
                        self.local = Some(local);
                        self.reconnect(ctx);
                        if prompt {
                            self.remote.set_address(&self.address);
                            // An installed service needs a credential; ask instead of
                            // showing a bare connection failure.
                            self.launch.ask_token(
                                &self.address,
                                self.interface
                                    .language
                                    .t("app-service-needs-token")
                                    .to_owned(),
                            );
                        }
                    }
                    // The user switched to a remote daemon meanwhile; drop the lease.
                    Ok(_) => {}
                    Err(error) => self.connection_error = Some(error),
                }
            }
            Update::Setup(result) => self.apply_setup(ctx, result),
            Update::SetupSite(site) => self.setup.set_current_site(site),
            Update::SavedConnection(found) => self.apply_saved_connection(ctx, found),
            Update::Remote(update) => self.apply_remote(ctx, *update),
            Update::InterfaceSaved(result) => {
                if let Err(error) = result {
                    self.notice = Some(error);
                }
            }
            Update::Settings(update) => self.settings.apply(*update, self.interface.language),
            Update::RigProperties(kind, result) => self.rig_state.apply_properties(kind, result),
            Update::Night(reading) => self.night.apply(*reading),
            Update::TonightSession(generation, reading) => {
                self.night.apply_session(ctx, generation, *reading);
            }
            Update::Atlas(update) => self.apply_atlas(ctx, *update),
            Update::Survey(update) => self.surveys.apply(*update),
            Update::SolverSettings(update) => self.solvers.apply(*update),
            Update::Capabilities(result) => {
                if let Ok(caps) = result {
                    self.features.set(caps);
                }
            }
            Update::Notifications(update) => self.notifications.apply(*update),
            Update::SiteSync(update) => self.site_sync.apply(*update),
            Update::Web(update) => {
                if let Some(url) = self.web.apply(*update) {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            Update::Instances(update) => {
                let language = self.interface.language;
                let opened = matches!(*update, crate::platform::instances::Update::Opened(_));
                if let Some(door) = self.instances.apply(*update, language) {
                    if door.devices {
                        self.shell.nav.area = Area::Rig;
                    }
                    self.open_instance(ctx, door);
                } else if opened && self.shell.nav.area != Area::Settings {
                    // The page that would say it is not open.
                    self.notice = self.instances.problem().map(str::to_owned);
                }
            }
            Update::Updates(update) => {
                if let Some(update) = update {
                    self.updates.apply(update);
                }
            }
            Update::Power(answer) => self.power.apply(answer, self.interface.language),
            Update::Mcp(update) => self.mcp.apply(update),
            Update::PluginPanels(answer) => self.plugin_panels.loaded(answer),
            Update::PluginManager(answer) => self.plugin_manager.apply(*answer),
            Update::PluginPanel(id, update) => {
                if let Some(view) = self.plugin_panels.get_mut(id) {
                    view.apply(ctx, update);
                }
            }
            Update::PluginEvent(topic, data) => self.plugin_panels.event(&topic, &data),
            Update::Load(metrics) => self.host_load.apply(metrics.map(|metrics| *metrics)),
            Update::Planetarium(update) => {
                self.planetarium.apply(*update);
                if let Some(point) = self.planetarium.selection() {
                    self.select_point(ctx, point);
                }
            }
            Update::Livestack(update) => self.livestack.apply(ctx, *update),
            Update::Snapshot(result) => self.apply_snapshot(ctx, result),
            Update::Capture(update) => self.capture.apply(ctx, *update),
            Update::TargetMotion(update) => self.apply_target_motion(ctx, update),
            Update::TargetLibrary(update) => self.apply_target_library(update),
            Update::NinaImport(update) => self.nina_import.apply_update(update),
            update @ (Update::Targets(..)
            | Update::Visibility(_)
            | Update::Favourites(_)
            | Update::Action(_)
            | Update::CaptureStarted(_)
            | Update::Guiding(_)
            | Update::GuidingStop(_)
            | Update::Catalogue(_)) => self.apply_action(update),
            Update::Polar(update) => self.polar.apply(ctx, *update),
            Update::Focus(update) => self.focus.apply(*update),
            Update::GuideTelemetry(update) => self.guide_telemetry.apply(ctx, *update),
            Update::Flats(update) => self.flats.apply(*update),
            Update::GuideLog(update) => {
                if let Some(request) = self.guide_log.apply(*update) {
                    self.run_guide_log(ctx, request);
                }
            }
            Update::Coach(update) => {
                for request in self.coach.apply(*update) {
                    self.run_coach(ctx, request);
                }
            }
            Update::Incidents(update) => {
                for request in self.incidents.apply(*update) {
                    self.run_incidents(ctx, request);
                }
            }
            Update::Diagnostics(update) => self.diagnostics.apply(*update),
            Update::Prompts(update) => self.prompts.apply(update),
            Update::Sequence(update) => {
                if matches!(
                    &*update,
                    sequence::Update::Saved(Ok((
                        ferrosky_sequencer::store::Collection::Targets,
                        _
                    )))
                ) {
                    self.target_library.invalidate();
                }
                self.sequence.apply(*update);
            }
            Update::Equipment(update) => {
                self.equipment.apply(*update);
                self.next_poll = Instant::now();
            }
            Update::EquipmentDiscovery(update) => {
                if self.equipment_discovery.apply(*update) {
                    self.equipment.rescan();
                }
            }
            Update::RigDevices(update) => self.rig_devices.apply(update),
            Update::EndSession(update) => self.session_end.update(*update),
            Update::OpenObservatory(update) => self.observatory_open.update(*update),
            Update::Poke(topic) => self.event(&topic),
            Update::JogRefused(detail) => self.jog_refused(detail),
            Update::Instance(name) => self.own_instance = name,
        }
    }

    fn apply_snapshot(&mut self, ctx: &egui::Context, result: Result<Box<Snapshot>, String>) {
        self.polling = false;
        self.next_poll = Instant::now() + POLL;
        match result {
            Ok(snapshot) => {
                self.connection_error = None;
                self.snapshot_at = Some(Instant::now());
                self.snapshot = Some(snapshot);
            }
            Err(error) => {
                self.connection_error = Some(error);
                self.recover_local(ctx);
            }
        }
    }

    /// Results of searches, favourites, operator actions, captures, guiding requests and the catalogue check.
    fn apply_action(&mut self, update: Update) {
        match update {
            Update::Targets(id, result) => self.target_picker.apply(id, result),
            Update::Visibility(result) => match result {
                Ok((id, visibility)) => {
                    if self.visibility_id == id {
                        self.visibility = Some(visibility);
                    }
                }
                Err(error) => {
                    self.visibility_id.clear();
                    self.notice = Some(error);
                }
            },
            Update::Favourites(result) => {
                self.action_pending = false;
                match result {
                    Ok(list) => {
                        self.sequence.set_favourites(&list);
                        self.favourites = list;
                        self.sequence.invalidate_target_library();
                    }
                    Err(error) => self.notice = Some(error),
                }
            }
            Update::Action(result) => {
                self.action_pending = false;
                self.update_action(result);
            }
            Update::CaptureStarted(result) => {
                self.action_pending = false;
                match result {
                    Ok(id) => {
                        if let Some(plan) = &mut self.capture_plan {
                            plan.job = Some(id);
                        }
                        self.update_action(Ok(()));
                    }
                    Err(error) => {
                        self.capture_plan = None;
                        self.update_action(Err(error));
                    }
                }
            }
            Update::Guiding(result) => {
                self.guiding_pending = false;
                if let Ok(Some(report)) = &result
                    && !report.success
                {
                    self.shell.toasts.push(
                        crate::theme::components::Severity::Warning,
                        guiding_controls::settle_warning(report, self.interface.language),
                    );
                }
                self.update_action(result.map(|_| ()));
            }
            Update::GuidingStop(result) => self.update_action(result),
            Update::Catalogue(result) => self.apply_catalogue(result),
            _ => {}
        }
    }

    fn mode(&self) -> InterfaceMode {
        self.interface.mode(
            self.equipment.active_profile_id(),
            self.setup_preferences.initial_mode,
        )
    }

    fn advanced(&self) -> bool {
        self.mode() == InterfaceMode::Advanced
    }

    fn set_mode(&mut self, ctx: &egui::Context, mode: InterfaceMode) {
        if let Some(profile) = self.equipment.active_profile_id() {
            self.apply_interface(ctx, InterfaceChange::ProfileMode(profile, mode));
        } else {
            self.setup_preferences.initial_mode = mode;
            self.save_launch(ctx);
        }
    }

    fn apply_interface(&mut self, ctx: &egui::Context, change: InterfaceChange) {
        self.interface.apply(change.clone());
        crate::theme::set_night_brightness(self.interface.night_brightness);
        crate::theme::configure(ctx, self.interface.density, self.interface.reduce_motion);
        self.theme = self.interface.theme;
        self.theme.apply(ctx);
        if !self.user_files {
            return;
        }
        let writer = Arc::clone(&self.preference_writer);
        let language = self.interface.language;
        self.dispatch(ctx, async move {
            let _guard = writer.lock().await;
            let result =
                tokio::task::spawn_blocking(move || ui_preferences::Preferences::save(change))
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| {
                        result.map_err(|error| {
                            tr!(
                                language,
                                "app-save-interface-failed",
                                error = error.to_string()
                            )
                        })
                    });
            Update::InterfaceSaved(result)
        });
    }

    fn apply_setup(&mut self, ctx: &egui::Context, result: Result<setup::Preferences, String>) {
        let Some(preferences) = self.setup.apply(result) else {
            return;
        };
        // Setup changes storage, simulator and display defaults; the connection choice
        // belongs to the connection screen.
        self.setup_preferences.data_dir = preferences.data_dir;
        self.setup_preferences.simulator = preferences.simulator;
        self.setup_preferences.initial_mode = preferences.initial_mode;
        if self.link == Link::Local && self.client.is_none() {
            self.start_local(ctx);
        } else {
            self.equipment.invalidate_profiles();
        }
    }

    fn apply_remote(&mut self, ctx: &egui::Context, update: remote::Update) {
        if let Some(connection) = self.remote.apply(update) {
            let start = Start::Remote(connection.address.clone());
            self.release_local();
            self.address.clone_from(&connection.address);
            self.token.clear();
            self.credential = Some(connection);
            self.reconnect(ctx);
            launch::remember(&mut self.setup_preferences, &start, self.launch.always);
            self.save_launch(ctx);
        }
    }

    /// The daemon refused a jog: show why, and refresh the readings.
    fn jog_refused(&mut self, detail: Option<String>) {
        self.next_poll = Instant::now();
        self.rig_devices.jog_refused(detail);
    }

    fn event(&mut self, topic: &str) {
        if topic.starts_with("image.") {
            self.capture.refresh_history();
            self.night.poke();
        }
        if topic.starts_with("notification.") || topic == "report.created" {
            self.notifications.poke();
            if topic == "report.created" {
                self.sequence.reports.poke();
            }
            return;
        }
        if topic == "update.changed" {
            self.updates.poke();
            return;
        }
        if topic == "gnss.state" {
            self.site_sync.poke();
            return;
        }
        if topic.starts_with("livestack.") {
            self.livestack.poke();
            return;
        }
        if matches!(topic, "sequence.state" | "sequence.changed") {
            self.sequence.poke();
            return;
        }
        if topic == "plugin.state" {
            // Its sequence items, settings section and panels come and go with a plugin.
            self.plugin_panels.mark_stale();
            self.plugin_manager.mark_stale();
            self.sequence.invalidate_target_library();
            self.settings.mark_stale();
            return;
        }
        if topic.starts_with("prompt.") {
            self.prompts.poke();
            self.flats.poke();
            return;
        }
        match topic {
            "job.finished" => self.flats.poke(),
            // A run another client started shows up here too.
            "job.created" => self.flats.job_created(),
            _ => {}
        }
        if topic.starts_with("guider.") && topic != "guider.state" {
            if topic.starts_with("guider.incident") {
                self.incidents.poke();
            } else {
                self.coach.poke();
            }
            return;
        }
        self.next_poll = Instant::now();
        match topic {
            "settings.changed" => {
                self.night.invalidate();
                self.flats.invalidate();
                self.equipment.invalidate_profiles();
                self.settings.mark_stale();
            }
            "device.usbChanged" => self.equipment_discovery.usb_changed(),
            "device.availableChanged" => self.equipment.invalidate_discovery(),
            "device.namesChanged" => {
                self.equipment.invalidate_profiles();
                self.equipment.invalidate_discovery();
            }
            "profile.activated" => {
                self.night.invalidate();
                self.flats.invalidate();
                self.equipment.invalidate_profiles();
                self.equipment_discovery.profile_changed();
                self.settings.clear();
            }
            "profile.created" | "profile.deleted" => {
                self.night.invalidate();
                self.flats.invalidate();
                self.equipment.invalidate_profiles();
            }
            _ => {}
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        self.update_steps(ctx);
        while let Ok(message) = self.incoming.try_recv() {
            if message.generation == self.generation {
                self.apply(ctx, message.update);
            }
        }
        self.follow_updates(ctx);
        let Some(client) = self.client.clone() else {
            return;
        };
        if !self.polling && Instant::now() >= self.next_poll {
            self.polling = true;
            let client = client.clone();
            self.run(
                ctx,
                async move { network::snapshot(&client).await.map(Box::new) },
                Update::Snapshot,
            );
        }
        if let Some(snapshot) = &self.snapshot {
            for request in self
                .capture
                .tick(snapshot, self.shell.nav.area == Area::Capture)
            {
                self.run_capture(ctx, request);
            }
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn run_polar(&self, ctx: &egui::Context, request: polar::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Polar(Box::new(request.execute(&client).await))
            });
        }
    }

    fn run_focus(&self, ctx: &egui::Context, request: focus::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Focus(Box::new(request.execute(&client).await))
            });
        }
    }

    fn focus_area(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let workspace = focus::Workspace {
            theme: self.theme,
            language: self.interface.language,
            controls: self.usable(),
            snapshot: self.snapshot.as_deref(),
        };
        let request = egui::ScrollArea::vertical()
            .id_salt("focus-workspace")
            .show(ui, |ui| self.focus.show(ui, workspace))
            .inner;
        if let Some(request) = request {
            self.run_focus(ctx, request);
        }
        match self.focus.take_link() {
            Some(focus::Link::Rig(kind)) => {
                self.rig_state.open_device(kind);
                self.shell.nav.area = Area::Rig;
            }
            Some(focus::Link::AutofocusSettings) => {
                self.rig_state
                    .open_device(ferrosky_proto::DeviceKindDto::Focuser);
                self.shell.nav.area = Area::Rig;
            }
            None => {}
        }
    }

    /// Why nothing can be started now: a sequence or a flat run uses the equipment.
    fn occupied(&self) -> Option<&'static str> {
        self.snapshot.as_deref()?.occupied()
    }

    fn polar_area(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let ready = self.usable();
        self.polar.occupied = self.occupied();
        let devices = self.snapshot.as_deref().map(|snapshot| &snapshot.devices);
        let action = egui::ScrollArea::vertical()
            .id_salt("polar-alignment")
            .show(ui, |ui| self.polar.show(ui, ready, devices, language))
            .inner;
        match action {
            Some(polar::Action::Request(request)) => self.run_polar(ctx, request),
            Some(polar::Action::Focus) => self.shell.nav.area = Area::Focus,
            Some(polar::Action::Targets) => self.shell.nav.area = Area::Targets,
            None => {}
        }
    }

    fn run_flats(&self, ctx: &egui::Context, request: flats::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Flats(Box::new(request.execute(&client).await))
            });
        }
    }

    fn run_guide_log(&self, ctx: &egui::Context, request: guide_log::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::GuideLog(Box::new(request.execute(&client).await))
            });
        }
    }

    fn run_coach(&self, ctx: &egui::Context, request: coach::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Coach(Box::new(request.execute(&client).await))
            });
        }
    }

    fn run_incidents(&self, ctx: &egui::Context, request: incidents::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Incidents(Box::new(request.execute(&client).await))
            });
        }
    }

    fn run_diagnostics(&self, ctx: &egui::Context, request: diagnostics::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Diagnostics(Box::new(request.execute(&client).await))
            });
        }
    }

    fn usable(&self) -> bool {
        self.snapshot.is_some() && self.connection_error.is_none() && !self.action_pending
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        if self.capture.live_is_active() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.action_pending = true;
        self.notice = None;
        let request = self.capture.capture_request(self.target_name.clone());
        self.capture_plan = Some(CapturePlan {
            job: None,
            count: request.count,
            exposure_s: request.exposure_s,
        });
        self.shell.confirm = None;
        self.run(
            ctx,
            async move { client.capture(&request, None).await.map(|job| job.id) },
            Update::CaptureStarted,
        );
    }

    fn abort_capture(&mut self, ctx: &egui::Context) {
        self.shell.confirm = None;
        if let Some(request) = self.capture.stop_live() {
            self.run_capture(ctx, request);
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.run(
            ctx,
            async move { client.camera_abort().await.map(|_| ()) },
            Update::Action,
        );
    }

    fn run_capture(&self, ctx: &egui::Context, request: capture::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Capture(Box::new(request.execute(&client).await))
            });
        }
    }

    fn job_cancel(&mut self, ctx: &egui::Context, id: Uuid) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.action_pending = true;
        self.run(
            ctx,
            async move { client.cancel_job(id).await.map(|_| ()) },
            Update::Action,
        );
    }

    fn equipment_request(&self, ctx: &egui::Context, request: equipment::Request) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.dispatch(ctx, async move {
            Update::Equipment(Box::new(request.execute(&client).await))
        });
    }

    /// Cancel the whole running capture (all remaining frames).
    fn abort_all_frames(&mut self, ctx: &egui::Context) {
        self.shell.confirm = None;
        match self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.imaging.current_job_id)
        {
            Some(id) => self.job_cancel(ctx, id),
            None => self.abort_capture(ctx),
        }
    }

    fn solver_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let path = self
            .local
            .as_ref()
            .filter(|local| local.lease.is_some() && same_address(&local.address, &self.address))
            .and_then(|local| local.config_file.as_deref());
        if let Some(request) = self.solvers.show(ui, language, path, self.client.as_ref()) {
            self.dispatch(ctx, async move {
                Update::SolverSettings(Box::new(request.execute().await))
            });
        }
    }

    fn help_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        use shell::Action;
        let language = self.interface.language;
        title(ui, language.t("shell-help"));
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            for (id, action) in [
                ("shell-keyboard-shortcuts", Action::Help),
                ("shell-jobs", Action::ToggleJobs),
                ("shell-run-setup-again", Action::Setup),
                ("shell-create-diagnostics-bundle", Action::Diagnostics),
                (
                    "shell-check-updates",
                    Action::Settings(SettingsTab::Updates),
                ),
                ("shell-about-ferrosky", Action::About),
            ] {
                if ui
                    .add(crate::theme::components::Button::secondary(language.t(id)))
                    .clicked()
                {
                    chosen = Some(action);
                }
            }
        });
        if let Some(action) = chosen {
            self.shell_action(ctx, action);
        }
    }

    fn appearance(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let mut theme = self.theme;
        choice_row(ui, language.t("shell-colours"), |ui| {
            ui.selectable_value(&mut theme, Theme::Day, language.t("shell-day"));
            ui.selectable_value(&mut theme, Theme::Dark, language.t("shell-dark"));
            ui.selectable_value(&mut theme, Theme::Night, language.t("shell-red-night"));
        });
        if theme != self.theme {
            self.apply_interface(ctx, InterfaceChange::Theme(theme));
        }
        if self.theme == Theme::Night {
            let mut level = self.interface.night_brightness;
            let response = ui
                .horizontal(|ui| {
                    let label = ui.label(language.t("app-night-brightness"));
                    ui.add(
                        egui::Slider::new(&mut level, crate::theme::NIGHT_BRIGHTNESS_MIN..=1.0)
                            .custom_formatter(|value, _| format!("{:.0}%", value * 100.0))
                            .custom_parser(|text| {
                                text.trim_end_matches('%')
                                    .trim()
                                    .replace(',', ".")
                                    .parse::<f64>()
                                    .ok()
                                    .map(|value| value / 100.0)
                            }),
                    )
                    .labelled_by(label.id)
                    .on_hover_text(language.t("app-dims-every-red-image-viewer-lower-it-as"))
                })
                .inner;
            if response.changed() {
                crate::theme::set_night_brightness(level);
                self.interface.night_brightness = crate::theme::night_brightness();
                self.theme.apply(ctx);
            }
            if response.drag_stopped() || (response.changed() && !response.dragged()) {
                self.apply_interface(
                    ctx,
                    InterfaceChange::NightBrightness(self.interface.night_brightness),
                );
            }
        }
        self.control_size_and_motion(ctx, ui);
        let current_mode = self.mode();
        let mut mode = current_mode;
        choice_row(ui, language.t("shell-mode"), |ui| {
            ui.selectable_value(&mut mode, InterfaceMode::Simple, language.t("shell-simple"));
            ui.selectable_value(
                &mut mode,
                InterfaceMode::Advanced,
                language.t("guide-log-advanced"),
            );
        });
        if mode != current_mode {
            self.set_mode(ctx, mode);
        }
        let mut next_language = language;
        choice_row(ui, language.t("shell-language"), |ui| {
            ui.selectable_value(
                &mut next_language,
                Language::English,
                language.t("shell-language-english"),
            );
            ui.selectable_value(
                &mut next_language,
                Language::German,
                language.t("shell-language-german"),
            );
        });
        if next_language != language {
            self.apply_interface(ctx, InterfaceChange::Language(next_language));
        }
    }

    /// Control size (density) and reduce motion, beside the theme in Workstation settings.
    fn control_size_and_motion(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let mut density = self.interface.density;
        choice_row(ui, language.t("shell-control-size"), |ui| {
            ui.selectable_value(
                &mut density,
                crate::theme::Density::Auto,
                language.t("shell-automatic-large-at-night"),
            );
            ui.selectable_value(
                &mut density,
                crate::theme::Density::Comfortable,
                language.t("shell-standard"),
            );
            ui.selectable_value(
                &mut density,
                crate::theme::Density::Field,
                language.t("shell-large"),
            );
        });
        if density != self.interface.density {
            self.apply_interface(ctx, InterfaceChange::Density(density));
        }
        let mut compact = self.interface.compact_rail;
        if ui
            .checkbox(&mut compact, language.t("shell-compact-rail"))
            .changed()
        {
            self.apply_interface(ctx, InterfaceChange::CompactRail(compact));
        }
        let mut reduce_motion = self.interface.reduce_motion;
        if ui
            .checkbox(&mut reduce_motion, language.t("app-reduce-motion"))
            .changed()
        {
            self.apply_interface(ctx, InterfaceChange::ReduceMotion(reduce_motion));
        }
        let mut show_load = self.interface.show_load;
        if ui
            .checkbox(&mut show_load, language.t("shell-show-load"))
            .on_hover_text(language.t("shell-load-hint"))
            .changed()
        {
            self.apply_interface(ctx, InterfaceChange::ShowLoad(show_load));
        }
    }

    /// The capture job started by this window, if it still runs.
    fn capture_job(&self) -> Option<(&ferrosky_proto::Job, CapturePlan)> {
        let plan = self.capture_plan?;
        let snapshot = self.snapshot.as_ref()?;
        let id = plan.job.or(snapshot.imaging.current_job_id)?;
        snapshot
            .jobs
            .iter()
            .find(|job| job.id == id && !job.state.is_terminal())
            .map(|job| (job, plan))
    }

    fn frames_remaining(&self) -> Option<u32> {
        let (job, plan) = self.capture_job()?;
        Some(plan.remaining(job.progress.fraction.unwrap_or(0.0)))
    }

    fn update_action(&mut self, result: Result<(), String>) {
        self.notice = result.err();
        self.next_poll = Instant::now();
    }

    fn run_guiding(&mut self, ctx: &egui::Context, request: guiding_controls::Request) {
        if let Some(client) = self.client.clone() {
            let stop = matches!(request, guiding_controls::Request::Stop);
            let dither = matches!(request, guiding_controls::Request::Dither);
            let long = request.is_long();
            let language = self.interface.language;
            if long {
                self.guiding_pending = true;
            }
            self.run(
                ctx,
                async move { request.execute(&client).await },
                move |result| {
                    if stop {
                        Update::GuidingStop(result.map(|_| ()))
                    } else if long {
                        Update::Guiding(result.map_err(|error| {
                            if dither {
                                tr!(language, "app-dither-failed", error = error)
                            } else {
                                error
                            }
                        }))
                    } else {
                        Update::Action(result.map(|_| ()))
                    }
                },
            );
        }
    }

    fn guiding(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.usable()
            && let Some(client) = self.client.clone()
            && let Some(snapshot) = &self.snapshot
        {
            let frames = guiding_controls::is_active(snapshot.guider.state);
            if let Some(fetch) = self
                .guide_telemetry
                .due(frames, snapshot.guider.last_step_seq)
            {
                self.dispatch(ctx, async move {
                    Update::GuideTelemetry(Box::new(fetch.execute(&client).await))
                });
            }
            ctx.request_repaint_after(guiding_controls::POLL);
        }
        let status = self.snapshot.as_ref().map(|snapshot| &snapshot.guider);
        let ready =
            status.is_some_and(|status| status.state == ferrosky_proto::GuiderStateKind::Guiding);
        let job = self.snapshot.as_ref().and_then(|snapshot| {
            let id = snapshot.guider.current_job_id?;
            snapshot.jobs.iter().find(|job| job.id == id)
        });
        let context = guiding_controls::Context {
            language: self.interface.language,
            theme: self.theme,
            connected: self.snapshot.is_some() && self.connection_error.is_none(),
            pending: self.guiding_pending,
            advanced: self.advanced(),
            job,
        };
        let request = egui::ScrollArea::vertical()
            .id_salt("guiding-live")
            .show(ui, |ui| {
                guiding_controls::live(
                    ui,
                    status,
                    &context,
                    &self.guide_telemetry,
                    &mut self.guide_recalibrate,
                    |ui| {
                        if ready
                            && ui
                                .add(crate::theme::components::Button::quiet(
                                    self.interface.language.t("app-go-capture"),
                                ))
                                .clicked()
                        {
                            self.shell.nav.area = Area::Capture;
                        }
                    },
                )
            })
            .inner;
        if let Some(request) = request {
            self.run_guiding(ctx, request);
        }
    }

    fn imaging(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.capture_tabs(ctx, ui) {
            return;
        }
        self.plugins_beside_image(ctx, ui);
        let height = ui.available_height();
        // The picture fills the page. It keeps a useful height in a small window, where the page
        // then scrolls.
        egui::ScrollArea::vertical()
            .id_salt("capture-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let bottom = ui.cursor().top() + height;
                self.imaging_frames(ctx, ui, bottom);
            });
    }

    fn imaging_frames(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, bottom: f32) {
        if let Some(state) = self.snapshot.as_ref()
            && state.devices.camera.connected
            && let Some(client) = self.client.clone()
        {
            let poll = self
                .rig_devices
                .tick_camera(&state.devices, self.daemon_ready());
            let enabled = self.usable() && !state.imaging.busy;
            let change = self
                .rig_devices
                .capture_temperature(ui, self.interface.language, enabled);
            for command in poll.into_iter().chain(change) {
                let client = client.clone();
                self.dispatch(ctx, async move {
                    Update::RigDevices(Box::pin(command.execute(&client)).await)
                });
            }
        }
        let snapshot = self.snapshot.as_ref();
        let running = snapshot.and_then(|state| {
            let id = state.imaging.current_job_id;
            state.jobs.iter().find(|job| {
                !job.state.is_terminal() && (Some(job.id) == id || job.kind == "camera.capture")
            })
        });
        let progress = running.map(|job| {
            let fraction = job.progress.fraction.unwrap_or(0.0);
            let text = self
                .capture_job()
                .filter(|(capture, _)| capture.id == job.id)
                .map_or_else(
                    || {
                        let language = self.interface.language;
                        let label = job_label(&job.kind, language);
                        let percent = format!("{:.0}", fraction * 100.0);
                        match job.progress.message.as_deref() {
                            Some(stage) => tr!(
                                language,
                                "app-job-progress",
                                job = label,
                                stage = stage,
                                percent = percent
                            ),
                            None => tr!(
                                language,
                                "app-job-progress-exposing",
                                job = label,
                                percent = percent
                            ),
                        }
                    },
                    |(job, plan)| capture_text(job, plan, self.interface.language),
                );
            (fraction as f32, text)
        });
        let workspace = capture::Workspace {
            bottom,
            hide_inspector: self.interface.hide_inspector,
            theme: self.theme,
            language: self.interface.language,
            max_texture: self.max_texture,
            ready: self.usable(),
            mode: self.mode(),
            camera: if running.is_some() || snapshot.is_some_and(|s| s.imaging.busy) {
                capture::CameraState::Busy
            } else if !snapshot.is_some_and(|s| s.devices.camera.connected) {
                capture::CameraState::Disconnected
            } else if snapshot.is_some_and(|s| {
                s.jobs.iter().any(|job| {
                    !job.state.is_terminal()
                        && matches!(job.kind.as_str(), "sequence.run" | "flats.run")
                })
            }) {
                capture::CameraState::Sequence
            } else {
                capture::CameraState::Idle
            },
            progress,
            target: self.target_name.as_deref(),
        };
        match self.capture.show(ui, &workspace) {
            Some(capture::Action::Capture) => self.start_capture(ctx),
            // A job can already be busy while the driver still prepares the exposure.
            // Use the same cancellation path as the safety bar during that interval.
            Some(capture::Action::Abort) => self.abort_all_frames(ctx),
            Some(capture::Action::CheckOptics) => {
                self.settings_tab = SettingsTab::Images;
                self.shell_action(ctx, shell::Action::Open(Area::Settings));
            }
            Some(capture::Action::SolverSetup) => {
                self.settings_tab = SettingsTab::Solvers;
                self.shell_action(ctx, shell::Action::Open(Area::Settings));
            }
            Some(capture::Action::HideInspector(value)) => {
                self.apply_interface(ctx, InterfaceChange::HideInspector(value));
            }
            Some(capture::Action::ClearTarget) => self.target_name = None,
            Some(capture::Action::Run(request)) => self.run_capture(ctx, request),
            None => {}
        }
    }

    fn show_dialogs(&mut self, ctx: &egui::Context) {
        let ready = self.client.is_some() && self.connection_error.is_none();
        self.show_setup(ctx, ready);
        self.show_remote(ctx, ready);
        for request in self
            .diagnostics
            .show(ctx, self.interface.language, self.theme, ready)
        {
            self.run_diagnostics(ctx, request);
        }
    }

    fn show_sequence(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let connected = self.client.is_some() && self.connection_error.is_none();
        let advanced = self.advanced();
        let requests =
            self.sequence
                .show(ui, self.theme, connected, advanced, self.interface.language);
        if let Some(client) = &self.client {
            for request in requests {
                let client = client.clone();
                self.dispatch(ctx, async move {
                    Update::Sequence(Box::new(request.execute(&client).await))
                });
            }
        }
    }

    /// One frame of the interface. The application and headless tests both call this.
    fn show(&mut self, root: &mut egui::Ui) {
        let ctx = &root.ctx().clone();
        crate::i18n::format_numbers(ctx, self.interface.language);
        self.tick(ctx);
        self.workstation_frame(ctx, root);
        shell::set_work_area(root);
        egui::CentralPanel::default().show(root, |ui| {
            if self.launch.open {
                self.connection_screen(ctx, ui);
                return;
            }
            if matches!(
                self.shell.nav.area,
                Area::Guiding | Area::Polar | Area::Focus
            ) && let Some(action) =
                shell::area_header(ui, self.shell.nav, self.interface.language)
            {
                self.shell_action(ctx, action);
            }
            if self.shell.nav.area != Area::Settings {
                self.clock_notice(ctx, ui);
            }
            if matches!(self.shell.nav.area, Area::Sequence | Area::Capture) {
                self.group_banner(ui);
            }
            match self.shell.nav.area {
                Area::Tonight => self.tonight(ctx, ui),
                Area::Rig => self.rig(ctx, ui),
                Area::Atlas => self.atlas_panel(ctx, ui),
                Area::Targets => self.target_panel(ctx, ui),
                Area::Settings => self.settings_workspace(ctx, ui),
                Area::Sequence => self.show_sequence(ctx, ui),
                Area::Guiding => self.show_guiding_area(ctx, ui),
                Area::Polar => self.polar_area(ctx, ui),
                Area::Focus => self.focus_area(ctx, ui),
                Area::Calibration => self.show_flats(ctx, ui),
                Area::Capture => self.imaging(ctx, ui),
                Area::Plugin(key) => self.plugin_page(ctx, ui, key),
            }
        });
        self.settings_poll(ctx);
        self.host_load_poll(ctx);
        self.instances_poll(ctx);
        self.plugin_poll(ctx);
        if self.shell.nav.area != Area::Rig {
            self.rig_release_jog(ctx);
        }
        if self.client.is_some() {
            for request in self
                .polar
                .pending_requests(self.shell.nav.area == Area::Polar)
            {
                self.run_polar(ctx, request);
            }
            if let Some(snapshot) = self.snapshot.as_deref() {
                let focus_visible = self.shell.nav.area == Area::Focus;
                for request in self.focus.tick(snapshot, focus_visible) {
                    self.run_focus(ctx, request);
                }
            }
        }
        if self.shell.nav.area != Area::Guiding || self.shell.nav.guiding != GuidingTab::Live {
            self.guide_recalibrate = None;
        }
        self.workstation_overlays(ctx);
    }

    fn show_guiding_area(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        match self.shell.nav.guiding {
            GuidingTab::Live => self.guiding(ctx, ui),
            GuidingTab::Log => {
                let ready = self.client.is_some() && self.connection_error.is_none();
                if ready && let Some(request) = self.guide_log.initial_request() {
                    self.run_guide_log(ctx, request);
                }
                if let Some(request) =
                    self.guide_log
                        .show(ui, self.theme, ready, self.interface.language)
                {
                    self.run_guide_log(ctx, request);
                }
            }
            GuidingTab::Coach => {
                let ready = self.client.is_some() && self.connection_error.is_none();
                let mut requests = Vec::new();
                if ready {
                    requests.extend(self.coach.due_requests());
                }
                self.coach.occupied = self.occupied();
                requests.extend(
                    self.coach
                        .show(ui, self.theme, ready, self.interface.language),
                );
                for request in requests {
                    self.run_coach(ctx, request);
                }
                ctx.request_repaint_after(Duration::from_secs(1));
            }
            GuidingTab::Incidents => {
                let ready = self.client.is_some() && self.connection_error.is_none();
                let mut requests = Vec::new();
                if ready {
                    requests.extend(self.incidents.due_requests());
                }
                requests.extend(self.incidents.show(
                    ui,
                    self.theme,
                    ready,
                    self.interface.language,
                ));
                for request in requests {
                    self.run_incidents(ctx, request);
                }
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
    }

    fn show_flats(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let connected = self.client.is_some() && self.connection_error.is_none();
        let advanced = self.advanced();
        self.flats.occupied = self.occupied();
        let devices = self.snapshot.as_ref().map(|snapshot| &snapshot.devices);
        let theme = self.theme;
        let mut requests = egui::ScrollArea::vertical()
            .id_salt("flat-wizard")
            .show(ui, |ui| {
                self.flats
                    .show(ui, theme, language, advanced, connected, devices)
            })
            .inner;
        if connected {
            requests.extend(self.flats.due_requests());
        }
        for request in requests {
            self.run_flats(ctx, request);
        }
    }

    fn show_setup(&mut self, ctx: &egui::Context, ready: bool) {
        if let Some(client) = self.client.clone()
            && self.setup.wants_site(ready)
        {
            self.dispatch(ctx, async move {
                Update::SetupSite(setup::Site::load(&client).await)
            });
        }
        if let Some(request) = self.setup.show(
            ctx,
            self.interface.language,
            self.equipment.profile_choices(),
            ready,
            self.link != Link::Remote,
        ) {
            let client = self.client.clone();
            self.dispatch(
                ctx,
                async move { Update::Setup(request.execute(client).await) },
            );
        }
    }

    fn show_remote(&mut self, ctx: &egui::Context, ready: bool) {
        for request in self.remote.show(ctx, self.interface.language, ready) {
            let client = self.client.clone();
            self.dispatch(ctx, async move {
                Update::Remote(Box::new(request.execute(client.as_ref()).await))
            });
        }
    }
}

impl App {
    fn close_dialog(&mut self, ctx: &egui::Context) {
        use crate::theme::components::{Button, Dialog, DialogSize, dialog_actions};
        if self.exit_approved {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_exit = true;
        }
        if !self.confirm_exit {
            return;
        }
        let language = self.interface.language;
        let leased = self
            .local
            .as_ref()
            .is_some_and(|local| local.lease.is_some());
        let dialog = Dialog::new(
            "confirm-exit",
            DialogSize::Small,
            language.t("app-exit-question"),
        )
        .show(ctx, |ui, first_frame| {
            ui.label(language.t(if leased {
                "app-exit-local"
            } else {
                "app-exit-independent"
            }));
            dialog_actions(
                ui,
                Button::danger(language.t("app-exit-close")),
                Button::secondary(language.t("app-exit-stay")),
                first_frame,
            )
        });
        if dialog.inner.commit.clicked() {
            self.exit_approved = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if dialog.close_requested || dialog.inner.safe.clicked() {
            self.confirm_exit = false;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        if let Some(bench) = &mut self.browse_bench {
            self.shell.nav.area = shell::Area::Capture;
            if bench.frame(ctx, frame.info().cpu_usage, &mut self.capture) {
                self.browse_bench = None;
            }
        }
        crate::i18n::set_error_language(self.interface.language);
        crate::theme::components::track_focus_modality(ctx);
        self.show(ui);
        self.close_dialog(ctx);
        crate::theme::components::paint_native_focus(ctx);
    }
}

/// One line of choices behind a label, all labels as wide as the widest input column.
fn choice_row(ui: &mut egui::Ui, label: &str, choices: impl FnOnce(&mut egui::Ui)) {
    let size = crate::theme::tokens(ui.ctx()).size;
    ui.horizontal_wrapped(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(size.field_width[0], size.control_height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(size.field_width[0]);
                ui.label(label);
            },
        );
        choices(ui);
    });
}

fn title(ui: &mut egui::Ui, text: &str) {
    crate::theme::title(ui, text);
}

fn same_address(left: &str, right: &str) -> bool {
    reqwest::Url::parse(left.trim())
        .is_ok_and(|left| reqwest::Url::parse(right.trim()).is_ok_and(|right| left == right))
}

/// "Frame 2 of 3, 5 s left" for a capture started from this window.
fn capture_text(job: &ferrosky_proto::Job, plan: CapturePlan, language: Language) -> String {
    let (frame, left) = plan.position(job.progress.fraction.unwrap_or(0.0));
    // The message selects "downloading" or "saving"; any other stage shows no suffix.
    let stage = job.progress.message.as_deref().unwrap_or("exposing");
    tr!(
        language,
        "app-capture-progress",
        frame = frame,
        count = plan.count.max(1),
        left = duration_text(left),
        stage = stage
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::{BuildCtx, RunCtx};
    use ferrosky_app::instance::DEFAULT_INSTANCE;
    use ferrosky_proto::{Coordinates, DeviceKindDto, EpochDto, JobState, SlewRequest};
    use ferrosky_testkit::daemon::{self, SpawnOptions};

    #[test]
    fn manual_coordinates_parse_hours_and_degrees() {
        use crate::targets::{parse_dec, parse_ra};

        let ra = parse_ra("05 35 17.3").unwrap();
        assert!((ra - 83.822_083).abs() < 1e-5, "{ra}");
        assert!((parse_ra("5h35m17.3s").unwrap() - ra).abs() < 1e-9);
        assert!((parse_ra("5.5").unwrap() - 82.5).abs() < 1e-9);
        assert!(parse_ra("24").is_none());
        assert!(parse_ra("-1").is_none());
        assert!(parse_ra("05 61").is_none());
        let dec = parse_dec("-05 23 28").unwrap();
        assert!((dec + 5.391_111).abs() < 1e-5, "{dec}");
        assert!((parse_dec("+41\u{b0}16'09\"").unwrap() - 41.269_166).abs() < 1e-5);
        assert!(parse_dec("91").is_none());
        assert!(parse_dec("abc").is_none());
        assert!(parse_dec("").is_none());
    }

    #[test]
    fn capture_plan_reports_frame_and_time_left() {
        let plan = CapturePlan {
            job: None,
            count: 3,
            exposure_s: 10.0,
        };
        assert_eq!(plan.position(0.0), (1, 30.0));
        assert_eq!(plan.remaining(0.0), 3);
        let (frame, left) = plan.position(0.5);
        assert_eq!(frame, 2);
        assert!((left - 15.0).abs() < 1e-9);
        assert_eq!(plan.remaining(0.9), 1);
        assert_eq!(plan.position(1.0).0, 3);
        assert_eq!(job_label("camera.capture", Language::English), "Capturing");
        assert_eq!(job_label("x.y", Language::English), "Job x.y");
        assert_eq!(duration_text(75.0), "1 min 15 s");
    }

    /// Run UI frames until `done` holds, failing after `limit`.
    pub(super) fn pump(
        app: &mut App,
        ctx: &egui::Context,
        what: &str,
        done: impl Fn(&App) -> bool,
    ) {
        pump_for(app, ctx, what, Duration::from_secs(30), done);
    }

    pub(super) fn pump_for(
        app: &mut App,
        ctx: &egui::Context,
        what: &str,
        limit: Duration,
        done: impl Fn(&App) -> bool,
    ) {
        let started = Instant::now();
        while !done(app) {
            assert!(
                started.elapsed() < limit,
                "timed out waiting for {what}; notice {:?}, error {:?}",
                app.notice,
                app.connection_error
            );
            let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
                app.show(&mut crate::test_window::root(ctx));
            });
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Drives the application state layer and the egui frames without a window against a
    /// real simulator daemon: connect, capture, view, search, favourite, night mode.
    #[test]
    fn headless_workflow_against_simulator_daemon() {
        let (daemon, mut app, ctx, profile, _temp) = workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_workstation(&mut app, &ctx, profile);
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn capture_history_solver_and_live_view_against_simulator() {
        let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_capture_workspace(&mut app, &ctx);
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn run_capture_workspace(app: &mut App, ctx: &egui::Context) {
        let rpc = app.client.clone().unwrap();
        app.runtime.block_on(async {
            let wait = Duration::from_secs(10);
            rpc.connect_and_wait(DeviceKindDto::FilterWheel, Some("sim:filter-wheel"), wait)
                .await
                .unwrap();
            rpc.connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), wait)
                .await
                .unwrap();
        });
        app.shell.nav.area = Area::Capture;
        app.capture.exposure = 0.2;
        pump(app, ctx, "capture options", |app| {
            app.capture.test_options_ready()
        });
        let filter = app.capture.test_configure().unwrap();
        let first = capture_fixture_exposure(app, ctx, &rpc);
        let second = capture_fixture_exposure(app, ctx, &rpc);
        pump(app, ctx, "latest still and earlier thumbnail", |app| {
            app.capture
                .image
                .as_ref()
                .is_some_and(|image| image.image.summary.id == second)
                && app.capture.test_history_ready(first)
        });
        let summary = &app.capture.image.as_ref().unwrap().image.summary;
        assert_eq!(summary.filter.as_deref(), Some(filter.as_str()));
        assert_eq!(summary.binning, 2);
        assert_eq!(summary.offset, Some(12));
        app.capture.test_reopen(first);
        pump(app, ctx, "older exposure in viewer", |app| {
            app.capture
                .image
                .as_ref()
                .is_some_and(|image| image.image.summary.id == first)
        });
        let third = capture_fixture_exposure(app, ctx, &rpc);
        pump(
            app,
            ctx,
            "new exposure arrives while viewing older frame",
            |app| {
                app.snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.imaging.last_image_id == Some(third))
                    && app.capture.test_history_ready(third)
            },
        );
        assert_eq!(app.capture.image.as_ref().unwrap().image.summary.id, first);
        let solve = app.capture.test_solve_latest();
        app.run_capture(ctx, solve);
        pump(app, ctx, "latest frame plate solution", |app| {
            app.capture.test_solution().is_some()
        });
        let solution = app.capture.test_solution().unwrap().as_ref().unwrap();
        assert_eq!(solution.solver, ferrosky_proto::PlateSolver::Simulator);
        assert_eq!(solution.image_id, Some(third));

        let start = app.capture.start_live();
        app.run_capture(ctx, start);
        pump(app, ctx, "live JPEG in viewer", |app| {
            app.capture.test_live_view().is_some()
        });
        let live = app.capture.test_live_view().unwrap();
        let stop = app.capture.stop_live().unwrap();
        app.run_capture(ctx, stop);
        pump(app, ctx, "live view has stopped", |app| {
            !app.capture.live_is_active()
        });
        assert_eq!(
            app.runtime.block_on(rpc.job(live)).unwrap().state,
            JobState::Cancelled
        );
        let state = app.runtime.block_on(rpc.imaging_state()).unwrap();
        assert_eq!(state.last_image_id, Some(third));
        assert_eq!(app.capture.image.as_ref().unwrap().image.summary.id, first);
    }

    fn capture_fixture_exposure(app: &mut App, ctx: &egui::Context, rpc: &Client) -> Uuid {
        app.start_capture(ctx);
        pump(app, ctx, "capture accepted", |app| {
            app.capture_plan.is_some_and(|plan| plan.job.is_some())
        });
        let job = app.capture_plan.unwrap().job.unwrap();
        let complete = app
            .runtime
            .block_on(rpc.wait_job(job, Duration::from_secs(10)))
            .unwrap();
        let result: ferrosky_proto::CaptureResult = ferrosky_client::job_result(&complete).unwrap();
        result.image_id.unwrap()
    }

    fn run_workstation(app: &mut App, ctx: &egui::Context, profile: Uuid) {
        let rpc = app.client.clone().unwrap();
        frame_and_guide(app, ctx, &rpc, profile);
        assert_eq!(app.mode(), InterfaceMode::Simple);
        app.shell.nav.area = Area::Capture;
        app.capture.exposure = 0.7;
        app.capture.count = 5;
        app.start_capture(ctx);
        pump(app, ctx, "capture job started", |a| {
            a.snapshot
                .as_ref()
                .is_some_and(|s| s.imaging.current_job_id.is_some())
        });
        let capture = app
            .snapshot
            .as_ref()
            .unwrap()
            .imaging
            .current_job_id
            .unwrap();
        app.interface.apply(InterfaceChange::ProfileMode(
            profile,
            InterfaceMode::Advanced,
        ));
        assert!(app.advanced());
        app.interface
            .apply(InterfaceChange::ProfileMode(profile, InterfaceMode::Simple));
        assert!(!app.advanced());
        pump(app, ctx, "captured image in viewer", |a| {
            a.capture.image.is_some()
        });
        let result = app
            .runtime
            .block_on(rpc.wait_job(capture, Duration::from_secs(30)))
            .unwrap();
        let result: ferrosky_proto::CaptureResult = ferrosky_client::job_result(&result).unwrap();
        assert_eq!(result.image_ids.unwrap().len(), 5);
        let image = app.capture.image.clone().unwrap();
        assert_eq!(
            image.pixels.data.len(),
            image.pixels.width as usize * image.pixels.height as usize
        );
        assert_eq!(
            image.histogram.iter().map(|&c| u64::from(c)).sum::<u64>(),
            image.pixels.data.len() as u64
        );
        assert!(app.capture.stretch.white > app.capture.stretch.black);

        sequence_prompt_during_capture(app, ctx, &rpc);

        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            app.theme = theme;
            theme.apply(ctx);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..egui::RawInput::default()
            };
            let frame = ctx.run_ctx(input, |ctx| app.show(&mut crate::test_window::root(ctx)));
            assert!(
                frame
                    .shapes
                    .iter()
                    .any(|shape| matches!(shape.shape, egui::Shape::Text(_)))
            );
        }
        assert_eq!(app.shell.toasts.last_error(), None);
    }

    fn sequence_prompt_during_capture(app: &mut App, ctx: &egui::Context, rpc: &Client) {
        use ferrosky_sequencer::{Node, SequenceDoc};

        let message = "Continue the simulator sequence?";
        let mut item = Node::new("utility.messageBox");
        item.params
            .insert("text".into(), serde_json::json!(message));
        let mut root = Node::new("container.sequential");
        root.items.push(item);
        let job = app.runtime.block_on(async {
            rpc.sequencer_load(&SequenceDoc::new(root), None)
                .await
                .unwrap();
            rpc.sequencer_start(false, None).await.unwrap()
        });
        assert_eq!(app.shell.nav.area, Area::Capture);
        pump(app, ctx, "sequence prompt on Capture", |app| {
            app.prompts.current(None).is_some()
        });
        let prompt = app.prompts.current(None).unwrap();
        assert_eq!(prompt.message, message);
        let id = prompt.id;
        let frame = ctx.run_ctx(egui::RawInput::default(), |ctx| {
            app.show(&mut crate::test_window::root(ctx));
        });
        assert!(frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == message)
        }));
        let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
            app.run_prompt(ctx, prompts::Request::Answer { id, option: 0 });
        });
        let finished = app
            .runtime
            .block_on(rpc.wait_job(job.id, Duration::from_secs(10)))
            .unwrap();
        assert_eq!(finished.state, JobState::Succeeded);
        pump(app, ctx, "prompt closed", |app| {
            app.prompts.current(None).is_none()
        });
    }

    /// Writes the workstation acceptance screenshots to the directory set by the caller.
    #[test]
    #[ignore = "requires a GPU adapter and FERROSKY_SHELL_SCREENSHOTS"]
    fn workstation_screenshots() {
        use egui_kittest::{Harness, kittest::Queryable};

        let output =
            std::path::PathBuf::from(std::env::var_os("FERROSKY_SHELL_SCREENSHOTS").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let mut harness = Harness::builder().build_ctx_state(
            |ctx, app: &mut Option<App>| {
                if let Some(app) = app {
                    app.show(&mut crate::test_window::root(ctx));
                } else {
                    *app = Some(App::build(
                        ctx,
                        tokio::runtime::Runtime::new().unwrap(),
                        8192,
                    ));
                    ctx.request_repaint();
                }
            },
            None,
        );
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            theme.apply(&harness.ctx);
            harness.state_mut().as_mut().unwrap().theme = theme;
            for (width, height) in [(1280_u16, 720_u16), (810, 550)] {
                harness.set_size(egui::vec2(f32::from(width), f32::from(height)));
                for area in shell::Area::PHASES
                    .into_iter()
                    .chain([shell::Area::Settings])
                {
                    let app = harness.state_mut().as_mut().unwrap();
                    app.shell.nav.area = area;
                    harness.run();
                    let _ = harness.get_by_label("Stop everything");
                    let path = output.join(format!("{theme:?}-{width}x{height}-{area:?}.png"));
                    harness.render().unwrap().save(path).unwrap();
                }
            }
        }
    }

    /// Writes pictures of settings pages that need a daemon to the directory set by the caller.
    #[test]
    #[ignore = "requires a GPU adapter and FERROSKY_SHELL_SCREENSHOTS"]
    fn settings_screenshots() {
        use crate::test_window::BuildCtxOnly as _;
        use crate::ui_preferences::{Change, Language};
        use egui_kittest::{Harness, kittest::Queryable};

        let output =
            std::path::PathBuf::from(std::env::var_os("FERROSKY_SHELL_SCREENSHOTS").unwrap());
        std::fs::create_dir_all(&output).unwrap();
        let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
        pump(&mut app, &ctx, "features", |app| app.features.plugins());
        // Only the page may offer it: the simulator daemon keeps refusing.
        let client = app.client.clone().unwrap();
        let mut caps = app.runtime.block_on(client.system_capabilities()).unwrap();
        caps.host_power = true;
        app.features.set(caps);
        pump(&mut app, &ctx, "plugins", |app| {
            app.plugin_panels.read_once()
        });
        let panels = [("Recording", 1), ("Preview", 2)].map(|(title, n)| {
            serde_json::json!({"id": format!("p{n}"), "title": title, "placement": "toolsPage", "items": [
                {"type": "text", "text": "Choose the camera and the length of the recording."},
                {"type": "button", "label": "Start", "route": "/start"}]})
        });
        let name = "Planetenaufnahme mit langem Namen";
        let described = crate::plugins::Described::new("planets", name, panels.to_vec());
        app.plugin_panels.loaded(Ok(vec![described]));
        let plugin = app.plugin_panels.pages()[0].0;
        for (theme, language, size) in [
            (Theme::Day, Language::English, [1900.0, 900.0]),
            (Theme::Dark, Language::German, [810.0, 550.0]),
            (Theme::Night, Language::German, [810.0, 550.0]),
        ] {
            app.apply_interface(&ctx, Change::Theme(theme));
            app.apply_interface(&ctx, Change::Language(language));
            for page in [
                Some(SettingsTab::Images),
                Some(SettingsTab::Plugins),
                Some(SettingsTab::Power),
                None,
            ] {
                // Without a settings page: the own page of a plugin.
                let tab = page.unwrap_or_default();
                app.settings_tab = tab;
                app.shell.nav.area = page.map_or(Area::Plugin(plugin), |_| Area::Settings);
                let mut first = true;
                let mut h = Harness::builder()
                    .with_size(egui::Vec2::from(size))
                    .build_ctx(|ctx| {
                        if std::mem::take(&mut first) {
                            app.theme.apply(ctx);
                            ctx.request_repaint();
                        } else {
                            app.show(&mut crate::test_window::root(ctx));
                        }
                    });
                for _ in 0..40 {
                    h.step();
                    std::thread::sleep(Duration::from_millis(25));
                }
                let what = page.map_or("Plugin".to_owned(), |tab| format!("{tab:?}"));
                let name = format!("{theme:?}-{}-{what}", size[0]);
                h.render()
                    .unwrap()
                    .save(output.join(format!("{name}.png")))
                    .unwrap();
                if page == Some(SettingsTab::Power) {
                    h.get_by_label(language.t("platform-power-off")).click();
                    h.run_steps(6);
                    h.render()
                        .unwrap()
                        .save(output.join(format!("{name}-ask.png")))
                        .unwrap();
                }
            }
        }
        runtime_shutdown(daemon, app);
    }

    /// Installs Lucky Imaging from the public catalogue, as a user does.
    #[test]
    #[ignore = "needs the internet and the public plugin catalogue"]
    fn a_plugin_of_the_public_catalogue_is_installed() {
        use super::visual_slice4::pump_render;
        use crate::test_window::BuildCtx as _;
        use crate::ui_preferences::Language;
        use egui_kittest::{Harness, kittest::Queryable};

        let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
        pump(&mut app, &ctx, "features", |app| app.features.plugins());
        app.apply_interface(
            &ctx,
            crate::ui_preferences::Change::Language(Language::English),
        );
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::Plugins;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut first = true;
            let mut h = Harness::builder()
                .with_size(egui::vec2(1280., 900.))
                .build_ctx_state(
                    move |ctx, app| {
                        if std::mem::take(&mut first) {
                            app.theme.apply(ctx);
                            ctx.request_repaint();
                        } else {
                            app.show(&mut crate::test_window::root(ctx));
                        }
                    },
                    &mut app,
                );
            let t = |id| Language::English.t(id);
            pump_render(&mut h, "plugin page", |h| {
                h.query_by_label(t("plugins-refresh")).is_some()
            });
            h.get_by_label(t("plugins-refresh")).click();
            pump_render(&mut h, "catalogue", |h| {
                h.query_by_label_contains("Install version").is_some()
            });
            h.get_by_label_contains("Install version").click();
            pump_render(&mut h, "question about the permissions", |h| {
                h.query_by_role_and_label(egui::accesskit::Role::Button, "Install")
                    .is_some()
            });
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Install")
                .click();
            pump_render(&mut h, "running plugin", |h| {
                h.query_by_label_contains(t("plugins-state-running"))
                    .is_some()
            });
            pump_render(&mut h, "entry in the rail", |h| {
                h.query_by_role_and_label(egui::accesskit::Role::Button, "Lucky imaging")
                    .is_some()
            });
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Lucky imaging")
                .click();
            pump_render(&mut h, "page of the plugin", |h| {
                h.query_all_by_label_contains("Start preview")
                    .next()
                    .is_some()
            });
            if let Some(output) = std::env::var_os("FERROSKY_SHELL_SCREENSHOTS") {
                let path = std::path::PathBuf::from(output).join("plugin-installed.png");
                h.render().unwrap().save(path).unwrap();
            }
            let rpc = h.state().client.clone().unwrap();
            let plugins = h.state().runtime.block_on(rpc.list_plugins()).unwrap();
            assert_eq!(plugins.items.len(), 1);
            assert_eq!(plugins.items[0].id, "lucky-imaging");
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    /// The flat wizard against a simulator daemon: a two-filter panel run started from the
    /// panel, followed live, finished with every frame, and trained exposures listed.
    #[test]
    fn shutterless_sky_flat_waits_for_a_real_cover_answer() {
        use super::visual_slice4::pump_render;
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };
        let (daemon, mut app, _ctx, _profile, _temp) = workstation_with_sky(
            "mechanicalShutter=false\n[sim.sky]\nskyEPerArcsec2S=26000.0\nstarDensityPerSqDeg=0.0\n",
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app.shell.nav.area = Area::Calibration;
            app.theme = Theme::Night;
            app.interface.language = crate::ui_preferences::Language::German;
            let mut first = true;
            let mut h = Harness::builder()
                .with_size(egui::vec2(810., 550.))
                .build_ctx_state(
                    move |ctx, app| {
                        if std::mem::take(&mut first) {
                            app.theme.apply(ctx);
                            ctx.request_repaint();
                        } else {
                            app.show(&mut crate::test_window::root(ctx));
                        }
                    },
                    &mut app,
                );
            h.run_steps(5);
            h.state_mut().flats.sky_with_dark();
            h.run_steps(5);
            assert!(
                h.get_by_label("Flats starten")
                    .accesskit_node()
                    .is_disabled()
            );
            let app = h.state();
            app.runtime
                .block_on(app.client.as_ref().unwrap().connect_and_wait(
                    DeviceKindDto::SafetyMonitor,
                    Some("sim:safety-monitor"),
                    Duration::from_secs(20),
                ))
                .unwrap();
            pump_render(&mut h, "sky flat ready", |h| {
                h.query_by_label("Flats starten")
                    .is_some_and(|b| !b.accesskit_node().is_disabled())
            });
            h.run_steps(10);
            let start = h.get_by_label("Flats starten");
            assert!(start.rect().bottom() <= h.ctx.content_rect().bottom());
            start.click();
            pump_render(&mut h, "cover prompt", |h| {
                h.query_by_label("Teleskop abdecken").is_some()
            });
            h.run_steps(12);
            assert!(h.state().flats.visible_prompt().is_some());
            let answer = h.get_by_role_and_label(egui::accesskit::Role::Button, "Fertig");
            assert!(answer.is_focused());
            let bottom = h.ctx.content_rect().bottom();
            assert!(
                answer.rect().bottom() <= bottom,
                "cover answer {:?} below {bottom}",
                answer.rect()
            );
            h.key_press(egui::Key::Enter);
            pump_render(&mut h, "sky and dark saved", |h| {
                h.state().flats.finished_frames() == Some((2, 2))
            });
            assert!(h.state().flats.visible_prompt().is_none());
            for kind in [DeviceKindDto::Camera, DeviceKindDto::SafetyMonitor] {
                let ctx = h.ctx.clone();
                h.state_mut()
                    .equipment_request(&ctx, equipment::Request::Disconnect(kind));
                pump_render(&mut h, "flat equipment disconnected", |h| {
                    let devices = &h.state().snapshot.as_ref().unwrap().devices;
                    if kind == DeviceKindDto::Camera {
                        !devices.camera.connected
                    } else {
                        !devices.safety_monitor.connected
                    }
                });
            }
            assert_eq!(h.state().shell.toasts.last_error(), None);
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn flat_wizard_runs_against_simulator_daemon() {
        let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_flat_wizard(&mut app, &ctx);
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn run_flat_wizard(app: &mut App, ctx: &egui::Context) {
        let rpc = app.client.clone().unwrap();
        app.runtime.block_on(async {
            let wait = Duration::from_secs(20);
            for (kind, id) in [
                (DeviceKindDto::FilterWheel, "sim:filter-wheel"),
                (DeviceKindDto::FlatDevice, "sim:flat-device"),
            ] {
                rpc.connect_and_wait(kind, Some(id), wait).await.unwrap();
            }
        });
        app.shell.nav.area = Area::Calibration;
        app.flats.invalidate();
        pump(app, ctx, "filters loaded", |a| a.flats.filter_count() >= 2);
        let job = app.flats.start_first_filters(2, 2);
        for request in job {
            app.run_flats(ctx, request);
        }
        pump_for(
            app,
            ctx,
            "flat run finished",
            Duration::from_secs(120),
            |a| {
                a.flats
                    .finished_frames()
                    .is_some_and(|(done, total)| done == total && total == 6)
            },
        );
        pump(app, ctx, "trained exposures listed", |a| {
            a.flats.trained_count() >= 2
        });
        assert_eq!(app.shell.toasts.last_error(), None);
    }

    pub(super) fn workstation_fixture()
    -> (daemon::Daemon, App, egui::Context, Uuid, tempfile::TempDir) {
        workstation_with_sky("")
    }

    pub(super) fn workstation_with_sky(
        // Appended directly after the test kit camera dimensions.
        sky: &str,
    ) -> (daemon::Daemon, App, egui::Context, Uuid, tempfile::TempDir) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let claims = serde_json::json!(temp.path().join("claims"));
        let options = SpawnOptions {
            port: Some(0),
            deployment: Some(format!(
                "{sky}\n[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[platesolve]\nsimulator=true\n[paths]\nclaim_runtime_dir={claims}\n"
            )),
            ..SpawnOptions::default()
        };
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, runtime, 8192);
        // Drop the child before its runtime on setup failure. On Windows the
        // stdout reader can otherwise keep runtime shutdown waiting for EOF.
        let daemon = app
            .runtime
            .block_on(async {
                daemon::spawn(daemon::binary().await?, temp.path(), "guitest", options).await
            })
            .unwrap();
        app.address = daemon
            .base_url()
            .to_string()
            .trim_end_matches('/')
            .to_owned();
        app.token.clone_from(&daemon.admin_token);
        app.reconnect(&ctx);
        app.shell.nav.area = Area::Rig;

        pump(&mut app, &ctx, "first snapshot", |a| a.snapshot.is_some());
        app.equipment_request(
            &ctx,
            equipment::Request::Connect(ferrosky_proto::DeviceKindDto::Camera, "sim:camera".into()),
        );
        pump(&mut app, &ctx, "camera connected", |a| {
            a.snapshot
                .as_ref()
                .is_some_and(|s| s.devices.camera.connected)
        });
        pump(&mut app, &ctx, "equipment profile loaded", |a| {
            a.equipment.active_profile_id().is_some()
        });
        let profile = app.equipment.active_profile_id().unwrap();
        (daemon, app, ctx, profile, temp)
    }

    pub(super) fn frame_and_guide(app: &mut App, ctx: &egui::Context, rpc: &Client, profile: Uuid) {
        app.runtime.block_on(async {
            let wait = Duration::from_secs(20);
            rpc.connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), wait)
                .await
                .unwrap();
            let point = Coordinates {
                ra_deg: 90.0,
                dec_deg: 20.0,
                epoch: EpochDto::J2000,
            };
            let slew = rpc
                .mount_slew(&SlewRequest {
                    target: Some(point),
                    alt_az: None,
                    guard: None,
                })
                .await
                .unwrap();
            let slew = rpc.wait_job(slew.id, wait).await.unwrap();
            assert_eq!(slew.state, JobState::Succeeded, "{:?}", slew.error);
            rpc.patch_profile_settings(
                profile,
                &serde_json::json!({
                    "guiding": {"source": "simulator", "dither": {"everyNExposures": 0}}
                }),
            )
            .await
            .unwrap();
        });
        app.shell.nav.area = Area::Guiding;
        app.run_guiding(ctx, guiding_controls::Request::Connect);
        pump(app, ctx, "guide backend connected", |a| {
            a.snapshot
                .as_ref()
                .is_some_and(|s| s.guider.connected && !a.guiding_pending)
        });
        app.run_guiding(
            ctx,
            guiding_controls::Request::Start {
                force_calibration: true,
            },
        );
        // Starting guiding must not block the rest of the workstation.
        assert!(app.usable() || app.snapshot.is_none());
        pump_for(app, ctx, "guiding started", Duration::from_secs(190), |a| {
            a.snapshot.as_ref().is_some_and(|s| {
                s.guider.state == ferrosky_proto::GuiderStateKind::Guiding && !a.guiding_pending
            })
        });
        pump(app, ctx, "live guide steps received", |a| {
            a.guide_telemetry.sample_count() >= 2
        });
    }

    fn idle_app() -> (App, egui::Context, tempfile::TempDir) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, runtime, 8192);
        // Should a local start slip through, it stays inside this directory.
        app.setup_preferences.data_dir = Some(temp.path().to_owned());
        (app, ctx, temp)
    }

    #[test]
    fn finished_guiding_job_warns_only_when_settling_failed() {
        use crate::ui_preferences::Language;
        use egui_kittest::{Harness, kittest::Queryable};
        let (mut app, _ctx, _temp) = idle_app();
        app.interface.language = Language::German;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810., 550.))
            .build_ctx_state(
                |ctx, app| app.shell.toasts.show(ctx, app.interface.language, 120.),
                &mut app,
            );
        for success in [true, false] {
            h.state_mut().guiding_pending = true;
            h.state_mut().apply_action(Update::Guiding(Ok(Some(
                ferrosky_proto::SettleResultDto {
                    success,
                    error: None,
                    total_frames: 12,
                    dropped_frames: 2,
                    duration_s: 40.,
                },
            ))));
            h.run_steps(5);
            assert!(!h.state().guiding_pending);
            assert_eq!(h.state().shell.toasts.last_error(), None);
            assert_eq!(
                h.query_by_label_contains("Guiding nicht stabil").is_some(),
                !success
            );
        }
        let message = h.get_by_label_contains("2/12");
        assert!(message.rect().bottom() <= 430.);
        h.get_by_label("Schließen").click();
        h.run_steps(4);
        assert!(h.query_by_label_contains("Guiding nicht stabil").is_none());
    }

    #[test]
    fn mode_can_change_before_a_profile_is_loaded() {
        let (mut app, ctx, _temp) = idle_app();
        app.set_mode(&ctx, InterfaceMode::Advanced);
        assert!(app.advanced());
        app.set_mode(&ctx, InterfaceMode::Simple);
        assert!(!app.advanced());
    }

    fn frames(app: &mut App, ctx: &egui::Context, duration: Duration) {
        let started = Instant::now();
        while started.elapsed() < duration {
            let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
                app.show(&mut crate::test_window::root(ctx));
            });
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn nothing_local(app: &App, root: &std::path::Path) {
        assert!(app.local_job.is_none(), "no local rendezvous runs");
        assert!(app.local.is_none(), "no local lease is held");
        assert!(
            !root.join("default").exists(),
            "no local instance files were created"
        );
    }

    /// The connection screen and a remote start never start or lease a local daemon, even
    /// while the remote address is unreachable and the window offers a retry.
    #[test]
    fn screen_and_remote_start_spawn_nothing_locally() {
        let (mut app, ctx, temp) = idle_app();
        app.start(&ctx, &Start::Screen, String::new(), false);
        frames(&mut app, &ctx, Duration::from_millis(300));
        assert!(app.launch.open);
        assert!(app.client.is_none());
        nothing_local(&app, temp.path());

        // Port 9 (discard) is closed on the loopback interface.
        app.start(
            &ctx,
            &Start::Remote("http://127.0.0.1:9".into()),
            String::new(),
            false,
        );
        assert_eq!(app.link, Link::Remote);
        assert!(!app.launch.open);
        pump(&mut app, &ctx, "offline remote", |a| {
            a.connection_error.is_some()
        });
        app.local_retry_at = Instant::now();
        app.recover_local(&ctx);
        app.start_local(&ctx);
        frames(&mut app, &ctx, Duration::from_millis(500));
        nothing_local(&app, temp.path());
        let runtime = app.runtime;
        drop(runtime);
    }

    /// Switching from the bundled local daemon to a remote one releases this window's lease,
    /// so the idle desktop daemon stops.
    #[test]
    fn switching_to_remote_releases_the_local_lease() {
        let (mut app, ctx, temp) = idle_app();
        let root = temp.path().to_owned();
        let rig = root.join(DEFAULT_INSTANCE);
        std::fs::create_dir(&rig).unwrap();
        let claims = serde_json::json!(root.join("claims"));
        std::fs::write(
            rig.join("ferroskyd.toml"),
            format!(
                "[ascom]
enabled=false
[alpaca]
discover=false
[paths]
claim_runtime_dir={claims}
"
            ),
        )
        .unwrap();
        let local = app
            .runtime
            .block_on(async {
                let binary = daemon::binary().await.unwrap().to_owned();
                crate::desktop::connect_with(Some(root.clone()), false, Some(binary)).await
            })
            .unwrap();
        assert!(local.lease.is_some());
        app.link = Link::Local;
        app.address.clone_from(&local.address);
        app.local = Some(local);
        app.reconnect(&ctx);
        pump(&mut app, &ctx, "local snapshot", |a| a.snapshot.is_some());

        app.start(
            &ctx,
            &Start::Remote("http://127.0.0.1:9".into()),
            String::new(),
            false,
        );
        assert!(app.local.is_none(), "the lease is released");
        let endpoint = rig.join(".desktop/desktop-endpoint.json");
        let started = Instant::now();
        while endpoint.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "the idle desktop daemon stops once no window leases it"
            );
            frames(&mut app, &ctx, Duration::from_millis(100));
        }
        assert!(app.local_job.is_none());
    }

    /// A second instance opens in the same window while the desktop daemon stays leased, and the
    /// window returns to it when the second instance is gone.
    #[test]
    fn another_instance_opens_and_the_lease_stays() {
        use ferrosky_proto::instances::{CreateInstanceRequest, LocalInstanceState};
        let (mut app, ctx, temp) = idle_app();
        let root = temp.path().to_owned();
        let rig = root.join(DEFAULT_INSTANCE);
        std::fs::create_dir(&rig).unwrap();
        let claims = serde_json::json!(root.join("claims"));
        std::fs::write(
            rig.join("ferroskyd.toml"),
            format!(
                "[ascom]\nenabled=false\n[alpaca]\ndiscover=false\n\
                 [paths]\nclaim_runtime_dir={claims}\n"
            ),
        )
        .unwrap();
        let local = app
            .runtime
            .block_on(async {
                let binary = daemon::binary().await.unwrap().to_owned();
                crate::desktop::connect_with(Some(root.clone()), true, Some(binary)).await
            })
            .unwrap();
        app.link = Link::Local;
        app.address.clone_from(&local.address);
        app.local = Some(local);
        app.reconnect(&ctx);
        let main = app.address.clone();
        let client = app.client.clone().unwrap();
        let request = CreateInstanceRequest {
            name: "kamera-2".to_owned(),
        };
        app.runtime
            .block_on(client.create_instance(&request))
            .unwrap();
        let runs = |app: &App| {
            let list = app.runtime.block_on(client.instances()).unwrap();
            list.instances
                .iter()
                .any(|i| i.name == "kamera-2" && i.state == LocalInstanceState::Running)
        };
        pump(&mut app, &ctx, "second instance", runs);

        let open = |app: &App, name: &str, main| {
            let client = app.client.clone().unwrap();
            let name = name.to_owned();
            app.dispatch(&ctx, async move {
                let action = crate::platform::instances::Action::Open {
                    name,
                    main,
                    devices: false,
                };
                Update::Instances(Box::new(action.execute(client, "test".to_owned()).await))
            });
        };
        open(&app, "kamera-2", false);
        pump(&mut app, &ctx, "at the second instance", |a| {
            a.own_instance.as_deref() == Some("kamera-2") && a.snapshot.is_some()
        });
        assert!(app.at_sibling() && app.address != main);
        assert!(app.link_label().starts_with("kamera-2, "));

        // Its way back leads through the lease, whatever credential the window has.
        open(&app, DEFAULT_INSTANCE, true);
        pump(&mut app, &ctx, "back at the main instance", |a| {
            a.address == main && a.snapshot.is_some()
        });
        assert!(!app.at_sibling() && app.credential.is_none());

        open(&app, "kamera-2", false);
        pump(&mut app, &ctx, "there again", |a| {
            a.at_sibling() && a.snapshot.is_some()
        });
        app.runtime
            .block_on(client.stop_instance("kamera-2", true))
            .unwrap();
        pump(&mut app, &ctx, "silence", |a| a.connection_error.is_some());
        app.opened_at = Instant::now().checked_sub(Duration::from_secs(30)).unwrap();
        app.snapshot_at = None;
        app.leave_silent_instance(&ctx);
        pump(&mut app, &ctx, "returned", |a| {
            a.address == main && a.snapshot.is_some()
        });
        app.runtime.block_on(client.system_shutdown()).unwrap();
        frames(&mut app, &ctx, Duration::from_millis(500));
    }

    #[allow(clippy::needless_pass_by_value)] // consumes the test fixtures at the end of a test
    pub(super) fn runtime_shutdown(daemon: daemon::Daemon, app: App) {
        let runtime = &app.runtime;
        runtime.block_on(daemon.shutdown()).unwrap();
    }
}
