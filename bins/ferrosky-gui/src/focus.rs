// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Manual focusing, autofocus measurements and Bahtinov mask analysis.

mod curve;
mod inspector;
mod strip;

use crate::devices::focuser;
use crate::i18n::tr;
use crate::network::{self, Snapshot};
use crate::theme::components::{Check, Dialog, DialogSize, Severity, status_text};
use crate::theme::{
    self, Theme,
    components::{Button, Card, Readout},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_autofocus::{
    fit::{FitCurve, FocusFit, FocusPoint},
    mask::MaskResult,
    run::{
        FocusFitEvent, FocusPointEvent, FocusStep, Metric, RunOutcome, RunReport, RunRequest,
        StepStar,
    },
};
use ferrosky_client::{Client, job_result};
use ferrosky_proto::{DeviceKindDto, FocuserStateDto, ProblemCode, Uuid};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(750);
/// Content width from which the Focus view uses three columns.
const WIDE: f32 = 1040.0;

/// A place outside the Focus view that one of its buttons asks the app to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    /// The Rig page of a device slot ("Open Rig" in the empty state).
    Rig(DeviceKindDto),
    /// The autofocus settings of the focuser ("Edit autofocus settings").
    AutofocusSettings,
}

/// One operation issued by the workspace on the daemon connection.
pub(super) struct Request(Task);

enum Task {
    Device(String),
    Manual(focuser::Request),
    Latest,
    Start(RunRequest),
    Observe(Uuid),
    Stop(Uuid),
    Mask(Uuid),
    Previous,
    Preview(Uuid, u16),
    Stars(Uuid, u16),
}

/// A request completion or an autofocus event from the current daemon.
pub(super) struct Update(Change);

enum Change {
    Device(String, Result<Box<FocuserStateDto>, String>),
    Manual(focuser::Request, Result<(), String>),
    Latest(Result<Option<Box<RunReport>>, String>),
    Start(Result<Uuid, String>),
    Observe(Uuid, Result<Observation, String>),
    Stop(Uuid, Result<(), String>),
    Mask(Uuid, Result<MaskResult, String>),
    Point(FocusPointEvent),
    Fit(FocusFitEvent),
    Previous(Result<Option<Box<RunReport>>, String>),
    Preview(Uuid, u16, strip::Preview),
    Stars(Uuid, u16, Vec<StepStar>),
}

enum Observation {
    Active(Option<f64>),
    Finished(Box<RunReport>),
    NoReport(Option<String>),
}

impl Request {
    /// Fetch readings and run long device operations away from the render thread.
    pub(super) async fn execute(self, client: &Client) -> Update {
        Update(match self.0 {
            Task::Device(id) => Change::Device(
                id,
                client
                    .focuser_state()
                    .await
                    .map(Box::new)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Task::Manual(command) => Change::Manual(command, command.execute(client).await),
            Task::Latest => Change::Latest(match client.autofocus_latest().await {
                Ok(report) => Ok(Some(Box::new(report))),
                Err(error) if error.code() == Some(ProblemCode::NotFound) => Ok(None),
                Err(error) => Err(crate::i18n::client_error_text(&error)),
            }),
            Task::Start(request) => Change::Start(
                client
                    .autofocus_start(&request, None)
                    .await
                    .map(|job| job.id)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Task::Observe(id) => Change::Observe(id, observe(client, id).await),
            Task::Stop(id) => Change::Stop(
                id,
                client
                    .cancel_job(id)
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Task::Previous => Change::Previous(
                client
                    .autofocus_reports(None, 2)
                    .await
                    .map(|page| page.items.into_iter().nth(1).map(Box::new))
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            // A missing preview is a normal state: the daemon keeps the last two runs only.
            Task::Preview(run, index) => {
                let preview = match client.autofocus_step_preview(run, index).await {
                    Ok(preview) => network::decode_preview(preview.jpeg)
                        .await
                        .map_or(strip::Preview::Expired, strip::Preview::Decoded),
                    Err(error) if error.problem().is_some_and(|p| p.status == 404) => {
                        strip::Preview::Expired
                    }
                    Err(_) => strip::Preview::Failed(Instant::now()),
                };
                Change::Preview(run, index, preview)
            }
            Task::Stars(run, index) => Change::Stars(
                run,
                index,
                client
                    .autofocus_step_stars(run, index)
                    .await
                    .map_or_else(|_| Vec::new(), |page| page.items),
            ),
            Task::Mask(id) => {
                let result = async {
                    let job = client.analyze_bahtinov(id, None).await?;
                    let finished = client.wait_job(job.id, Duration::from_secs(30)).await?;
                    job_result(&finished)
                }
                .await;
                Change::Mask(
                    id,
                    result.map_err(|error| crate::i18n::client_error_text(&error)),
                )
            }
        })
    }
}

async fn observe(client: &Client, id: Uuid) -> Result<Observation, String> {
    let job = client
        .job(id)
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    if !job.state.is_terminal() {
        return Ok(Observation::Active(job.progress.fraction));
    }
    match client.autofocus_report(id).await {
        Ok(report) => Ok(Observation::Finished(Box::new(report))),
        Err(error) if error.code() == Some(ProblemCode::NotFound) => Ok(Observation::NoReport(
            job.error.map(|problem| crate::i18n::problem_text(&problem)),
        )),
        Err(error) => Err(crate::i18n::client_error_text(&error)),
    }
}

/// Decode the measured points and fitted optimum with the shared event contracts.
pub(super) fn event(topic: &str, data: &serde_json::Value) -> Option<Update> {
    match topic {
        "autofocus.point" => serde_json::from_value(data.clone()).ok().map(Change::Point),
        "autofocus.fit" => serde_json::from_value(data.clone()).ok().map(Change::Fit),
        _ => None,
    }
    .map(Update)
}

/// Data and interlocks already known to the workstation.
#[derive(Clone, Copy)]
pub(super) struct Workspace<'a> {
    pub(super) theme: Theme,
    pub(super) language: Language,
    pub(super) controls: bool,
    pub(super) snapshot: Option<&'a Snapshot>,
}

#[derive(Default)]
enum Sweep {
    #[default]
    Idle,
    Starting,
    Running(Active),
}

struct Active {
    id: Uuid,
    points: Vec<FocusPoint>,
    steps: Vec<FocusStep>,
    curve: Option<FitCurve>,
    fit: Option<FocusFit>,
    progress: Option<f64>,
    stopping: bool,
    pending: bool,
}

impl Active {
    fn new(id: Uuid) -> Self {
        Self {
            id,
            points: Vec::new(),
            steps: Vec::new(),
            curve: None,
            fit: None,
            progress: None,
            stopping: false,
            pending: false,
        }
    }
}

#[derive(Default)]
struct Motion {
    moving: bool,
    halt_pending: bool,
    halt_requested: bool,
    error: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
enum ReportFetch {
    #[default]
    Needed,
    Pending,
    Ready,
}

/// State local to the Focus tab.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent view toggles of one screen"
)]
pub(super) struct Panel {
    focuser: focuser::Panel,
    device_id: Option<String>,
    device: Option<Box<FocuserStateDto>>,
    device_pending: bool,
    device_error: Option<String>,
    next_device: Option<Instant>,
    motion: Motion,
    sweep: Sweep,
    last_seen: Option<Uuid>,
    observed_at: Option<Instant>,
    report: Option<Box<RunReport>>,
    latest: ReportFetch,
    visible: bool,
    sweep_error: Option<String>,
    mask_pending: Option<Uuid>,
    mask: Option<(Uuid, Result<MaskResult, String>)>,
    previews: strip::Previews,
    selected: Option<u16>,
    user_selected: bool,
    hovered: Option<u16>,
    reveal: bool,
    inspector_open: bool,
    show_previous: bool,
    previous: Option<Box<RunReport>>,
    previous_fetch: ReportFetch,
    wanted: Vec<(Uuid, u16)>,
    displayed: Option<Uuid>,
    link: Option<Link>,
}

/// The run on display: the live one, the latest report or the previous report.
struct Shown {
    run: Option<Uuid>,
    steps: Vec<FocusStep>,
    curve: Option<FitCurve>,
    fit: Option<FocusFit>,
    metric: Option<Metric>,
    live: bool,
}

/// A step for a measurement from a daemon that sends no step data.
fn plain_step(index: u16, point: FocusPoint) -> FocusStep {
    FocusStep {
        index,
        position: point.position,
        value: point.value,
        star_count: None,
        hfr_px: None,
        fwhm_px: None,
        exposure_s: 0.0,
        rejected: false,
        preview: None,
    }
}

fn report_steps(report: &RunReport) -> Vec<FocusStep> {
    if report.steps.is_empty() {
        report
            .points
            .iter()
            .enumerate()
            .map(|(index, point)| plain_step(u16::try_from(index).unwrap_or(u16::MAX), *point))
            .collect()
    } else {
        report.steps.clone()
    }
}

/// The step whose position is nearest to `position`.
fn nearest_step(steps: &[FocusStep], position: f64) -> Option<u16> {
    steps
        .iter()
        .min_by(|a, b| {
            (f64::from(a.position) - position)
                .abs()
                .total_cmp(&(f64::from(b.position) - position).abs())
        })
        .map(|step| step.index)
}

impl Panel {
    /// Start a sweep with the profile's exposure, metric and sampling settings.
    pub(super) fn start(&mut self) -> Request {
        self.sweep = Sweep::Starting;
        self.sweep_error = None;
        self.forget_selection();
        Request(Task::Start(RunRequest::default()))
    }

    /// Request visible telemetry and follow any sweep this panel is already tracking.
    pub(super) fn tick(&mut self, snapshot: &Snapshot, visible: bool) -> Vec<Request> {
        let now = Instant::now();
        let mut requests = Vec::new();
        if visible && !self.visible && self.latest == ReportFetch::Ready {
            self.latest = ReportFetch::Needed;
        }
        self.visible = visible;
        if visible {
            self.track_active(snapshot);
            self.poll_device(snapshot, now, &mut requests);
            if self.latest == ReportFetch::Needed && matches!(self.sweep, Sweep::Idle) {
                self.latest = ReportFetch::Pending;
                requests.push(Request(Task::Latest));
            }
        }
        if let Sweep::Running(run) = &mut self.sweep
            && !run.pending
            && self.observed_at.is_none_or(|at| now >= at)
        {
            run.pending = true;
            self.observed_at = Some(now + REFRESH);
            requests.push(Request(Task::Observe(run.id)));
        }
        if visible {
            self.request_previews(&mut requests);
        }
        requests
    }

    /// Fetch the previews of the tiles on screen and the stars of the selected step.
    fn request_previews(&mut self, requests: &mut Vec<Request>) {
        for (run, index) in std::mem::take(&mut self.wanted) {
            if self.previews.in_flight() >= strip::IN_FLIGHT {
                break;
            }
            if matches!(
                self.previews.state(run, index),
                None | Some(strip::Preview::Failed(_))
            ) {
                self.previews.mark_loading(run, index);
                requests.push(Request(Task::Preview(run, index)));
            }
        }
        let shown = self.shown();
        if let Some(run) = shown.run
            && let Some(index) = self.selected
            && shown
                .steps
                .iter()
                .any(|step| step.index == index && step.preview.is_some())
            && !matches!(
                self.previews.state(run, index),
                Some(strip::Preview::Expired)
            )
            && self.previews.stars(run, index).is_none()
        {
            self.previews.mark_stars_loading(run, index);
            requests.push(Request(Task::Stars(run, index)));
        }
        if self.show_previous
            && self.previous_fetch == ReportFetch::Needed
            && matches!(self.sweep, Sweep::Idle)
        {
            self.previous_fetch = ReportFetch::Pending;
            requests.push(Request(Task::Previous));
        }
    }

    fn poll_device(&mut self, snapshot: &Snapshot, now: Instant, requests: &mut Vec<Request>) {
        let focuser = &snapshot.devices.focuser;
        let id = focuser
            .connected
            .then(|| focuser.device_id.clone().unwrap_or_default());
        if id != self.device_id {
            self.device_id = id;
            self.focuser = focuser::Panel::default();
            self.device = None;
            self.device_pending = false;
            self.device_error = None;
            self.next_device = None;
        }
        if !self.device_pending
            && self.next_device.is_none_or(|at| now >= at)
            && let Some(id) = &self.device_id
        {
            self.device_pending = true;
            self.next_device = Some(now + REFRESH);
            requests.push(Request(Task::Device(id.clone())));
        }
    }

    fn track_active(&mut self, snapshot: &Snapshot) {
        if matches!(self.sweep, Sweep::Idle)
            && let Some(job) = snapshot.jobs.iter().find(|job| {
                job.kind == "autofocus.run"
                    && !job.state.is_terminal()
                    && Some(job.id) != self.last_seen
            })
        {
            self.begin_observing(job.id);
        }
    }

    fn begin_observing(&mut self, id: Uuid) {
        self.sweep = Sweep::Running(Active::new(id));
        self.observed_at = None;
        self.sweep_error = None;
        self.forget_selection();
        self.previews.keep_newest(id);
    }

    fn forget_selection(&mut self) {
        self.selected = None;
        self.user_selected = false;
        self.hovered = None;
        self.inspector_open = false;
        self.show_previous = false;
        self.previous = None;
        self.previous_fetch = ReportFetch::Needed;
    }

    /// The run on display.
    fn shown(&self) -> Shown {
        match &self.sweep {
            Sweep::Running(run) => Shown {
                run: Some(run.id),
                steps: run.steps.clone(),
                curve: run.curve.clone(),
                fit: run.fit,
                metric: run
                    .steps
                    .iter()
                    .any(|step| step.hfr_px.is_some())
                    .then_some(Metric::Hfr),
                live: true,
            },
            Sweep::Idle | Sweep::Starting => {
                let report = if self.show_previous {
                    self.previous.as_deref()
                } else {
                    self.report.as_deref()
                };
                report.map_or(
                    Shown {
                        run: None,
                        steps: Vec::new(),
                        curve: None,
                        fit: None,
                        metric: None,
                        live: false,
                    },
                    |report| Shown {
                        run: Some(report.id),
                        steps: report_steps(report),
                        curve: report.curve.clone(),
                        fit: report.fit,
                        metric: Some(report.options.metric),
                        live: false,
                    },
                )
            }
        }
    }

    fn select(&mut self, index: u16, by_user: bool) {
        self.selected = Some(index);
        self.user_selected |= by_user;
        self.reveal = true;
    }

    fn select_default(&mut self, shown: &Shown) {
        if !self.user_selected {
            self.selected = shown
                .fit
                .and_then(|fit| nearest_step(&shown.steps, fit.position))
                .or_else(|| shown.steps.last().map(|step| step.index));
            self.reveal = self.selected.is_some();
        }
    }

    /// Apply a response or event after the workstation validates the connection generation.
    pub(super) fn apply(&mut self, update: Update) {
        match update.0 {
            Change::Device(id, result) if self.device_id.as_deref() == Some(id.as_str()) => {
                self.device_pending = false;
                match result {
                    Ok(device) => {
                        self.device = Some(device);
                        self.device_error = None;
                    }
                    Err(error) => self.device_error = Some(error),
                }
            }
            Change::Manual(command, result) => self.complete_manual(command, result),
            Change::Latest(result) => {
                self.latest = ReportFetch::Ready;
                if matches!(self.sweep, Sweep::Idle) {
                    match result {
                        Ok(Some(report))
                            if self
                                .report
                                .as_ref()
                                .is_none_or(|current| report.started_at >= current.started_at) =>
                        {
                            self.report = Some(report);
                            self.sweep_error = None;
                        }
                        Ok(_) => {}
                        Err(error) => self.sweep_error = Some(error),
                    }
                }
            }
            Change::Start(result) => match result {
                Ok(id) => self.begin_observing(id),
                Err(error) => {
                    self.sweep = Sweep::Idle;
                    self.sweep_error = Some(error);
                }
            },
            Change::Observe(id, result) => self.apply_observation(id, result),
            Change::Stop(id, result) => {
                if let Sweep::Running(run) = &mut self.sweep
                    && run.id == id
                    && let Err(error) = result
                {
                    run.stopping = false;
                    self.sweep_error = Some(error);
                }
            }
            Change::Mask(id, result) if self.mask_pending == Some(id) => {
                self.mask_pending = None;
                self.mask = Some((id, result));
            }
            Change::Point(event) => {
                if let Sweep::Running(run) = &mut self.sweep
                    && run.id == event.run_id
                {
                    let next = u16::try_from(run.points.len()).unwrap_or(u16::MAX);
                    let step = event.step.unwrap_or_else(|| plain_step(next, event.point));
                    let index = step.index;
                    run.points.push(event.point);
                    run.steps.push(step);
                    if !self.user_selected {
                        self.select(index, false);
                    }
                }
            }
            Change::Fit(event) => {
                if let Sweep::Running(run) = &mut self.sweep
                    && run.id == event.run_id
                {
                    run.fit = Some(event.fit);
                    run.curve = event.curve;
                }
            }
            Change::Previous(result) => {
                self.previous_fetch = ReportFetch::Ready;
                match result {
                    Ok(report) => self.previous = report,
                    Err(error) => self.sweep_error = Some(error),
                }
                if let Some(report) = &self.previous {
                    self.previews.keep_newest(report.id);
                }
            }
            Change::Preview(run, index, preview) => self.previews.set(run, index, preview),
            Change::Stars(run, index, stars) => self.previews.set_stars(run, index, stars),
            Change::Device(..) | Change::Mask(..) => {}
        }
    }

    fn apply_observation(&mut self, id: Uuid, result: Result<Observation, String>) {
        let Sweep::Running(run) = &mut self.sweep else {
            return;
        };
        if run.id != id {
            return;
        }
        run.pending = false;
        match result {
            Ok(Observation::Active(progress)) => {
                run.progress = progress;
            }
            Ok(Observation::Finished(report)) => {
                self.last_seen = Some(id);
                self.report = Some(report);
                self.sweep = Sweep::Idle;
                self.sweep_error = None;
                self.next_device = None;
                let shown = self.shown();
                self.select_default(&shown);
            }
            Ok(Observation::NoReport(error)) => {
                self.last_seen = Some(id);
                self.report = None;
                self.sweep = Sweep::Idle;
                self.sweep_error = error;
            }
            Err(error) => self.sweep_error = Some(error),
        }
    }

    fn complete_manual(&mut self, command: focuser::Request, result: Result<(), String>) {
        if command == focuser::Request::Halt {
            self.motion.halt_pending = false;
            if result.is_err() {
                self.motion.halt_requested = false;
                self.motion.error = result.err();
            }
        } else {
            self.motion.moving = false;
            if !self.motion.halt_requested {
                self.motion.error = result.err();
            }
        }
        self.next_device = None;
    }

    fn manual_request(&mut self, command: focuser::Request) -> Request {
        self.motion.error = None;
        self.next_device = None;
        if command == focuser::Request::Halt {
            self.motion.halt_pending = true;
            self.motion.halt_requested = true;
        } else {
            self.motion.moving = true;
            self.motion.halt_requested = false;
        }
        Request(Task::Manual(command))
    }

    /// Present the Focus workspace and return the selected command, if any.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, workspace: Workspace<'_>) -> Option<Request> {
        let focus_ready = self.device.as_ref().is_some_and(|device| {
            device.connected && device.status.as_ref().is_some_and(|status| !status.moving)
        });
        let camera_ready = workspace
            .snapshot
            .is_some_and(|snapshot| snapshot.devices.camera.connected && !snapshot.imaging.busy);
        let fresh = self.device_error.is_none();
        let occupied = workspace.snapshot.and_then(Snapshot::occupied);
        let can_start = workspace.controls
            && fresh
            && focus_ready
            && camera_ready
            && !self.motion.moving
            && occupied.is_none();
        let missing_devices = workspace.snapshot.is_none_or(|snapshot| {
            !(snapshot.devices.camera.connected && snapshot.devices.focuser.connected)
        });
        // Why the run cannot start, as one line below the button.
        let imaging = workspace
            .snapshot
            .is_some_and(|snapshot| snapshot.imaging.busy);
        let moving = self.motion.moving
            || self
                .device
                .as_ref()
                .and_then(|device| device.status.as_ref())
                .is_some_and(|status| status.moving);
        let why = if can_start || !workspace.controls {
            None
        } else if missing_devices {
            Some("focus-connect-devices")
        } else if occupied.is_some() {
            occupied
        } else if imaging {
            Some("focus-why-camera-busy")
        } else if moving {
            Some("focus-why-moving")
        } else {
            Some("focus-why-unread")
        }
        .map(|id| workspace.language.t(id));
        let tokens = theme::tokens(ui.ctx());
        let shown = self.shown();
        self.sync_displayed(&shown);
        let idle_ready =
            workspace.controls && fresh && matches!(self.sweep, Sweep::Idle) && !self.motion.moving;
        let wide = ui.available_width() >= WIDE;
        let mut command = None;
        let mut moved = None;
        if wide {
            let gap = crate::theme::space(ui).stack;
            let left = tokens.size.device_list_width;
            let right = tokens.size.side_panel_width;
            // The plot needs room: the inspector gives way before the main column does.
            let spacing = ui.spacing().item_spacing.x;
            let total = ui.available_width() - left - 2.0 * (gap + 2.0 * spacing);
            let main = (total - right).max(tokens.size.live_min_width * 0.75);
            let right = (total - main).clamp(tokens.size.thumb * 2.0, right);
            ui.horizontal_top(|ui| {
                command = column(ui, left, |ui| {
                    let run =
                        self.run_card(ui, &workspace, can_start, (missing_devices, why), false);
                    ui.add_space(crate::theme::space(ui).inline);
                    let other = self.side_blocks(ui, &workspace, fresh);
                    other.or(run)
                });
                ui.add_space(gap);
                column(ui, main, |ui| self.results(ui, &workspace, &shown, false));
                ui.add_space(gap);
                let right = right.min(ui.available_width());
                moved = column(ui, right, |ui| {
                    self.inspector(ui, &workspace, &shown, idle_ready, false)
                });
            });
        } else {
            // The curve and the strip come first; once a run exists the Run card is one row.
            let folded = self.has_run();
            let run = self.run_card(ui, &workspace, can_start, (missing_devices, why), folded);
            ui.add_space(crate::theme::space(ui).inline);
            self.results(ui, &workspace, &shown, true);
            ui.add_space(crate::theme::space(ui).inline);
            if folded
                && ui
                    .add(Button::secondary(
                        workspace.language.t("focus-edit-settings"),
                    ))
                    .clicked()
            {
                self.link = Some(Link::AutofocusSettings);
            }
            let other = self.side_blocks(ui, &workspace, fresh);
            command = other.or(run);
            if self.inspector_open && self.selected.is_some() {
                moved = self.inspector_dialog(ui.ctx(), &workspace, &shown, idle_ready);
            }
        }
        if let Some(position) = moved {
            self.inspector_open = false;
            return Some(self.manual_request(focuser::Request::MoveTo(position)));
        }
        command
    }

    fn sync_displayed(&mut self, shown: &Shown) {
        if self.displayed == shown.run {
            return;
        }
        self.displayed = shown.run;
        if let Some(run) = shown.run {
            self.previews.keep_newest(run);
        }
        if !shown.live {
            self.user_selected = false;
            self.select_default(shown);
        }
    }

    /// The run card: start or stop, progress and errors.
    fn run_card(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace<'_>,
        can_start: bool,
        (missing_devices, why): (bool, Option<&'static str>),
        folded: bool,
    ) -> Option<Request> {
        let l = workspace.language;
        if folded {
            // One header row: title, start or stop, and the settings summary.
            return ui
                .horizontal_wrapped(|ui| {
                    theme::components::title(
                        ui,
                        theme::components::TitleLevel::Section,
                        l.t("focus-autofocus"),
                    );
                    let request = self.run_controls(ui, l, can_start, why);
                    self.settings_summary(ui, l);
                    self.open_rig_button(ui, workspace, missing_devices);
                    request
                })
                .inner;
        }
        Card::new()
            .title(l.t("focus-autofocus"))
            .fill_width()
            .show(ui, |ui| {
                let request = self.run_controls(ui, l, can_start, why);
                self.settings_summary(ui, l);
                if ui
                    .add(Button::secondary(l.t("focus-edit-settings")))
                    .clicked()
                {
                    self.link = Some(Link::AutofocusSettings);
                }
                self.open_rig_button(ui, workspace, missing_devices);
                request
            })
            .inner
    }

    /// "Open Rig" on the missing device, when the camera or the focuser is not connected.
    fn open_rig_button(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>, missing: bool) {
        if !missing {
            return;
        }
        let kind = workspace
            .snapshot
            .map_or(DeviceKindDto::Camera, |snapshot| {
                if snapshot.devices.camera.connected {
                    DeviceKindDto::Focuser
                } else {
                    DeviceKindDto::Camera
                }
            });
        if ui
            .add(Button::secondary(workspace.language.t("focus-open-rig")))
            .clicked()
        {
            self.link = Some(Link::Rig(kind));
        }
    }

    /// A run is running, or a report is on display.
    fn has_run(&self) -> bool {
        !matches!(self.sweep, Sweep::Idle) || self.report.is_some()
    }

    /// A button asked the app to open another place.
    pub(super) fn take_link(&mut self) -> Option<Link> {
        self.link.take()
    }

    /// The manual focuser block, its errors and the Bahtinov card.
    fn side_blocks(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace<'_>,
        fresh: bool,
    ) -> Option<Request> {
        let l = workspace.language;
        let manual_enabled =
            workspace.controls && fresh && matches!(self.sweep, Sweep::Idle) && !self.motion.moving;
        let has_focuser = workspace
            .snapshot
            .is_some_and(|snapshot| snapshot.devices.focuser.connected);
        let halt =
            workspace.controls && matches!(self.sweep, Sweep::Idle) && !self.motion.halt_pending;
        let manual = has_focuser
            .then(|| {
                self.focuser
                    .show(ui, self.device.as_deref(), l, manual_enabled, halt)
            })
            .flatten();
        if self.device_pending && self.device.is_none() {
            ui.weak(l.t("focus-reading-focuser"));
        }
        error_text(ui, self.device_error.as_deref());
        error_text(ui, self.motion.error.as_deref());
        ui.add_space(crate::theme::space(ui).inline);
        let latest = workspace
            .snapshot
            .and_then(|snapshot| snapshot.imaging.last_image_id);
        let mask = Card::new()
            .title(l.t("focus-bahtinov-mask"))
            .fill_width()
            .show(ui, |ui| self.bahtinov(ui, l, workspace.controls, latest));
        if let Some(command) = manual {
            return Some(self.manual_request(command));
        }
        mask.inner
    }

    /// Step size, samples, exposure and filter of the run on display.
    fn settings_summary(&self, ui: &mut egui::Ui, l: Language) {
        let report = if self.show_previous {
            self.previous.as_deref()
        } else {
            self.report.as_deref()
        };
        let Some(report) = report.filter(|_| matches!(self.sweep, Sweep::Idle)) else {
            return;
        };
        let exposure = report.steps.first().map_or(0.0, |step| step.exposure_s);
        let mut text = tr!(
            l,
            "focus-summary",
            step = report.options.step_size,
            samples = report.options.samples,
            exposure = l.decimal(exposure, 2)
        );
        if let Some(filter) = &report.filter {
            text.push_str(", ");
            text.push_str(&tr!(l, "focus-summary-filter", filter = filter.as_str()));
        }
        ui.label(egui::RichText::new(text).monospace().small());
    }

    /// Start, stop, progress and the hint that devices are missing.
    fn run_controls(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        can_start: bool,
        why: Option<&str>,
    ) -> Option<Request> {
        let request = match &mut self.sweep {
            Sweep::Idle => {
                let start = ui
                    .add_enabled(can_start, Button::primary(l.t("focus-run-autofocus")))
                    .clicked();
                if let Some(why) = why {
                    ui.weak(why);
                }
                if start { Some(self.start()) } else { None }
            }
            Sweep::Starting => {
                ui.add(Button::primary(l.t("focus-starting-autofocus")).loading(true));
                None
            }
            Sweep::Running(run) => {
                let stop = ui
                    .add_enabled(
                        !run.stopping,
                        Button::danger(if run.stopping {
                            l.t("focus-stopping-autofocus")
                        } else {
                            l.t("focus-stop-autofocus")
                        }),
                    )
                    .clicked();
                if let Some(fraction) = run.progress {
                    crate::theme::components::progress(ui, fraction as f32, None);
                }
                stop.then(|| {
                    run.stopping = true;
                    Request(Task::Stop(run.id))
                })
            }
        };
        error_text(ui, self.sweep_error.as_deref());
        request
    }

    /// Outcome, curve, details row and step strip.
    fn results(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace<'_>,
        shown: &Shown,
        compact: bool,
    ) {
        let l = workspace.language;
        self.result_summary(ui, l, shown);
        let output = curve::Curve {
            language: l,
            theme: workspace.theme,
            steps: &shown.steps,
            fitted: shown.curve.as_ref(),
            fit: shown.fit,
            metric: shown.metric,
            selected: self.selected,
            highlighted: self.hovered,
        }
        .show(ui);
        match &self.sweep {
            Sweep::Running(run) if run.points.is_empty() => {
                ui.weak(l.t("focus-waiting-first-measurement"));
            }
            Sweep::Idle if shown.steps.is_empty() && self.latest == ReportFetch::Pending => {
                ui.weak(l.t("focus-loading-report"));
            }
            Sweep::Idle if shown.steps.is_empty() && self.report.is_none() => {
                ui.weak(l.t("focus-no-measurements"));
            }
            _ => {}
        }
        let mut hovered = output.hovered;
        let mut clicked = output.clicked;
        if !shown.steps.is_empty() {
            // The individual tiles already announce their step number. On a
            // short screen give that heading's space back to the star images.
            if !crate::shell::rail::short_window(ui.ctx(), &theme::tokens(ui.ctx())) {
                ui.add_space(crate::theme::space(ui).inline);
                theme::components::title(
                    ui,
                    theme::components::TitleLevel::Section,
                    l.t("focus-steps-title"),
                );
            }
            let strip = strip::Strip {
                language: l,
                run: shown.run,
                steps: &shown.steps,
                selected: self.selected,
                highlighted: self.hovered,
                scrolling: compact,
                reveal: std::mem::take(&mut self.reveal),
            }
            .show(ui, &mut self.previews, shown.metric == Some(Metric::Hfr));
            hovered = hovered.or(strip.hovered);
            clicked = clicked.or(strip.clicked);
            if let Some(index) = strip.focused
                && Some(index) != self.selected
            {
                self.select(index, true);
                self.reveal = false;
            }
            self.wanted = shown.run.map_or_else(Vec::new, |run| {
                strip.wanted.iter().map(|index| (run, *index)).collect()
            });
            if shown.run.is_some_and(|run| {
                shown.steps.iter().any(|step| {
                    step.preview.is_some()
                        && matches!(
                            self.previews.state(run, step.index),
                            Some(strip::Preview::Expired)
                        )
                })
            }) {
                strip::expired_note(ui, l);
            }
        }
        if !shown.live
            && let Some(fit) = shown.fit
        {
            self.details(ui, l, fit);
        }
        self.hovered = hovered;
        if let Some(index) = clicked {
            self.select(index, true);
            self.inspector_open = compact;
        }
        self.previous_toggle(ui, l);
    }

    fn result_summary(&self, ui: &mut egui::Ui, l: Language, shown: &Shown) {
        if matches!(self.sweep, Sweep::Idle)
            && let Some(report) = if self.show_previous {
                self.previous.as_deref()
            } else {
                self.report.as_deref()
            }
        {
            if let Some(fit) = shown.fit
                && matches!(report.outcome, RunOutcome::Succeeded)
            {
                ui.horizontal_wrapped(|ui| {
                    show_outcome(ui, l, report);
                    ui.separator();
                    ui.label(l.t("focus-fitted-optimum"));
                    ui.monospace(format!("{:.0}", fit.position));
                    ui.monospace(format!("R² {}", l.decimal(fit.r_squared, 3)));
                });
            } else {
                show_outcome(ui, l, report);
            }
        }
    }

    /// Start and final position, optimum value and fit quality of a finished run.
    fn details(&self, ui: &mut egui::Ui, l: Language, fit: FocusFit) {
        let report = if self.show_previous {
            self.previous.as_deref()
        } else {
            self.report.as_deref()
        };
        ui.horizontal_wrapped(|ui| {
            if let Some(report) = report {
                ui.add(
                    Readout::new(
                        l.t("focus-start-position"),
                        &report.original_position.to_string(),
                    )
                    .unit(l.t("focus-steps")),
                );
                if let Some(end) = report.final_position {
                    ui.add(
                        Readout::new(l.t("focus-final-position"), &end.to_string())
                            .unit(l.t("focus-steps")),
                    );
                }
            }
            ui.add(
                Readout::new(
                    l.t("focus-estimated-optimum"),
                    &format!("{:.0}", fit.position),
                )
                .unit(l.t("focus-steps")),
            );
            ui.add(Readout::new(
                l.t("focus-optimum-value"),
                &l.decimal(fit.value, 3),
            ));
            ui.add(Readout::new(l.t("focus-fit-quality"), &l.decimal(fit.r_squared, 3)).unit("R2"));
        });
    }

    /// The toggle that shows the report before the latest one.
    fn previous_toggle(&mut self, ui: &mut egui::Ui, l: Language) {
        if !matches!(self.sweep, Sweep::Idle) || self.report.is_none() {
            return;
        }
        let before = self.show_previous;
        let mut value = before;
        ui.add(Check::new(&mut value, l.t("focus-previous-run")));
        self.show_previous = value;
        if self.show_previous {
            match self.previous_fetch {
                ReportFetch::Ready if self.previous.is_none() => {
                    ui.weak(l.t("focus-no-previous-run"));
                }
                ReportFetch::Ready => {}
                _ => {
                    ui.weak(l.t("focus-previous-loading"));
                }
            }
        }
    }

    /// The selected step on the right, or in the dialog of a compact window.
    fn inspector(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace<'_>,
        shown: &Shown,
        can_move: bool,
        titled: bool,
    ) -> Option<i64> {
        let step = self
            .selected
            .and_then(|index| shown.steps.iter().find(|step| step.index == index));
        let neighbours = (self.neighbour(shown, -1), self.neighbour(shown, 1));
        let output = inspector::Inspector {
            language: workspace.language,
            run: shown.run,
            step,
            can_move,
            titled,
            neighbours,
        }
        .show(ui, &mut self.previews);
        if let Some(index) = output.select {
            self.select(index, true);
        }
        output.move_to
    }

    fn inspector_dialog(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace<'_>,
        shown: &Shown,
        can_move: bool,
    ) -> Option<i64> {
        let l = workspace.language;
        let number = self.selected.map_or(0, |index| u32::from(index) + 1);
        let mut moved = None;
        let title = tr!(l, "focus-inspector-title", number = number);
        let response = Dialog::new("focus-inspector", DialogSize::Large, &title).form(
            ctx,
            l.t("equipment-close"),
            |ui| {
                ui.input(|input| {
                    let step = i32::from(input.key_pressed(egui::Key::ArrowRight))
                        - i32::from(input.key_pressed(egui::Key::ArrowLeft));
                    (step != 0).then_some(step)
                })
                .and_then(|step| self.neighbour(shown, step))
                .into_iter()
                .for_each(|index| self.select(index, true));
                moved = self.inspector(ui, workspace, shown, can_move, true);
            },
        );
        if response.close_requested {
            self.inspector_open = false;
        }
        moved
    }

    /// The step beside the selected one in position order.
    fn neighbour(&self, shown: &Shown, direction: i32) -> Option<u16> {
        let mut sorted: Vec<&FocusStep> = shown.steps.iter().collect();
        sorted.sort_by_key(|step| step.position);
        let at = sorted
            .iter()
            .position(|step| Some(step.index) == self.selected)?;
        let to = if direction < 0 {
            at.checked_sub(1)?
        } else {
            at + 1
        };
        sorted.get(to).map(|step| step.index)
    }

    fn bahtinov(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        controls: bool,
        latest: Option<Uuid>,
    ) -> Option<Request> {
        let l = language;
        let analyze = ui
            .add_enabled(
                controls && latest.is_some(),
                Button::secondary(l.t("focus-analyze-latest")).loading(self.mask_pending.is_some()),
            )
            .clicked();
        if let Some(id) = latest.filter(|_| analyze) {
            self.mask_pending = Some(id);
            self.mask = None;
            return Some(Request(Task::Mask(id)));
        }
        if let Some((id, result)) = &self.mask
            && latest == Some(*id)
        {
            match result {
                Ok(mask) => {
                    ui.add(
                        Readout::new(
                            l.t("focus-signed-error"),
                            &language.signed(mask.signed_offset_px, 2),
                        )
                        .unit("px"),
                    );
                    ui.weak(l.t("focus-adjust-toward-zero"));
                }
                Err(error) => {
                    error_text(ui, Some(error));
                    ui.weak(l.t("focus-mask-retry-hint"));
                }
            }
            return None;
        }
        ui.weak(l.t("focus-mask-hint"));
        None
    }

    /// Every tile has its preview and the selected step has its stars.
    #[cfg(test)]
    pub(super) fn previews_loaded(&self) -> bool {
        let shown = self.shown();
        let Some(run) = shown.run else {
            return false;
        };
        shown.steps.iter().all(|step| {
            step.preview.is_none()
                || matches!(
                    self.previews.state(run, step.index),
                    Some(strip::Preview::Decoded(_) | strip::Preview::Ready(_))
                )
        }) && self
            .selected
            .is_none_or(|index| matches!(self.previews.stars(run, index), Some(Some(_))))
    }

    /// Forget the textures, which belong to the egui context that made them.
    #[cfg(test)]
    pub(super) fn clear_previews_for_test(&mut self) {
        self.previews.clear();
    }

    /// Open the inspector dialog of the selected step, as a click in a compact window does.
    #[cfg(test)]
    pub(super) fn open_inspector_for_test(&mut self) {
        self.inspector_open = true;
    }

    #[cfg(test)]
    pub(super) fn report(&self) -> Option<&RunReport> {
        self.report.as_deref()
    }
}

fn error_text(ui: &mut egui::Ui, error: Option<&str>) {
    if let Some(error) = error {
        let color = theme::tokens(ui.ctx()).color.danger;
        ui.colored_label(color, error);
    }
}

/// The outcome of a finished run in words, with where the focuser ended up.
fn show_outcome(ui: &mut egui::Ui, language: Language, report: &RunReport) {
    let l = language;
    match &report.outcome {
        RunOutcome::Succeeded => {
            ui.label(l.t("focus-autofocus-complete"));
        }
        RunOutcome::Cancelled => {
            ui.label(l.t("focus-autofocus-stopped"));
        }
        RunOutcome::Failed { message } => {
            error_text(
                ui,
                Some(&tr!(
                    l,
                    "focus-autofocus-failed",
                    message = message.as_str()
                )),
            );
        }
    }
    if !matches!(report.outcome, RunOutcome::Succeeded) {
        let start = report.original_position;
        match report.final_position {
            Some(end) if end == start && report.restoration_error.is_none() => {
                ui.label(tr!(l, "focus-back-at-start", start = start));
            }
            end => {
                let text = match end {
                    Some(end) => tr!(l, "focus-start-final", start = start, end = end),
                    None => tr!(l, "focus-start-final-unknown", start = start),
                };
                status_text(ui, Severity::Warning, text);
            }
        }
    }
    if let Some(error) = &report.restoration_error {
        error_text(
            ui,
            Some(&tr!(l, "focus-restore-failed", error = error.as_str())),
        );
    }
}

/// A column of fixed width in a row of columns.
fn column<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            // Content wraps inside the column instead of widening it: the columns to the
            // right start where this one ends and must keep their share of the window.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            add(ui)
        },
    )
    .inner
}

#[cfg(test)]
mod tests;

// The testkit's 320 by 240 sensor needs enough bright stars for a short HFR sweep.
#[cfg(test)]
pub(super) const SIMULATOR_SKY: &str = "[sim.sky]\nstarDensityPerSqDeg=6000.0\nlimitingMag=10.0\n";

#[cfg(test)]
pub(super) fn simulator_settings() -> RunRequest {
    use ferrosky_autofocus::{fit::FitMethod, run::RunOptions};

    RunRequest {
        exposure_s: Some(0.25),
        initial_position: Some(50_000),
        options: Some(RunOptions {
            step_size: 120,
            samples: 7,
            metric: Metric::Hfr,
            fit: FitMethod::Quadratic,
            min_r_squared: 0.8,
            ..RunOptions::default()
        }),
        ..RunRequest::default()
    }
}
