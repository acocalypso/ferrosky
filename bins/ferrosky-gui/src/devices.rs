// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live controls for connected rig devices. The app owns the connection and runtime.

mod camera;
pub(crate) mod connector;
mod dome;
pub(crate) mod dpad;
mod environment;
mod filter_wheel;
mod flat_panel;
pub(crate) mod focuser;
mod mount;
mod mount_tilt;
mod rotator;
mod switch;

use crate::i18n::tr;
use crate::theme::components::{Banner, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::mount_tilt::MountTiltState;
use ferrosky_proto::{
    CameraStateDto, DeviceKindDto, DeviceStateDto, DevicesSummaryDto, DomeStateDto, FilterDto,
    FlatDeviceStateDto, FocuserStateDto, Job, MountStateDto, RotatorStateDto,
    SafetyMonitorStateDto, SwitchStateDto, WeatherStateDto,
};
use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_secs(2);
const N: usize = 11;
/// How long a refused `mount.jog` stays on the page.
const REFUSAL_SHOWN: Duration = Duration::from_secs(6);

/// The rate preset a new workstation starts with (16x sidereal).
pub(crate) const DEFAULT_JOG_RATE: usize = dpad::DEFAULT_PRESET;

/// The command sender of the current event stream, shared with the task that follows the
/// stream. It is empty while the socket is down.
pub(crate) type CommandSlot = Arc<Mutex<Option<ferrosky_client::Commander>>>;

#[derive(Clone, Copy)]
#[repr(usize)]
enum Slot {
    Camera,
    Mount,
    Focuser,
    FilterWheel,
    Rotator,
    Dome,
    FlatPanel,
    Switch,
    Weather,
    Safety,
    GuideCamera,
}

type Reading<T> = Option<Result<T, String>>;
type Sources = [Option<String>; N];

fn sources(devices: &DevicesSummaryDto) -> Sources {
    [
        &devices.camera,
        &devices.mount,
        &devices.focuser,
        &devices.filter_wheel,
        &devices.rotator,
        &devices.dome,
        &devices.flat_device,
        &devices.switch,
        &devices.weather,
        &devices.safety_monitor,
        &devices.guide_camera,
    ]
    .map(|device| {
        device
            .connected
            .then(|| device.device_id.clone().unwrap_or_default())
    })
}

#[derive(Default)]
struct Readings {
    camera: Reading<CameraStateDto>,
    mount: Reading<MountStateDto>,
    tilt: Reading<MountTiltState>,
    focuser: Reading<FocuserStateDto>,
    filters: Reading<Vec<FilterDto>>,
    rotator: Reading<RotatorStateDto>,
    dome: Reading<DomeStateDto>,
    flat_panel: Reading<FlatDeviceStateDto>,
    switch: Reading<SwitchStateDto>,
    weather: Reading<WeatherStateDto>,
    safety: Reading<SafetyMonitorStateDto>,
    guide_camera: Reading<CameraStateDto>,
}

impl Readings {
    async fn fetch(client: &Client, selected: &Sources) -> Self {
        let (
            camera,
            mount,
            tilt,
            focuser,
            filters,
            rotator,
            dome,
            flat_panel,
            switch,
            weather,
            safety,
            guide_camera,
        ) = tokio::join!(
            read(selected, Slot::Camera, client.camera_state()),
            read(selected, Slot::Mount, client.mount_state()),
            read(selected, Slot::Mount, client.mount_tilt()),
            read(selected, Slot::Focuser, client.focuser_state()),
            read(selected, Slot::FilterWheel, client.filter_wheel_filters()),
            read(selected, Slot::Rotator, client.rotator_state()),
            read(selected, Slot::Dome, client.dome_state()),
            read(selected, Slot::FlatPanel, client.flat_device_state()),
            read(selected, Slot::Switch, client.switch_state()),
            read(selected, Slot::Weather, client.weather_state()),
            read(selected, Slot::Safety, client.safety_monitor_state()),
            read(selected, Slot::GuideCamera, client.guide_camera_state()),
        );
        Self {
            camera,
            mount,
            tilt,
            focuser,
            filters,
            rotator,
            dome,
            flat_panel,
            switch,
            weather,
            safety,
            guide_camera,
        }
    }
}

async fn read<T>(
    selected: &Sources,
    slot: Slot,
    read: impl Future<Output = Result<T, ClientError>>,
) -> Reading<T> {
    selected[slot as usize].as_ref()?;
    Some(
        read.await
            .map_err(|error| crate::i18n::client_error_text(&error)),
    )
}

fn value<T>(reading: Option<&Result<T, String>>) -> Option<&T> {
    reading?.as_ref().ok()
}

fn filter_slice(reading: Option<&Result<Vec<FilterDto>, String>>) -> Option<&[FilterDto]> {
    reading?.as_deref().ok()
}

enum Command {
    Camera(camera::Request),
    GuideCamera(camera::Request),
    Mount(mount::Request),
    Focuser(focuser::Request),
    FilterWheel(filter_wheel::Request),
    Rotator(rotator::Request),
    Dome(dome::Request),
    FlatPanel(flat_panel::Request),
    Switch(switch::Request),
}

impl Command {
    async fn execute(self, client: &Client) -> Result<(), String> {
        match self {
            Self::Camera(command) => command.execute(client, false).await,
            Self::GuideCamera(command) => command.execute(client, true).await,
            Self::Mount(command) => command.execute(client).await,
            Self::Focuser(command) => command.execute(client).await,
            Self::FilterWheel(command) => command.execute(client).await,
            Self::Rotator(command) => command.execute(client).await,
            Self::Dome(command) => command.execute(client).await,
            Self::FlatPanel(command) => command.execute(client).await,
            Self::Switch(command) => command.execute(client).await,
        }
    }

    /// A cooling ramp takes minutes and must not lock its card.
    fn is_ramp(&self) -> bool {
        matches!(self, Self::Camera(request) | Self::GuideCamera(request) if request.is_ramp())
    }

    fn is_halt(&self) -> bool {
        matches!(
            self,
            Self::Focuser(focuser::Request::Halt)
                | Self::Mount(mount::Request::Stop)
                | Self::Rotator(rotator::Request::Halt)
                | Self::Dome(dome::Request::Stop)
                | Self::FlatPanel(flat_panel::Request::HaltCover)
        )
    }
}

enum Work {
    Poll(Box<Sources>, u64),
    Command {
        index: usize,
        ticket: u64,
        command: Command,
    },
}

/// A pending rig request. Polled snapshots and device actions are tracked independently.
pub(super) struct Request(Work);

enum Change {
    Readings(u64, Box<Readings>),
    Completed(usize, u64, Result<(), String>),
}

/// A device poll or command completion.
pub(super) struct Update(Change);

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent interlocks, each read on its own"
)]
/// Interlocks for device buttons and any in-flight stop action.
#[derive(Clone)]
pub(super) struct ControlState {
    /// There is a live connection to the daemon.
    pub(super) online: bool,
    /// Acquisition and equipment lifecycle jobs permit manual commands.
    pub(super) enabled: bool,
    /// The guider is currently controlling the mount.
    pub(super) guiding: bool,
    /// An exposure or an acquisition run is active.
    pub(super) acquisition: bool,
    /// The kind of an unfinished job that holds the mount.
    pub(super) mount_job: Option<String>,
    /// Advanced mode shows the extra fields.
    pub(super) advanced: bool,
    /// The autofocus step size of the profile, which sizes the focuser's relative moves.
    pub(super) focus_step: i64,
}

/// What a device page asks of the Rig page around it.
#[derive(Default)]
pub(super) struct Page {
    /// Commands to run on the daemon.
    pub(super) requests: Vec<Request>,
    /// The user chose another jog rate preset.
    pub(super) jog_rate: Option<usize>,
    /// Go to the Focus view.
    pub(super) run_autofocus: bool,
}

impl Request {
    /// Fetch snapshots or execute a command using the current daemon connection.
    pub(super) async fn execute(self, client: &Client) -> Update {
        Update(match self.0 {
            Work::Poll(sources, version) => Change::Readings(
                version,
                Box::new(Box::pin(Readings::fetch(client, &sources)).await),
            ),
            Work::Command {
                index,
                ticket,
                command,
            } => Change::Completed(index, ticket, command.execute(client).await),
        })
    }
}

/// Connected device controls, their current readings and any in-flight operations.
#[derive(Default)]
pub(super) struct Panel {
    selected: Sources,
    version: u64,
    ticket: u64,
    next_poll: Option<Instant>,
    polling: bool,
    pending: [Option<u64>; N],
    /// The pending command is a cooling ramp, which leaves its card usable.
    ramp: [bool; N],
    errors: [Option<String>; N],
    readings: Readings,
    camera: camera::Panel,
    guide_camera: camera::Panel,
    mount: mount::Panel,
    focuser: focuser::Panel,
    filter_wheel: filter_wheel::Panel,
    rotator: rotator::Panel,
    dome: dome::Panel,
    flat_device: flat_panel::Panel,
    switch: switch::Panel,
    commands: CommandSlot,
    jog_refused: Option<Instant>,
    jog_rate: Option<usize>,
}

impl Panel {
    /// Use the command sender of the event stream that was just opened.
    pub(super) fn set_commands(&mut self, commands: CommandSlot) {
        self.commands = commands;
    }

    /// Use the stored jog rate preset.
    pub(super) fn set_jog_rate(&mut self, rate: usize) {
        self.jog_rate = Some(rate);
        self.mount.set_rate(rate);
    }

    /// The daemon refused a `mount.jog`.
    pub(super) fn jog_refused(&mut self, detail: Option<String>) {
        self.jog_refused = Some(Instant::now());
        self.mount.set_refusal(detail);
    }

    /// Whether a mount direction is held down now.
    pub(super) fn jog_held(&self) -> bool {
        self.mount.is_held()
    }

    /// Stop a held direction: the pad left the screen or lost its mount.
    pub(super) fn release_jog(&mut self) -> Option<Request> {
        let jogs = self.mount.release();
        self.send_jogs(&jogs)
    }

    /// Send `mount.jog` messages. A stop that cannot be queued falls back to the REST stop.
    fn send_jogs(&self, jogs: &[dpad::Jog]) -> Option<Request> {
        if jogs.is_empty() {
            return None;
        }
        let guard = self.commands.lock().unwrap_or_else(PoisonError::into_inner);
        let mut lost_stop = false;
        for jog in jogs {
            let sent = guard
                .as_ref()
                .is_some_and(|commander| commander.jog(jog.direction, jog.rate_deg_s).is_ok());
            lost_stop |= !sent && jog.rate_deg_s == 0.0;
        }
        lost_stop.then_some(Request(Work::Command {
            index: Slot::Mount as usize,
            ticket: 0,
            command: Command::Mount(mount::Request::Stop),
        }))
    }

    fn sync(&mut self, devices: &DevicesSummaryDto) {
        let selected = sources(devices);
        if self.selected == selected {
            return;
        }
        macro_rules! reset_draft {
            ($slot:ident, $panel:ident) => {
                if self.selected[Slot::$slot as usize] != selected[Slot::$slot as usize] {
                    self.$panel = Default::default();
                }
            };
        }
        reset_draft!(Camera, camera);
        reset_draft!(GuideCamera, guide_camera);
        if self.selected[Slot::Mount as usize] != selected[Slot::Mount as usize] {
            // A held direction ends with the mount; the daemon stops it on its own as well.
            let _ = self.release_jog();
            self.mount = mount::Panel::default();
            if let Some(rate) = self.jog_rate {
                self.mount.set_rate(rate);
            }
        }
        reset_draft!(Focuser, focuser);
        reset_draft!(FilterWheel, filter_wheel);
        reset_draft!(Rotator, rotator);
        reset_draft!(Dome, dome);
        reset_draft!(FlatPanel, flat_device);
        reset_draft!(Switch, switch);
        for (index, (current, next)) in self.selected.iter().zip(&selected).enumerate() {
            if current != next {
                self.pending[index] = None;
                self.errors[index] = None;
            }
        }
        self.selected = selected;
        self.version = self.version.wrapping_add(1);
        self.readings = Readings::default();
        self.next_poll = None;
    }

    /// Apply a result for the currently connected rig.
    pub(super) fn apply(&mut self, update: Update) {
        match update.0 {
            Change::Readings(version, readings) => {
                self.polling = false;
                if version == self.version {
                    if let Some(state) = value(readings.camera.as_ref()) {
                        self.camera.observe(state);
                    }
                    if let Some(state) = value(readings.guide_camera.as_ref()) {
                        self.guide_camera.observe(state);
                    }
                    self.readings = *readings;
                    self.next_poll = Some(Instant::now() + POLL);
                }
            }
            Change::Completed(index, ticket, outcome) if self.pending[index] == Some(ticket) => {
                self.pending[index] = None;
                self.errors[index] = outcome.err();
                self.next_poll = None;
            }
            Change::Completed(..) => {}
        }
    }

    /// Whether a command runs that locks the card until it is done.
    fn busy(&self, index: usize) -> bool {
        self.pending[index].is_some() && !self.ramp[index]
    }

    fn start(&mut self, index: usize, command: Command) -> Option<Request> {
        if self.busy(index) && !command.is_halt() {
            return None;
        }
        // Another setting beside a ramp: the ramp goes on, but the card follows the new command.
        self.ramp[index] = command.is_ramp();
        self.ticket = self.ticket.wrapping_add(1);
        self.pending[index] = Some(self.ticket);
        self.errors[index] = None;
        Some(Request(Work::Command {
            index,
            ticket: self.ticket,
            command,
        }))
    }

    /// Follow the connected rig and queue a poll when one is due.
    pub(super) fn tick(&mut self, devices: &DevicesSummaryDto, online: bool) -> Option<Request> {
        self.sync(devices);
        if self.selected.iter().all(Option::is_none) {
            return None;
        }
        if online && !self.polling && self.next_poll.is_none_or(|next| Instant::now() >= next) {
            self.polling = true;
            return Some(Request(Work::Poll(
                Box::new(self.selected.clone()),
                self.version,
            )));
        }
        None
    }

    /// Keep the camera live without polling every rig device during acquisition.
    pub(super) fn tick_camera(
        &mut self,
        devices: &DevicesSummaryDto,
        online: bool,
    ) -> Option<Request> {
        let mut request = self.tick(devices, online)?;
        if let Work::Poll(sources, _) = &mut request.0 {
            for (index, source) in sources.iter_mut().enumerate() {
                if index != Slot::Camera as usize {
                    *source = None;
                }
            }
        }
        Some(request)
    }

    /// Reuse the rig's target and command tracking on the capture workspace.
    pub(super) fn capture_temperature(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let index = Slot::Camera as usize;
        let state = value(self.readings.camera.as_ref())?;
        let caps = state.capabilities.as_ref()?;
        let status = state.status.as_ref()?;
        if !(caps.can_set_temperature || caps.has_dew_heater) {
            return None;
        }
        let pending = self.busy(index);
        let ready = enabled && !pending && status.state == ferrosky_proto::CameraStateKind::Idle;
        let request = ui
            .horizontal_wrapped(|ui| {
                if let Some(temp) = status.temperature_c {
                    ui.monospace(format!("{} °C", language.decimal(temp, 1)));
                }
                if let Some(power) = status.cooler_power_pct {
                    ui.monospace(format!("{} %", language.decimal(power, 0)))
                        .on_hover_text(language.t("devices-cooler-power"));
                }
                self.camera.thermal(ui, (caps, status), language, ready)
            })
            .inner;
        if !ready && !pending {
            ui.weak(language.t("capture-mode-busy"));
        }
        if status.temperature_ramp.active {
            ui.weak(language.t("devices-temperature-ramp-running"));
        }
        feedback(
            ui,
            self.readings.camera.as_ref(),
            self.errors[index].as_deref(),
            pending,
            language,
        );
        request.and_then(|request| self.start(index, Command::Camera(request)))
    }

    /// What the connected camera in this slot can do.
    pub(super) fn camera_caps(
        &self,
        kind: DeviceKindDto,
    ) -> Option<&ferrosky_proto::CameraCapabilitiesDto> {
        let reading = match kind {
            DeviceKindDto::Camera => &self.readings.camera,
            DeviceKindDto::GuideCamera => &self.readings.guide_camera,
            _ => return None,
        };
        value(reading.as_ref())
            .filter(|state| state.connected)?
            .capabilities
            .as_ref()
    }

    /// Whether the device of `kind` is connected and has a body to draw.
    pub(super) fn has_page(&self, kind: DeviceKindDto) -> bool {
        slot_of(kind).is_some_and(|slot| self.selected[slot as usize].is_some())
    }

    /// The most useful reading of a connected device, for the device list.
    pub(super) fn live(&self, kind: DeviceKindDto, language: Language) -> Option<String> {
        let celsius = |value: f64| format!("{} °C", language.decimal(value, 1));
        let degrees = |value: f64| format!("{}°", language.decimal(value, 1));
        let readings = &self.readings;
        match slot_of(kind)? {
            Slot::Camera => value(readings.camera.as_ref())?
                .status
                .as_ref()?
                .temperature_c
                .map(celsius),
            Slot::GuideCamera => value(readings.guide_camera.as_ref())?
                .status
                .as_ref()?
                .temperature_c
                .map(celsius),
            Slot::Mount => {
                let status = value(readings.mount.as_ref())?.status.as_ref()?;
                Some(
                    language
                        .t(if status.slewing {
                            "rig-live-slewing"
                        } else if status.at_park {
                            "rig-live-parked"
                        } else if status.tracking {
                            "rig-live-tracking"
                        } else {
                            "rig-live-stopped"
                        })
                        .to_owned(),
                )
            }
            Slot::Focuser => {
                let position = value(readings.focuser.as_ref())?.status.as_ref()?.position;
                Some(position.to_string())
            }
            Slot::FilterWheel => filter_slice(readings.filters.as_ref())?
                .iter()
                .find(|filter| filter.current)
                .map(|filter| filter.name.clone()),
            Slot::Rotator => {
                let status = value(readings.rotator.as_ref())?.status.as_ref()?;
                Some(degrees(status.position_deg))
            }
            Slot::Dome => value(readings.dome.as_ref())?
                .status
                .as_ref()?
                .azimuth_deg
                .map(degrees),
            Slot::FlatPanel => {
                let brightness = value(readings.flat_panel.as_ref())?
                    .status
                    .as_ref()?
                    .brightness?;
                Some(tr!(
                    language,
                    "rig-live-light",
                    value = brightness.to_string()
                ))
            }
            Slot::Weather => value(readings.weather.as_ref())?
                .status
                .as_ref()?
                .readings
                .iter()
                .find(|reading| reading.sensor == ferrosky_proto::WeatherSensorDto::Temperature)?
                .value
                .map(celsius),
            Slot::Safety => value(readings.safety.as_ref())?
                .status
                .as_ref()?
                .safe
                .map(|safe| {
                    language
                        .t(if safe {
                            "devices-safe"
                        } else {
                            "devices-unsafe"
                        })
                        .to_owned()
                }),
            Slot::Switch => None,
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per device kind")]
    /// Draw the live controls of one connected device and queue its actions. The device page
    /// around it is the card, so nothing here draws a frame.
    pub(super) fn show_kind(
        &mut self,
        ui: &mut egui::Ui,
        kind: DeviceKindDto,
        language: Language,
        controls: &ControlState,
    ) -> Page {
        let mut page = Page::default();
        let Some(slot) = slot_of(kind) else {
            return page;
        };
        let index = slot as usize;
        if self.selected[index].is_none() {
            return page;
        }
        let online = controls.online;
        let ready = controls.enabled && !self.busy(index);
        macro_rules! start {
            ($command:expr) => {
                if let Some(request) = self.start(index, $command) {
                    page.requests.push(request);
                }
            };
        }
        macro_rules! body {
            ($slot:ident, $panel:ident, $reading:ident, $map:expr $(, $halt:expr)?) => {{
                let state = $map(self.readings.$reading.as_ref());
                if let Some(command) = ui
                    .push_id(index, |ui| self.$panel.show(ui, state, language, ready $(, $halt)?))
                    .inner
                {
                    start!(Command::$slot(command));
                }
            }};
        }
        // These cards have no word of their own for a rig that is in use.
        if online
            && controls.acquisition
            && matches!(
                slot,
                Slot::Focuser | Slot::Rotator | Slot::Dome | Slot::FlatPanel | Slot::Switch
            )
        {
            status_text(ui, Severity::Info, language.t("devices-locked-imaging"));
        }
        match slot {
            Slot::Camera => body!(Camera, camera, camera, value),
            Slot::GuideCamera => body!(GuideCamera, guide_camera, guide_camera, value),
            Slot::Mount => {
                let block = if let Some(job) = &controls.mount_job {
                    Some(mount::Block::Job(job.clone()))
                } else if controls.guiding {
                    Some(mount::Block::Guiding)
                } else if controls.acquisition {
                    Some(mount::Block::Imaging)
                } else {
                    None
                };
                let context = mount::Context {
                    ready,
                    block,
                    refused: self
                        .jog_refused
                        .is_some_and(|at| at.elapsed() < REFUSAL_SHOWN),
                    tilt: value(self.readings.tilt.as_ref())
                        .filter(|tilt| tilt.applies)
                        .cloned(),
                };
                let output = ui
                    .push_id(index, |ui| {
                        self.mount
                            .show(ui, value(self.readings.mount.as_ref()), language, &context)
                    })
                    .inner;
                page.jog_rate = output.rate;
                if let Some(request) = self.send_jogs(&output.jogs) {
                    page.requests.push(request);
                }
                if let Some(command) = output.request {
                    start!(Command::Mount(command));
                }
                if context.refused {
                    ui.ctx().request_repaint_after(REFUSAL_SHOWN);
                }
            }
            Slot::Focuser => {
                let output = ui
                    .push_id(index, |ui| {
                        self.focuser.show_page(
                            ui,
                            value(self.readings.focuser.as_ref()),
                            language,
                            controls,
                            ready,
                        )
                    })
                    .inner;
                page.run_autofocus = output.run_autofocus;
                if let Some(command) = output.request {
                    start!(Command::Focuser(command));
                }
            }
            Slot::FilterWheel => {
                let output = ui
                    .push_id(index, |ui| {
                        self.filter_wheel.show(
                            ui,
                            filter_slice(self.readings.filters.as_ref()),
                            language,
                            ready,
                            controls.acquisition,
                        )
                    })
                    .inner;
                if let Some(command) = output.request {
                    start!(Command::FilterWheel(command));
                }
            }
            Slot::Rotator => body!(Rotator, rotator, rotator, value, online),
            Slot::Dome => body!(Dome, dome, dome, value, online),
            Slot::FlatPanel => body!(FlatPanel, flat_device, flat_panel, value, online),
            Slot::Switch => body!(Switch, switch, switch, value),
            Slot::Weather => {
                environment::weather(ui, value(self.readings.weather.as_ref()), language);
            }
            Slot::Safety => {
                environment::safety(ui, value(self.readings.safety.as_ref()), language);
            }
        }
        let (reading_error, pending) = (self.errors[index].as_deref(), self.busy(index));
        match slot {
            Slot::Camera => feedback(
                ui,
                self.readings.camera.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::GuideCamera => feedback(
                ui,
                self.readings.guide_camera.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Mount => feedback(
                ui,
                self.readings.mount.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Focuser => feedback(
                ui,
                self.readings.focuser.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::FilterWheel => feedback(
                ui,
                self.readings.filters.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Rotator => feedback(
                ui,
                self.readings.rotator.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Dome => feedback(
                ui,
                self.readings.dome.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::FlatPanel => feedback(
                ui,
                self.readings.flat_panel.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Switch => feedback(
                ui,
                self.readings.switch.as_ref(),
                reading_error,
                pending,
                language,
            ),
            Slot::Weather => feedback(ui, self.readings.weather.as_ref(), None, false, language),
            Slot::Safety => feedback(ui, self.readings.safety.as_ref(), None, false, language),
        }
        page
    }

    /// Return true once the connection has produced all of the rig's device readings.
    #[cfg(test)]
    pub(super) fn all_readings_available(&self) -> bool {
        [
            value(self.readings.camera.as_ref()).is_some(),
            value(self.readings.mount.as_ref()).is_some(),
            value(self.readings.focuser.as_ref()).is_some(),
            value(self.readings.filters.as_ref()).is_some(),
            value(self.readings.rotator.as_ref()).is_some(),
            value(self.readings.dome.as_ref()).is_some(),
            value(self.readings.flat_panel.as_ref()).is_some(),
            value(self.readings.switch.as_ref()).is_some(),
            value(self.readings.weather.as_ref()).is_some(),
            value(self.readings.safety.as_ref()).is_some(),
            value(self.readings.guide_camera.as_ref()).is_some(),
        ]
        .into_iter()
        .zip(&self.selected)
        .all(|(available, selected)| available || selected.is_none())
    }
}

/// The poll slot of a device kind; the guider has no live page body.
fn slot_of(kind: DeviceKindDto) -> Option<Slot> {
    Some(match kind {
        DeviceKindDto::Camera => Slot::Camera,
        DeviceKindDto::Mount => Slot::Mount,
        DeviceKindDto::Focuser => Slot::Focuser,
        DeviceKindDto::FilterWheel => Slot::FilterWheel,
        DeviceKindDto::Rotator => Slot::Rotator,
        DeviceKindDto::Dome => Slot::Dome,
        DeviceKindDto::FlatDevice => Slot::FlatPanel,
        DeviceKindDto::Switch => Slot::Switch,
        DeviceKindDto::Weather => Slot::Weather,
        DeviceKindDto::SafetyMonitor => Slot::Safety,
        DeviceKindDto::GuideCamera => Slot::GuideCamera,
        DeviceKindDto::Guider => return None,
    })
}

fn feedback<T>(
    ui: &mut egui::Ui,
    reading: Option<&Result<T, String>>,
    command_error: Option<&str>,
    pending: bool,
    language: Language,
) {
    if let Some(message) = command_error {
        Banner::new(Severity::Danger, message).show(ui);
    } else if pending {
        ui.label(language.t("devices-command-in-progress"));
    } else if let Some(Err(message)) = reading {
        Banner::new(Severity::Warning, message).show(ui);
    }
}

/// Render a device body with its fault banner and show controls only when capabilities are
/// known. The device page is the card, so there is no frame of its own here.
fn device_card<C, S, R>(
    ui: &mut egui::Ui,
    state: Option<&DeviceStateDto<C, S>>,
    language: Language,
    draw: impl FnOnce(&mut egui::Ui, &C, &S) -> R,
) -> Option<R> {
    let Some(state) = state else {
        ui.label(language.t("devices-waiting-device-status"));
        return None;
    };
    if state.faulted {
        let why = state
            .last_error_reason
            .as_deref()
            .and_then(|reason| language.error_text(reason, &state.last_error_reason_args));
        let text = why.unwrap_or_else(|| {
            let fault = language.t("devices-device-fault");
            (state.last_error.as_ref())
                .map_or_else(|| fault.to_owned(), |detail| format!("{fault}: {detail}"))
        });
        Banner::new(Severity::Danger, &text).show(ui);
    }
    if let (true, Some(caps), Some(status)) = (state.connected, &state.capabilities, &state.status)
    {
        Some(
            ui.add_enabled_ui(!state.faulted, |ui| draw(ui, caps, status))
                .inner,
        )
    } else {
        ui.label(language.t("devices-device-status-unavailable"));
        None
    }
}

/// Wait for a device job so its outcome can be shown at the initiating control.
async fn finish(client: &Client, job: Job) -> Result<(), String> {
    finish_within(client, job, Duration::from_secs(90)).await
}

/// Wait for a job with its device's time limit.
async fn finish_within(client: &Client, job: Job, timeout: Duration) -> Result<(), String> {
    let terminal = if job.state.is_terminal() {
        job
    } else {
        client
            .wait_job(job.id, timeout)
            .await
            .map_err(|error| crate::i18n::client_error_text(&error))?
    };
    job_result::<serde_json::Value>(&terminal)
        .map(|_| ())
        .map_err(|error| crate::i18n::client_error_text(&error))
}
