// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The motorized adjuster below the setup, and what its motors do during an alignment.

mod settings;

use super::Language;
use crate::i18n::tr;
use crate::theme::components::{Banner, Button, Card, Check, Field, Glyph, Severity, status_text};
use eframe::egui;
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::platform::SerialPortDto;
use ferrosky_proto::polar_adjuster::{
    PolarAdjusterAxis, PolarAdjusterCalibrateRequest, PolarAdjusterCalibration,
    PolarAdjusterConfigRequest, PolarAdjusterDto, PolarAdjusterKind, PolarAdjusterMoveRequest,
    PolarAdjusterOperation, PolarAdjusterOption, PolarAdjusterOutcome, PolarAdjusterSettings,
    PolarAdjusterStepEvent,
};
use settings::Draft;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Between two looks at a configured adjuster.
const REFRESH: Duration = Duration::from_secs(1);
/// Between two looks for one that another client configures.
const SEEK: Duration = Duration::from_secs(5);
/// Lengths of a hand move in arcminutes.
const STEPS: [f64; 4] = [1.0, 5.0, 15.0, 60.0];

pub(crate) enum Request {
    Load,
    Ports,
    /// Save the configuration, then open the adjuster when asked to.
    Configure(Box<PolarAdjusterConfigRequest>, bool),
    Connect,
    Disconnect,
    Move(PolarAdjusterMoveRequest),
    Stop,
    SetHome,
    GoHome,
    Calibrate(Option<PolarAdjusterAxis>),
}

pub(crate) enum Update {
    State(Result<Box<PolarAdjusterDto>, String>),
    Ports(Vec<SerialPortDto>),
    Done(Result<(), String>),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        let text = |error: ClientError| crate::i18n::client_error_text(&error);
        match self {
            Self::Load => Update::State(client.polar_adjuster().await.map(Box::new).map_err(text)),
            Self::Ports => Update::Ports(
                client
                    .serial_ports()
                    .await
                    .ok()
                    .and_then(|ports| ports.items)
                    .unwrap_or_default(),
            ),
            other => Update::Done(other.command(client).await.map_err(text)),
        }
    }

    /// Jobs are only started: their course shows in the state of the adjuster.
    async fn command(self, client: &Client) -> Result<(), ClientError> {
        match self {
            Self::Configure(request, connect) => {
                client.configure_polar_adjuster(&request).await?;
                if connect {
                    client.connect_polar_adjuster(None).await?;
                }
            }
            Self::Connect => drop(client.connect_polar_adjuster(None).await?),
            Self::Disconnect => drop(client.disconnect_polar_adjuster().await?),
            Self::Move(request) => drop(client.move_polar_adjuster(&request, None).await?),
            Self::Stop => drop(client.stop_polar_adjuster().await?),
            Self::SetHome => drop(client.set_polar_adjuster_home().await?),
            Self::GoHome => drop(client.home_polar_adjuster(None).await?),
            Self::Calibrate(axis) => {
                let request = PolarAdjusterCalibrateRequest {
                    axis,
                    ..PolarAdjusterCalibrateRequest::default()
                };
                drop(client.calibrate_polar_adjuster(&request, None).await?);
            }
            Self::Load | Self::Ports => {}
        }
        Ok(())
    }
}

/// The form that chooses an adjuster.
struct Form {
    kind: PolarAdjusterKind,
    network: bool,
    port: String,
    host: String,
}

impl Form {
    fn new(dto: &PolarAdjusterDto) -> Self {
        let first = dto.available.first().map_or(dto.kind, |option| option.kind);
        let kind = if dto.kind == PolarAdjusterKind::None {
            first
        } else {
            dto.kind
        };
        let network = option(dto, kind).is_some_and(|option| {
            option.network && (!option.serial || !dto.address.is_empty() && !serial(&dto.address))
        });
        let of = |wanted: bool| {
            if wanted {
                dto.address.clone()
            } else {
                String::new()
            }
        };
        Self {
            kind,
            network,
            port: of(!network),
            host: of(network),
        }
    }

    /// The address to save, or `None` while one is missing.
    fn address(&self, option: Option<&PolarAdjusterOption>) -> Option<String> {
        let Some(option) = option.filter(|option| option.serial || option.network) else {
            return Some(String::new());
        };
        let typed = if self.network { &self.host } else { &self.port };
        let typed = typed.trim();
        let optional = self.network && option.default_address.is_some();
        (optional || !typed.is_empty()).then(|| typed.to_owned())
    }
}

fn option(dto: &PolarAdjusterDto, kind: PolarAdjusterKind) -> Option<&PolarAdjusterOption> {
    dto.available.iter().find(|option| option.kind == kind)
}

fn serial(address: &str) -> bool {
    address.starts_with('/') || address.to_ascii_uppercase().starts_with("COM")
}

fn axis_name(axis: PolarAdjusterAxis, l: Language) -> &'static str {
    match axis {
        PolarAdjusterAxis::Azimuth => l.t("polar-azimuth"),
        PolarAdjusterAxis::Altitude => l.t("polar-altitude"),
    }
}

/// The name of a kind. Adjusters have product names; another program is no product.
fn kind_name(option: &PolarAdjusterOption, l: Language) -> &str {
    if option.kind == PolarAdjusterKind::External {
        l.t("polar-adjuster-external")
    } else {
        &option.name
    }
}

/// The text of a reason the daemon gave, or its English explanation.
pub(super) fn reason_text(
    reason: Option<&String>,
    args: &BTreeMap<String, String>,
    detail: &str,
    l: Language,
) -> String {
    reason
        .and_then(|reason| l.error_text(reason, args))
        .unwrap_or_else(|| detail.to_owned())
}

#[derive(Default)]
pub(super) struct Adjuster {
    dto: Option<Box<PolarAdjusterDto>>,
    loading: bool,
    next_load: Option<Instant>,
    ports: Option<Vec<SerialPortDto>>,
    ports_wanted: bool,
    busy: bool,
    error: Option<String>,
    form: Option<Form>,
    draft: Option<Draft>,
    step: Option<f64>,
}

impl Adjuster {
    pub(super) fn pending(&mut self, visible: bool) -> impl Iterator<Item = Request> + use<> {
        let load =
            (visible && !self.loading && self.next_load.is_none_or(|next| Instant::now() >= next))
                .then_some(Request::Load);
        self.loading |= load.is_some();
        let ports = std::mem::take(&mut self.ports_wanted).then_some(Request::Ports);
        [load, ports].into_iter().flatten()
    }

    pub(super) fn apply(&mut self, update: Update) {
        match update {
            Update::State(result) => {
                self.loading = false;
                if let Ok(dto) = result {
                    self.dto = Some(dto);
                }
                // An unreachable daemon shows elsewhere.
                let wait = if self.configured().is_some() {
                    REFRESH
                } else {
                    SEEK
                };
                self.next_load = Some(Instant::now() + wait);
            }
            Update::Ports(ports) => self.ports = Some(ports),
            Update::Done(result) => {
                self.busy = false;
                self.next_load = None;
                if result.is_ok() {
                    self.form = None;
                    self.draft = None;
                }
                self.error = result.err();
            }
        }
    }

    fn configured(&self) -> Option<&PolarAdjusterDto> {
        self.dto
            .as_deref()
            .filter(|dto| dto.kind != PolarAdjusterKind::None)
    }

    /// Whether the motors turn the axes of this alignment.
    pub(super) fn aligning(&self, step: Option<&PolarAdjusterStepEvent>) -> bool {
        step.is_some_and(|step| step.automatic)
            && self
                .configured()
                .is_some_and(|dto| dto.connected && dto.automatic)
    }

    fn send(&mut self, request: Option<Request>) -> Option<Request> {
        if request.is_some() {
            self.busy = true;
            self.error = None;
        }
        request
    }

    /// The card on the page while no alignment runs.
    /// `occupied` says why the axes have to stay where they are, such as a running sequence.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        occupied: Option<&'static str>,
        l: Language,
    ) -> Option<Request> {
        let dto = self.dto.take()?;
        let request = Card::new()
            .title(l.t("polar-adjuster-title"))
            .fill_width()
            .show(ui, |ui| {
                if let Some(error) = &self.error {
                    Banner::new(Severity::Danger, error).show(ui);
                }
                if self.form.is_some() {
                    self.setup(ui, &dto, ready, l)
                } else if dto.kind == PolarAdjusterKind::None {
                    ui.label(l.t("polar-adjuster-intro"));
                    let button = Button::secondary(l.t("polar-adjuster-set-up"));
                    if ui.add_enabled(ready, button).clicked() {
                        self.open_form(&dto);
                    }
                    None
                } else {
                    self.device(ui, &dto, ready, occupied, l)
                }
            })
            .inner;
        self.dto = Some(dto);
        self.send(request)
    }

    fn open_form(&mut self, dto: &PolarAdjusterDto) {
        self.form = Some(Form::new(dto));
        self.ports_wanted = true;
        self.error = None;
    }

    fn setup(
        &mut self,
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        ready: bool,
        l: Language,
    ) -> Option<Request> {
        let form = self.form.as_mut()?;
        let mut kinds: Vec<(PolarAdjusterKind, &str)> = dto
            .available
            .iter()
            .map(|option| (option.kind, kind_name(option, l)))
            .collect();
        kinds.push((PolarAdjusterKind::None, l.t("polar-adjuster-by-hand")));
        Field::new(l.t("polar-adjuster-device")).choice(ui, &mut form.kind, &kinds);
        let chosen = option(dto, form.kind);
        if let Some(chosen) = chosen {
            if chosen.serial && chosen.network {
                ui.horizontal_wrapped(|ui| {
                    ui.radio_value(&mut form.network, false, l.t("polar-adjuster-usb"));
                    ui.radio_value(&mut form.network, true, l.t("polar-adjuster-network"));
                });
            } else {
                form.network = chosen.network;
            }
            if form.network {
                Field::new(l.t("polar-adjuster-address"))
                    .hint(chosen.default_address.as_deref().unwrap_or("192.168.4.1"))
                    .text(ui, &mut form.host);
            } else if chosen.serial {
                port_choice(ui, &mut form.port, self.ports.as_deref(), l);
            }
        }
        let address = form.address(chosen);
        let kind = form.kind;
        let external = kind == PolarAdjusterKind::External;
        if external {
            ui.label(l.t("polar-adjuster-external-hint"));
        }
        let motors = kind != PolarAdjusterKind::None;
        // The other program connects by itself.
        let connect = motors && !external;
        let mut request = None;
        ui.horizontal_wrapped(|ui| {
            let label = if connect {
                l.t("polar-adjuster-save-connect")
            } else {
                l.t("polar-adjuster-save")
            };
            let save = Button::primary(label).loading(self.busy);
            let ready = ready && !self.busy;
            if ui.add_enabled(ready && address.is_some(), save).clicked() {
                request = address.clone().map(|address| {
                    let config = PolarAdjusterConfigRequest {
                        kind,
                        address,
                        automatic: (kind != dto.kind).then_some(motors),
                        settings: None,
                        confirm_move_cap: false,
                    };
                    Request::Configure(Box::new(config), connect)
                });
            }
            if ui
                .add(Button::secondary(l.t("polar-knobs-cancel")))
                .clicked()
            {
                self.form = None;
            }
        });
        if address.is_none() {
            ui.label(l.t("polar-adjuster-address-missing"));
        }
        request
    }

    fn device(
        &mut self,
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        ready: bool,
        occupied: Option<&'static str>,
        l: Language,
    ) -> Option<Request> {
        let name = option(dto, dto.kind).map_or("", |option| kind_name(option, l));
        let external = dto.kind == PolarAdjusterKind::External;
        let mut request = None;
        ui.label(egui::RichText::new(tr!(
            l,
            "polar-adjuster-state",
            name = name,
            state = if external {
                program_words(dto, l)
            } else {
                state_words(dto, l).to_owned()
            }
        )));
        if external {
            ui.label(l.t("polar-adjuster-external-hint"));
        }
        if let Some(error) = &dto.last_error {
            let text = reason_text(error.reason.as_ref(), &error.reason_args, &error.detail, l);
            Banner::new(Severity::Danger, &text).show(ui);
        }
        if let Some(warning) = dto.identity.as_ref().and_then(|id| id.warning.as_deref()) {
            Banner::new(Severity::Info, warning).show(ui);
        }
        if let Some(why) = occupied {
            status_text(ui, Severity::Info, l.t(why));
        }
        let free = ready && !self.busy && occupied.is_none();
        let idle = free && dto.operation.is_none();
        ui.horizontal_wrapped(|ui| {
            let change = Button::secondary(l.t("polar-adjuster-change"));
            if external {
                let stop = Button::danger(l.t("polar-adjuster-stop"));
                if moving(dto) && ui.add_enabled(ready, stop).clicked() {
                    request = Some(Request::Stop);
                }
                if ui.add_enabled(idle, change).clicked() {
                    self.open_form(dto);
                }
            } else if dto.connected {
                // Always possible, whatever the axes do.
                let stop = Button::danger(l.t("polar-adjuster-stop"));
                if moving(dto) && ui.add_enabled(ready, stop).clicked() {
                    request = Some(Request::Stop);
                }
                let off = Button::secondary(l.t("polar-adjuster-disconnect"));
                if ui.add_enabled(idle, off).clicked() {
                    request = Some(Request::Disconnect);
                }
            } else {
                let connecting = dto.operation == Some(PolarAdjusterOperation::Connect);
                let on =
                    Button::primary(l.t("polar-adjuster-connect")).loading(self.busy || connecting);
                if ui.add_enabled(idle, on).clicked() {
                    request = Some(Request::Connect);
                }
                if ui.add_enabled(idle, change).clicked() {
                    self.open_form(dto);
                }
            }
        });
        if dto.connected && !external {
            ui.label(l.t("polar-adjuster-change-blocked"));
        }
        let mut automatic = dto.automatic;
        let check = Check::new(&mut automatic, l.t("polar-adjuster-automatic"));
        if ui.add_enabled(idle, check).changed() {
            request = Some(configure(dto, Some(automatic), None, false));
        }
        if let Some(axis) = Self::gear_hint(ui, dto, idle, l) {
            request = Some(Request::Calibrate(Some(axis)));
        }
        if dto.connected {
            request = self.hand(ui, dto, idle, l).or(request);
        }
        self.settings(ui, dto, idle, l).or(request)
    }

    fn gear_hint(
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        idle: bool,
        l: Language,
    ) -> Option<PolarAdjusterAxis> {
        let mut measure = None;
        for axis in &dto.gear_ratio_missing {
            let text = tr!(l, "polar-adjuster-gear-missing", axis = axis_name(*axis, l));
            let banner = Banner::new(Severity::Warning, &text);
            let banner = if idle && dto.connected {
                banner.action(l.t("polar-adjuster-gear-measure"))
            } else {
                banner
            };
            if banner.show(ui).action {
                measure = Some(*axis);
            }
        }
        measure
    }

    /// Hand moves, the home position and the calibration.
    fn hand(
        &mut self,
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        idle: bool,
        l: Language,
    ) -> Option<Request> {
        let can = dto.capabilities.as_ref()?;
        let mut request = None;
        ui.separator();
        ui.strong(l.t("polar-adjuster-hand"));
        let steps: Vec<(f64, String)> = STEPS
            .into_iter()
            .filter(|step| *step <= can.max_move_arcmin)
            .map(|step| (step, format!("{step:.0}′")))
            .collect();
        let mut step = self
            .step
            .filter(|step| *step <= can.max_move_arcmin)
            .unwrap_or(can.max_move_arcmin.min(5.0));
        ui.horizontal_wrapped(|ui| {
            ui.label(l.t("polar-adjuster-step"));
            for (value, label) in &steps {
                ui.selectable_value(&mut step, *value, label);
            }
        });
        self.step = Some(step);
        let position = dto.status.as_ref().map(|status| status.position);
        egui::Grid::new("polar-adjuster-hand").show(ui, |ui| {
            for axis in [PolarAdjusterAxis::Azimuth, PolarAdjusterAxis::Altitude] {
                ui.label(axis_name(axis, l));
                for (sign, glyph) in arrows(axis) {
                    let amount = l.signed(sign * step, 0);
                    let button = Button::secondary(format!("{amount}′"))
                        .glyph(glyph)
                        .accessible_name(format!("{} {amount}′", axis_name(axis, l)));
                    if ui.add_enabled(idle, button).clicked() {
                        request = Some(Request::Move(PolarAdjusterMoveRequest {
                            axis,
                            arcmin: sign * step,
                        }));
                    }
                }
                if let Some(position) = position {
                    let value = match axis {
                        PolarAdjusterAxis::Azimuth => position.azimuth_arcmin,
                        PolarAdjusterAxis::Altitude => position.altitude_arcmin,
                    };
                    ui.monospace(format!("{}′", l.signed(value, 1)));
                }
                ui.end_row();
            }
        });
        ui.label(l.t("polar-adjuster-direction"));
        if !idle && let Some(why) = blocked(dto, l) {
            ui.label(why);
        }
        let home = dto
            .status
            .as_ref()
            .is_some_and(|status| status.home.is_some());
        ui.horizontal_wrapped(|ui| {
            if can.home {
                let keep = Button::secondary(l.t("polar-adjuster-home-keep"));
                if ui.add_enabled(idle, keep).clicked() {
                    request = Some(Request::SetHome);
                }
                let go = Button::secondary(l.t("polar-adjuster-home-go"));
                if ui.add_enabled(idle && home, go).clicked() {
                    request = Some(Request::GoHome);
                }
            }
            let calibrate = match can.calibration {
                PolarAdjusterCalibration::None => return,
                PolarAdjusterCalibration::Axes => l.t("polar-adjuster-calibrate"),
                PolarAdjusterCalibration::GearRatio => l.t("polar-adjuster-gear-measure"),
            };
            if ui.add_enabled(idle, Button::secondary(calibrate)).clicked() {
                request = Some(Request::Calibrate(None));
            }
        });
        if can.home && !home {
            ui.label(l.t("polar-adjuster-home-none"));
        }
        if can.calibration != PolarAdjusterCalibration::None {
            ui.label(l.t("polar-adjuster-calibrate-needs"));
        }
        request
    }

    fn settings(
        &mut self,
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        idle: bool,
        l: Language,
    ) -> Option<Request> {
        let in_force = dto.settings?;
        let mut draft = self.draft.take().unwrap_or_else(|| Draft::new(&in_force));
        if !draft.changed() {
            draft = Draft::new(&in_force);
        }
        let saved = egui::CollapsingHeader::new(l.t("polar-adjuster-settings"))
            .id_salt("polar-adjuster-settings")
            .show(ui, |ui| draft.show(ui, dto, idle, l))
            .body_returned
            .flatten();
        self.draft = draft.changed().then_some(draft);
        saved.map(|(settings, confirmed)| configure(dto, None, Some(&settings), confirmed))
    }

    /// What the motors do in the running alignment.
    pub(super) fn show_alignment(
        &mut self,
        ui: &mut egui::Ui,
        step: Option<&PolarAdjusterStepEvent>,
        ready: bool,
        l: Language,
    ) -> Option<Request> {
        let step = step?;
        let mut stop = false;
        ui.horizontal_wrapped(|ui| {
            let severity = if step.automatic {
                Severity::Info
            } else {
                Severity::Warning
            };
            status_text(ui, severity, step_text(step, l));
            if step.automatic {
                let button = Button::danger(l.t("polar-adjuster-stop"));
                stop = ui.add_enabled(ready, button).clicked();
            }
        });
        if !step.automatic && step.outcome != PolarAdjusterOutcome::Finished {
            ui.label(l.t("polar-adjuster-by-hand-now"));
        }
        self.send(stop.then_some(Request::Stop))
    }

    #[cfg(test)]
    pub(super) fn set_test(&mut self, dto: PolarAdjusterDto) {
        self.dto = Some(Box::new(dto));
        self.next_load = Some(Instant::now() + Duration::from_secs(3600));
    }
}

fn port_choice(ui: &mut egui::Ui, port: &mut String, ports: Option<&[SerialPortDto]>, l: Language) {
    let Some(ports) = ports else {
        ui.spinner();
        return;
    };
    let mut names: Vec<(String, String)> = ports
        .iter()
        .map(|port| {
            let what = port.product.as_deref().or(port.manufacturer.as_deref());
            let label = what.map_or_else(
                || port.name.clone(),
                |what| format!("{} ({what})", port.name),
            );
            (port.name.clone(), label)
        })
        .collect();
    // A port that is not plugged in now stays chosen.
    if !port.is_empty() && names.iter().all(|(name, _)| name != port) {
        names.push((port.clone(), port.clone()));
    }
    let options: Vec<(String, &str)> = names
        .iter()
        .map(|(name, label)| (name.clone(), label.as_str()))
        .collect();
    if !options.is_empty() {
        Field::new(l.t("polar-adjuster-port"))
            .hint(l.t("polar-adjuster-port-choose"))
            .choice(ui, port, &options);
        return;
    }
    ui.label(l.t("polar-adjuster-no-ports"));
    // The port can be known without being listed: a udev name, or a container without the list.
    let id = ui.scope_id().with("typed-port");
    let mut typed = ui.data_mut(|data| data.get_temp::<String>(id).unwrap_or_default());
    let field = Field::new(l.t("polar-adjuster-port")).text(ui, &mut typed);
    if field.lost_focus() && !typed.trim().is_empty() {
        typed.trim().clone_into(port);
        typed.clear();
    }
    ui.data_mut(|data| data.insert_temp(id, typed));
}

fn arrows(axis: PolarAdjusterAxis) -> [(f64, Glyph); 2] {
    match axis {
        PolarAdjusterAxis::Azimuth => [(-1.0, Glyph::ArrowLeft), (1.0, Glyph::ArrowRight)],
        PolarAdjusterAxis::Altitude => [(-1.0, Glyph::ArrowDown), (1.0, Glyph::ArrowUp)],
    }
}

fn configure(
    dto: &PolarAdjusterDto,
    automatic: Option<bool>,
    settings: Option<&PolarAdjusterSettings>,
    confirm_move_cap: bool,
) -> Request {
    let request = PolarAdjusterConfigRequest {
        kind: dto.kind,
        address: dto.address.clone(),
        automatic,
        settings: settings.copied(),
        confirm_move_cap,
    };
    Request::Configure(Box::new(request), false)
}

fn moving(dto: &PolarAdjusterDto) -> bool {
    dto.status.as_ref().is_some_and(|status| status.moving)
        || dto
            .operation
            .is_some_and(|operation| operation != PolarAdjusterOperation::Connect)
}

fn state_words(dto: &PolarAdjusterDto, l: Language) -> &'static str {
    match dto.operation {
        Some(PolarAdjusterOperation::Connect) => l.t("polar-adjuster-connecting"),
        Some(PolarAdjusterOperation::Move) => l.t("polar-adjuster-moving"),
        Some(PolarAdjusterOperation::Home) => l.t("polar-adjuster-homing"),
        Some(PolarAdjusterOperation::Calibrate) => l.t("polar-adjuster-calibrating"),
        Some(PolarAdjusterOperation::Align) => l.t("polar-adjuster-aligning"),
        None if !dto.connected => l.t("polar-adjuster-offline"),
        None if moving(dto) => l.t("polar-adjuster-moving"),
        None => l.t("polar-adjuster-idle"),
    }
}

/// The state of the program that moves the axes, with its own words.
fn program_words(dto: &PolarAdjusterDto, l: Language) -> String {
    let Some(program) = &dto.controller else {
        return l.t("polar-adjuster-external-waiting").to_owned();
    };
    let name = program.name.as_str();
    let state = if dto.operation == Some(PolarAdjusterOperation::Align) {
        tr!(l, "polar-adjuster-external-aligning", name = name)
    } else if program.ready {
        tr!(l, "polar-adjuster-external-ready", name = name)
    } else {
        tr!(l, "polar-adjuster-external-not-ready", name = name)
    };
    match &program.detail {
        Some(detail) => format!("{state} ({detail})"),
        None => state,
    }
}

fn blocked(dto: &PolarAdjusterDto, l: Language) -> Option<&'static str> {
    dto.operation?;
    Some(l.t("polar-adjuster-blocked"))
}

/// One sentence about the latest step of the motors.
fn step_text(step: &PolarAdjusterStepEvent, l: Language) -> String {
    let why = || match step.reason.as_deref() {
        Some("within-tolerance") => l.t("polar-adjuster-why-tolerance").to_owned(),
        Some("no-useful-move") => l.t("polar-adjuster-why-no-move").to_owned(),
        Some("unstable") => l.t("polar-adjuster-why-unstable").to_owned(),
        Some("near-east-west") => l.t("polar-adjuster-why-east-west").to_owned(),
        _ => reason_text(
            step.reason.as_ref(),
            &step.reason_args,
            step.detail.as_deref().unwrap_or_default(),
            l,
        ),
    };
    match step.outcome {
        PolarAdjusterOutcome::Started => l.t("polar-adjuster-step-started").to_owned(),
        PolarAdjusterOutcome::Moved => match (step.azimuth_arcmin, step.altitude_arcmin) {
            // The first moves only show how the axes react, so the error may grow.
            (Some(azimuth), Some(altitude)) if step.probe => tr!(
                l,
                "polar-adjuster-step-probe",
                azimuth = l.signed(azimuth, 1),
                altitude = l.signed(altitude, 1)
            ),
            (Some(azimuth), Some(altitude)) => tr!(
                l,
                "polar-adjuster-step-moved",
                azimuth = l.signed(azimuth, 1),
                altitude = l.signed(altitude, 1)
            ),
            _ => l.t("polar-adjuster-step-moved-some").to_owned(),
        },
        PolarAdjusterOutcome::Held => tr!(l, "polar-adjuster-step-held", why = why()),
        PolarAdjusterOutcome::Skipped => tr!(l, "polar-adjuster-step-skipped", why = why()),
        PolarAdjusterOutcome::Failed => tr!(l, "polar-adjuster-step-failed", why = why()),
        PolarAdjusterOutcome::Stopped => l.t("polar-adjuster-step-stopped").to_owned(),
        PolarAdjusterOutcome::Finished => l.t("polar-adjuster-step-finished").to_owned(),
    }
}
