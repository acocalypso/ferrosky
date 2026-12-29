// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The operator-confirmed end-of-session checklist.

use crate::guiding_controls;
use crate::theme::{
    self,
    components::{Banner, Button, Chip, Dialog, DialogSize, Severity, Status, dialog_actions},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    CameraStateDto, CoverStateDto, DeviceKindDto, DeviceSummaryDto, DevicesSummaryDto, Job,
    JobListQuery, JobState, ProblemCode, ShutterStateDto, Uuid, WarmingRequest,
};
use std::sync::Arc;
use std::time::Duration;

// Camera warm-up can use the full one-hour profile ramp.
const STEP_TIMEOUT: Duration = Duration::from_mins(61);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    StopGuiding,
    Park,
    WarmCamera,
    WarmGuideCamera,
    CloseCover,
    CloseShutter,
    Disconnect,
}

impl Step {
    fn label(self, language: Language) -> &'static str {
        match self {
            Self::StopGuiding => language.t("guiding-stop-guiding"),
            Self::Park => language.t("session-park-mount"),
            Self::WarmCamera => language.t("session-warm-main-camera"),
            Self::WarmGuideCamera => language.t("session-warm-guide-camera"),
            Self::CloseCover => language.t("session-close-cover"),
            Self::CloseShutter => language.t("session-close-dome-shutter"),
            Self::Disconnect => language.t("session-disconnect-equipment"),
        }
    }

    fn required_device(self) -> Option<DeviceKindDto> {
        match self {
            Self::Park => Some(DeviceKindDto::Mount),
            Self::WarmCamera => Some(DeviceKindDto::Camera),
            Self::WarmGuideCamera => Some(DeviceKindDto::GuideCamera),
            Self::CloseCover => Some(DeviceKindDto::FlatDevice),
            Self::CloseShutter => Some(DeviceKindDto::Dome),
            Self::StopGuiding | Self::Disconnect => None,
        }
    }

    async fn start(self, client: &Client, plan: &Plan) -> Result<Option<Job>, Failure> {
        plan.verify(client, self).await?;
        if self != Self::StopGuiding && guider_running(client).await? {
            return Err(Failure::Guiding);
        }
        let job = match self {
            Self::StopGuiding => {
                if guider_running(client).await? {
                    idle(client).await?;
                    client
                        .guider_stop()
                        .await
                        .map_err(|error| Failure::start(&error))?;
                }
                return Ok(None);
            }
            Self::Park => {
                let mount = client.mount_state().await?;
                if !mount.connected {
                    return Err(Failure::DeviceLost);
                }
                if mount.status.is_some_and(|status| status.at_park) {
                    return Ok(None);
                }
                idle(client).await?;
                client
                    .mount_park()
                    .await
                    .map_err(|error| Failure::start(&error))?
            }
            Self::WarmCamera | Self::WarmGuideCamera => {
                let kind = if self == Self::WarmCamera {
                    DeviceKindDto::Camera
                } else {
                    DeviceKindDto::GuideCamera
                };
                let camera: CameraStateDto = client.device_state(kind).await?;
                if !camera.connected {
                    return Err(Failure::DeviceLost);
                }
                if !needs_warming(&camera) {
                    return Ok(None);
                }
                idle(client).await?;
                let request = WarmingRequest::default();
                if self == Self::WarmCamera {
                    client
                        .camera_warming(&request)
                        .await
                        .map_err(|error| Failure::start(&error))?
                } else {
                    client
                        .guide_camera_warming(&request)
                        .await
                        .map_err(|error| Failure::start(&error))?
                }
            }
            Self::CloseCover => {
                let flat = client.flat_device_state().await?;
                if !flat.connected {
                    return Err(Failure::DeviceLost);
                }
                if flat
                    .status
                    .is_some_and(|status| status.cover == Some(CoverStateDto::Closed))
                {
                    return Ok(None);
                }
                idle(client).await?;
                client
                    .flat_cover_close()
                    .await
                    .map_err(|error| Failure::start(&error))?
            }
            Self::CloseShutter => {
                let mount_configured =
                    plan.devices.mount.connected || plan.devices.mount.device_id.is_some();
                return close_shutter(client, mount_configured).await;
            }
            Self::Disconnect => {
                idle(client).await?;
                client
                    .disconnect_profile_equipment()
                    .await
                    .map_err(|error| Failure::start(&error))?
            }
        };
        Ok(Some(job))
    }
}

async fn close_shutter(client: &Client, mount_configured: bool) -> Result<Option<Job>, Failure> {
    let dome = client.dome_state().await?;
    if !dome.connected {
        return Err(Failure::DeviceLost);
    }
    if dome
        .status
        .as_ref()
        .is_some_and(|status| status.shutter == Some(ShutterStateDto::Closed))
    {
        return Ok(None);
    }
    if mount_configured
        && !client
            .mount_state()
            .await?
            .status
            .is_some_and(|status| status.at_park)
    {
        return Err(Failure::NotParked);
    }
    idle(client).await?;
    if dome.status.as_ref().is_some_and(|status| status.following) {
        client
            .dome_following(false)
            .await
            .map_err(|error| Failure::start(&error))?;
    }
    client
        .dome_shutter_close()
        .await
        .map(Some)
        .map_err(|error| Failure::start(&error))
}

async fn guider_running(client: &Client) -> Result<bool, ClientError> {
    Ok(guiding_controls::is_active(
        client.guider_state().await?.state,
    ))
}

async fn can_warm(client: &Client, kind: DeviceKindDto) -> Result<bool, ClientError> {
    let camera: CameraStateDto = client.device_state(kind).await?;
    Ok(camera.connected && needs_warming(&camera))
}

fn needs_warming(camera: &CameraStateDto) -> bool {
    camera
        .capabilities
        .as_ref()
        .is_some_and(|caps| caps.can_set_temperature)
        && camera
            .status
            .as_ref()
            .is_none_or(|status| status.cooler_on != Some(false))
}

fn slots(devices: &DevicesSummaryDto) -> [&DeviceSummaryDto; 12] {
    [
        &devices.camera,
        &devices.guide_camera,
        &devices.mount,
        &devices.focuser,
        &devices.filter_wheel,
        &devices.rotator,
        &devices.dome,
        &devices.flat_device,
        &devices.guider,
        &devices.safety_monitor,
        &devices.switch,
        &devices.weather,
    ]
}

struct Plan {
    profile: Uuid,
    devices: DevicesSummaryDto,
    steps: Vec<Step>,
}

impl Plan {
    async fn load(client: &Client) -> Result<Self, ClientError> {
        let (profile, devices) = tokio::try_join!(client.active_profile(), client.devices())?;
        let mut steps = Vec::new();
        if devices.guider.connected {
            steps.push(Step::StopGuiding);
        }
        if devices.mount.connected {
            steps.push(Step::Park);
        }
        if devices.camera.connected && can_warm(client, DeviceKindDto::Camera).await? {
            steps.push(Step::WarmCamera);
        }
        if devices.guide_camera.connected && can_warm(client, DeviceKindDto::GuideCamera).await? {
            steps.push(Step::WarmGuideCamera);
        }
        if devices.flat_device.connected
            && client
                .flat_device_state()
                .await?
                .capabilities
                .is_some_and(|caps| caps.can_set_cover)
        {
            steps.push(Step::CloseCover);
        }
        if devices.dome.connected
            && client
                .dome_state()
                .await?
                .capabilities
                .is_some_and(|caps| caps.can_set_shutter)
        {
            steps.push(Step::CloseShutter);
        }
        if slots(&devices).into_iter().any(|slot| slot.connected) {
            steps.push(Step::Disconnect);
        }
        Ok(Self {
            profile: profile.id,
            devices,
            steps,
        })
    }

    async fn verify(&self, client: &Client, step: Step) -> Result<(), Failure> {
        let (profile, devices) = tokio::try_join!(client.active_profile(), client.devices())?;
        let same =
            slots(&self.devices)
                .into_iter()
                .zip(slots(&devices))
                .all(|(original, current)| {
                    !current.connected
                        || (original.connected && original.device_id == current.device_id)
                });
        if profile.id != self.profile || !same {
            return Err(Failure::RigChanged);
        }
        if let Some(kind) = step.required_device()
            && !slots(&devices)
                .into_iter()
                .any(|slot| slot.kind == kind && slot.connected)
        {
            return Err(Failure::DeviceLost);
        }
        Ok(())
    }
}

async fn active_jobs(client: &Client, state: JobState) -> Result<bool, ClientError> {
    let query = JobListQuery {
        state: Some(state),
        limit: Some(5),
        ..JobListQuery::default()
    };
    // A dome that follows the mount rests while the mount is parked and gives way to every step.
    let jobs = client.jobs(&query).await?.items;
    Ok(jobs
        .iter()
        .any(|job| !matches!(job.kind.as_str(), "dome.follow" | "dome.synchronize")))
}

async fn idle(client: &Client) -> Result<(), Failure> {
    // Sample queued before running so a queued job cannot disappear between the two reads
    // just because it started. The daemon still arbitrates each device command's resources.
    if active_jobs(client, JobState::Queued).await?
        || active_jobs(client, JobState::Running).await?
        || client.imaging_state().await?.busy
    {
        return Err(Failure::Busy);
    }
    Ok(())
}

#[derive(Debug)]
enum Failure {
    Busy,
    RigChanged,
    Guiding,
    DeviceLost,
    NotParked,
    Request(String),
    Job(String),
    Wait { id: Uuid, message: String },
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        Self::Request(crate::i18n::client_error_text(&error))
    }
}

impl Failure {
    fn start(error: &ClientError) -> Self {
        match error.code() {
            Some(ProblemCode::ResourceBusy | ProblemCode::SequenceRunning) => Self::Busy,
            Some(
                ProblemCode::Unauthenticated | ProblemCode::Forbidden | ProblemCode::Unavailable,
            )
            | None => Self::Request(crate::i18n::client_error_text(error)),
            Some(_) => Self::Job(crate::i18n::client_error_text(error)),
        }
    }
    fn text(&self, language: Language) -> &str {
        match self {
            Self::Busy => language.t("session-wait-active-work-finish-stop-it-then"),
            Self::RigChanged => language.t("session-profile-connected-equipment-changed"),
            Self::Guiding => language.t("session-stop-guiding-before-continuing"),
            Self::DeviceLost => language.t("session-device-disconnected-reconnect-it-retry"),
            Self::NotParked => language.t("session-mount-must-report-that-it-parked-before"),
            Self::Request(message) | Self::Job(message) | Self::Wait { message, .. } => message,
        }
    }

    fn can_skip(&self) -> bool {
        matches!(self, Self::DeviceLost | Self::NotParked | Self::Job(_))
    }
}

#[derive(Clone)]
enum Command {
    Load,
    Start(Step, Arc<Plan>),
    Resume(Uuid),
}

/// One operation scheduled by the dialog.
pub(crate) struct Request {
    ticket: Uuid,
    command: Command,
}

/// The result of one operation, associated with its originating checklist.
pub(crate) struct Update {
    ticket: Uuid,
    result: Result<Outcome, Failure>,
}

enum Outcome {
    Plan(Arc<Plan>),
    Done,
}

impl Request {
    /// Fetch current hardware or run one checklist step through the public daemon API.
    pub(crate) async fn execute(self, client: &Client) -> Update {
        let result = match self.command {
            Command::Load => Plan::load(client)
                .await
                .map(|plan| Outcome::Plan(Arc::new(plan)))
                .map_err(Failure::from),
            Command::Start(step, plan) => match step.start(client, &plan).await {
                Ok(Some(job)) if job.state.is_terminal() => finished(&job),
                Ok(Some(job)) => wait(client, job.id).await,
                Ok(None) => Ok(Outcome::Done),
                Err(error) => Err(error),
            },
            Command::Resume(id) => wait(client, id).await,
        };
        Update {
            ticket: self.ticket,
            result,
        }
    }
}

fn finished(job: &Job) -> Result<Outcome, Failure> {
    job_result::<serde_json::Value>(job)
        .map(|_| Outcome::Done)
        .map_err(|error| Failure::Job(crate::i18n::client_error_text(&error)))
}

async fn wait(client: &Client, id: Uuid) -> Result<Outcome, Failure> {
    let job = client
        .wait_job(id, STEP_TIMEOUT)
        .await
        .map_err(|error| Failure::Wait {
            id,
            message: crate::i18n::client_error_text(&error),
        })?;
    finished(&job)
}

enum Phase {
    Queued(Command),
    Waiting,
    Confirm,
    Failed(Failure),
    Complete,
}

struct Checklist {
    ticket: Uuid,
    plan: Option<Arc<Plan>>,
    next: usize,
    skipped: Vec<Step>,
    phase: Phase,
}

impl Checklist {
    fn advance(&mut self, skipped: bool) {
        if let Some(step) = self.step() {
            if skipped {
                self.skipped.push(step);
            }
            self.next += 1;
        }
        self.phase = self
            .step()
            .map_or(Phase::Complete, |_| Phase::Queued(self.command()));
    }

    fn step(&self) -> Option<Step> {
        self.plan.as_ref()?.steps.get(self.next).copied()
    }

    fn command(&self) -> Command {
        match (self.step(), &self.plan) {
            (Some(step), Some(plan)) => Command::Start(step, Arc::clone(plan)),
            _ => Command::Load,
        }
    }

    fn retry(&mut self) {
        let cmd = if let Phase::Failed(Failure::Wait { id, .. }) = &self.phase {
            Command::Resume(*id)
        } else {
            self.command()
        };
        self.phase = Phase::Queued(cmd);
    }

    fn request(&mut self) -> Option<Request> {
        let Phase::Queued(command) = &self.phase else {
            return None;
        };
        let request = Request {
            ticket: self.ticket,
            command: command.clone(),
        };
        self.phase = Phase::Waiting;
        Some(request)
    }
}

/// The window-local End session dialog and its sequential workflow.
#[derive(Default)]
pub(crate) struct Panel {
    checklist: Option<Checklist>,
}

impl Panel {
    /// Show a new checklist. Actions wait for an explicit Start.
    pub(crate) fn open(&mut self) {
        if !self.is_open() {
            self.checklist = Some(Checklist {
                ticket: Uuid::now_v7(),
                plan: None,
                next: 0,
                skipped: Vec::new(),
                phase: Phase::Queued(Command::Load),
            });
        }
    }

    /// Whether the dialog owns a visible checklist.
    pub(crate) fn is_open(&self) -> bool {
        self.checklist.is_some()
    }

    /// Close the dialog on a connection change. Late replies cannot advance a new checklist.
    pub(crate) fn reset(&mut self) {
        self.checklist = None;
    }

    /// Apply a daemon reply. Finished steps queue exactly one following operation.
    pub(crate) fn update(&mut self, update: Update) {
        let Some(checklist) = self
            .checklist
            .as_mut()
            .filter(|item| item.ticket == update.ticket)
        else {
            return;
        };
        match update.result {
            Ok(Outcome::Plan(plan)) => {
                checklist.phase = if plan.steps.is_empty() {
                    Phase::Complete
                } else {
                    Phase::Confirm
                };
                checklist.plan = Some(plan);
            }
            Ok(Outcome::Done) => checklist.advance(false),
            Err(error) => checklist.phase = Phase::Failed(error),
        }
    }

    /// Draw the dialog and hand off its next action when the daemon is reachable.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        connected: bool,
    ) -> Option<Request> {
        let checklist = self.checklist.as_mut()?;
        let response = Dialog::new(
            "end-session",
            DialogSize::Medium,
            language.t("session-end-session"),
        )
        .show(ctx, |ui, first| {
            draw(ui, checklist, language, connected, first)
        });
        if response.close_requested || response.inner == Action::Close {
            self.reset();
            return None;
        }
        match response.inner {
            Action::Proceed => checklist.retry(),
            Action::Skip => checklist.advance(true),
            Action::None | Action::Close => {}
        }
        if connected { checklist.request() } else { None }
    }
}

#[derive(PartialEq, Eq)]
enum Action {
    None,
    Proceed,
    Skip,
    Close,
}

fn draw(
    ui: &mut egui::Ui,
    checklist: &Checklist,
    language: Language,
    connected: bool,
    first: bool,
) -> Action {
    let tokens = theme::tokens(ui.ctx());
    egui::ScrollArea::vertical()
        .max_height(steps_height(ui.ctx()))
        .show(ui, |ui| draw_steps(ui, checklist, language, connected));
    ui.add_space(tokens.space.stack);
    actions(ui, checklist, language, connected, first)
}

/// Height for a list of steps that leaves room for the dialog title, padding and two rows of recovery
/// actions at field density.
pub(crate) fn steps_height(ctx: &egui::Context) -> f32 {
    let tokens = theme::tokens(ctx);
    let available = ctx.content_rect().height()
        - crate::shell::top_bar::inset(ctx)
        - tokens.text.title
        - 2.0 * tokens.size.control_height
        - 4.0 * tokens.space.region;
    available.max(tokens.size.control_height)
}

fn draw_steps(ui: &mut egui::Ui, checklist: &Checklist, language: Language, connected: bool) {
    let tokens = theme::tokens(ui.ctx());
    let space = tokens.space;
    draw_problem(ui, checklist, language, connected);
    if let Some(plan) = &checklist.plan {
        for (index, step) in plan.steps.iter().enumerate() {
            let (status, state) = if checklist.skipped.contains(step) {
                (Status::Idle, language.t("sequence-skipped"))
            } else if index < checklist.next {
                (Status::Done, language.t("session-done"))
            } else if index == checklist.next && matches!(checklist.phase, Phase::Waiting) {
                (Status::Running, language.t("sequence-running"))
            } else if index == checklist.next && matches!(checklist.phase, Phase::Failed(_)) {
                (Status::Failed, language.t("session-needs-attention"))
            } else {
                (Status::Idle, language.t("session-pending"))
            };
            ui.horizontal_wrapped(|ui| {
                ui.add(Chip::new(status, state));
                ui.label(step.label(language));
            });
        }
    } else if !matches!(checklist.phase, Phase::Failed(_)) {
        ui.label(language.t("session-checking-connected-equipment"));
    }

    if matches!(checklist.phase, Phase::Complete) {
        let message = if checklist.next == 0 {
            language.t("session-no-connected-equipment")
        } else if checklist.skipped.is_empty() {
            language.t("session-session-ended")
        } else {
            language.t("session-checklist-finished-with-skipped-steps")
        };
        ui.add_space(space.inline);
        ui.label(message);
    } else if checklist.plan.is_some() && matches!(checklist.phase, Phase::Waiting) {
        ui.add_space(space.inline);
        ui.label(language.t("session-closing-checklist-leaves-current-action"));
    }
}

fn draw_problem(ui: &mut egui::Ui, checklist: &Checklist, language: Language, connected: bool) {
    let tokens = theme::tokens(ui.ctx());
    if !connected {
        Banner::new(
            Severity::Warning,
            language.t("session-daemon-unavailable-reconnect-continue"),
        )
        .show(ui);
        ui.add_space(tokens.space.inline);
    }
    if let Phase::Failed(failure) = &checklist.phase {
        egui::ScrollArea::vertical()
            .id_salt("failure-details")
            .max_height(2.0 * tokens.size.control_height)
            .show(ui, |ui| {
                Banner::new(Severity::Danger, failure.text(language)).show(ui)
            });
        ui.add_space(tokens.space.inline);
    }
}

fn actions(
    ui: &mut egui::Ui,
    checklist: &Checklist,
    language: Language,
    connected: bool,
    first: bool,
) -> Action {
    let close = Button::secondary(language.t("sequence-close"));
    if connected && matches!(checklist.phase, Phase::Confirm) {
        let response = dialog_actions(
            ui,
            Button::danger(language.t("session-start-checklist")),
            close,
            first,
        );
        if response.commit.clicked() {
            return Action::Proceed;
        }
        return if response.safe.clicked() {
            Action::Close
        } else {
            Action::None
        };
    }
    ui.horizontal_wrapped(|ui| {
        let close = ui.add(close);
        if first {
            close.request_focus();
        }
        if close.clicked() {
            return Action::Close;
        }
        if let Phase::Failed(failure) = &checklist.phase {
            if ui
                .add_enabled(
                    connected && !matches!(failure, Failure::RigChanged),
                    Button::primary(language.t("session-retry")),
                )
                .clicked()
            {
                return Action::Proceed;
            }
            if checklist.plan.is_some()
                && failure.can_skip()
                && ui
                    .add_enabled(
                        connected,
                        Button::secondary(language.t("session-skip-this-step")),
                    )
                    .clicked()
            {
                return Action::Skip;
            }
        }
        Action::None
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use crate::theme::{Density, Theme};
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_client::ClientConfig;
    use ferrosky_proto::{CaptureRequest, CoolingRequest};
    use ferrosky_sequencer::{Node, SequenceDoc};
    use ferrosky_testkit::daemon::{self, SpawnOptions};
    use serde_json::json;

    #[test]
    fn late_reply_does_not_change_reopened_checklist() {
        let mut panel = Panel::default();
        panel.open();
        let previous = panel.checklist.as_mut().unwrap().request().unwrap().ticket;
        panel.reset();
        panel.open();
        panel.update(Update {
            ticket: previous,
            result: Err(Failure::Busy),
        });
        assert!(matches!(
            panel.checklist.unwrap().phase,
            Phase::Queued(Command::Load)
        ));
    }

    const TEST_WAIT: Duration = Duration::from_secs(30);

    async fn simulator(root: &std::path::Path) -> (daemon::Daemon, Client) {
        let claims = json!(root.join("claims"));
        let options = SpawnOptions {
            port: Some(0),
            deployment: Some(format!(
                "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n"
            )),
            ..SpawnOptions::default()
        };
        let daemon = daemon::spawn(
            daemon::binary().await.unwrap(),
            root,
            "end-session",
            options,
        )
        .await
        .unwrap();
        let client = Client::new(
            ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        )
        .unwrap();
        (daemon, client)
    }

    async fn finish(client: &Client, job: Job) {
        let job = client.wait_job(job.id, TEST_WAIT).await.unwrap();
        assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    }

    async fn stop_owned_job(client: &Client, job: Job) {
        client.cancel_job(job.id).await.unwrap();
        let job = client.wait_job(job.id, TEST_WAIT).await.unwrap();
        assert_eq!(job.state, JobState::Cancelled, "{:?}", job.error);
    }

    async fn assert_active_work_blocks_actions(client: &Client, plan: &Plan) {
        let capture: CaptureRequest = serde_json::from_value(json!({
            "exposureS": 30.0, "save": false, "type": "dark"
        }))
        .unwrap();
        let job = client.capture(&capture, None).await.unwrap();
        assert!(matches!(
            Step::Park.start(client, plan).await,
            Err(Failure::Busy)
        ));
        assert!(matches!(
            Step::Disconnect.start(client, plan).await,
            Err(Failure::Busy)
        ));
        stop_owned_job(client, job).await;

        let mut wait = Node::new("utility.wait");
        wait.params.insert("durationS".into(), json!(30));
        let mut root = Node::new("container.sequential");
        root.items.push(wait);
        client
            .sequencer_load(&SequenceDoc::new(root), None)
            .await
            .unwrap();
        let job = client.sequencer_start(false, None).await.unwrap();
        assert!(matches!(
            Step::Park.start(client, plan).await,
            Err(Failure::Busy)
        ));
        stop_owned_job(client, job).await;
        assert!(!client.mount_state().await.unwrap().status.unwrap().at_park);
    }

    fn retries() -> Checklist {
        Checklist {
            ticket: Uuid::now_v7(),
            plan: None,
            next: 0,
            skipped: Vec::new(),
            phase: Phase::Failed(Failure::Wait {
                id: Uuid::now_v7(),
                message: "timeout".into(),
            }),
        }
    }

    #[test]
    fn retry_after_wait_error_resumes_existing_job() {
        let mut checklist = retries();
        let Phase::Failed(Failure::Wait { id, .. }) = &checklist.phase else {
            unreachable!()
        };
        let job = *id;
        checklist.retry();
        assert!(matches!(checklist.request().unwrap().command, Command::Resume(id) if id == job));
        assert!(checklist.request().is_none());
    }

    fn skip_uses_the_next_step(plan: Arc<Plan>) {
        let mut panel = Panel::default();
        panel.open();
        let checklist = panel.checklist.as_mut().unwrap();
        checklist.plan = Some(plan);
        checklist.phase = Phase::Failed(Failure::Job(
            "The mount returned an error while parking. ".repeat(20),
        ));
        let mut styled = false;
        let mut harness = Harness::builder()
            .with_size([810.0, 550.0])
            .build_ctx_state(
                move |ctx, (panel, request): &mut (Panel, Option<Request>)| {
                    if !styled {
                        theme::configure(ctx, Density::Field, true);
                        Theme::Night.apply(ctx);
                        styled = true;
                        ctx.request_repaint();
                        return;
                    }
                    egui::CentralPanel::default()
                        .show(&mut crate::test_window::root(ctx), |ui| ui.heading("Rig"));
                    if let Some(next) = panel.show(ctx, Language::English, true) {
                        *request = Some(next);
                    }
                },
                (panel, None),
            );
        harness.run();
        if let Some(directory) = std::env::var_os("FERROSKY_RIG_SCREENSHOTS") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            harness
                .render()
                .unwrap()
                .save(directory.join("Night-810x550-end-session-failure.png"))
                .unwrap();
        }
        let skip = harness.get_by_label("Skip this step");
        assert!(skip.rect().bottom() <= 550.0, "{:?}", skip.rect());
        skip.click();
        harness.run();
        let (panel, request) = harness.state();
        assert_eq!(panel.checklist.as_ref().unwrap().skipped, [Step::Park]);
        assert!(matches!(
            request.as_ref().unwrap().command,
            Command::Start(Step::WarmCamera, _)
        ));
    }

    async fn recover_disconnected_mount(client: &Client, panel: &mut Panel) {
        client.disconnect(DeviceKindDto::Mount).await.unwrap();
        let checklist = panel.checklist.as_mut().unwrap();
        let plan = Arc::clone(checklist.plan.as_ref().unwrap());
        checklist.retry();
        let request = checklist.request().unwrap();
        let update = request.execute(client).await;
        assert!(matches!(update.result, Err(Failure::DeviceLost)));
        panel.update(update);
        assert!(panel.checklist.as_mut().unwrap().request().is_none());
        skip_uses_the_next_step(plan);

        client
            .connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), TEST_WAIT)
            .await
            .unwrap();
        client.mount_unpark().await.unwrap();
        let checklist = panel.checklist.as_mut().unwrap();
        checklist.retry();
        assert_eq!(checklist.step(), Some(Step::Park));
    }

    async fn assert_step_effect(client: &Client, step: Step) {
        match step {
            Step::Park => assert!(client.mount_state().await.unwrap().status.unwrap().at_park),
            Step::WarmCamera => assert_eq!(
                client
                    .camera_state()
                    .await
                    .unwrap()
                    .status
                    .unwrap()
                    .cooler_on,
                Some(false),
            ),
            Step::CloseCover => assert_eq!(
                client
                    .flat_device_state()
                    .await
                    .unwrap()
                    .status
                    .unwrap()
                    .cover,
                Some(CoverStateDto::Closed),
            ),
            Step::CloseShutter => {
                let dome = client.dome_state().await.unwrap().status.unwrap();
                assert_eq!(dome.shutter, Some(ShutterStateDto::Closed));
                assert!(!dome.following);
            }
            Step::Disconnect => assert!(
                !slots(&client.devices().await.unwrap())
                    .into_iter()
                    .any(|slot| slot.connected)
            ),
            _ => panic!("unexpected checklist step {step:?}"),
        }
    }

    #[tokio::test]
    async fn parks_warms_closes_and_disconnects_on_the_simulator() {
        let temp = tempfile::tempdir().unwrap();
        let (daemon, client) = simulator(temp.path()).await;
        for (kind, id) in [
            (DeviceKindDto::Camera, "sim:camera"),
            (DeviceKindDto::Mount, "sim:mount"),
            (DeviceKindDto::FlatDevice, "sim:flat-device"),
            (DeviceKindDto::Dome, "sim:dome"),
        ] {
            client
                .connect_and_wait(kind, Some(id), TEST_WAIT)
                .await
                .unwrap();
        }
        client.mount_unpark().await.unwrap();
        let profile = client.active_profile().await.unwrap().id;
        client
            .patch_profile_settings(
                profile,
                &json!({
                    "camera": { "warmingDurationS": 0.0 }
                }),
            )
            .await
            .unwrap();
        let cooling = client
            .camera_cooling(&CoolingRequest {
                target_c: -5.0,
                duration_s: Some(0.0),
            })
            .await
            .unwrap();
        finish(&client, cooling).await;
        let opening = client.flat_cover_open().await.unwrap();
        finish(&client, opening).await;
        let opening = client.dome_shutter_open().await.unwrap();
        finish(&client, opening).await;
        // A dome that follows does not count as work in progress and gives way to the last step.
        client.dome_following(true).await.unwrap();
        let plan = Arc::new(Plan::load(&client).await.unwrap());
        assert_eq!(
            plan.steps,
            [
                Step::Park,
                Step::WarmCamera,
                Step::CloseCover,
                Step::CloseShutter,
                Step::Disconnect
            ]
        );
        assert_active_work_blocks_actions(&client, &plan).await;
        assert!(matches!(
            Step::CloseShutter.start(&client, &plan).await,
            Err(Failure::NotParked)
        ));

        let mut panel = Panel::default();
        panel.open();
        let checklist = panel.checklist.as_mut().unwrap();
        checklist.plan = Some(plan);
        checklist.phase = Phase::Confirm;
        assert!(checklist.request().is_none(), "requires Start");
        recover_disconnected_mount(&client, &mut panel).await;
        loop {
            let checklist = panel.checklist.as_mut().unwrap();
            let Some(request) = checklist.request() else {
                break;
            };
            let step = checklist.step().unwrap();
            let update = request.execute(&client).await;
            assert!(update.result.is_ok(), "{step:?}: {:?}", update.result.err());
            panel.update(update);
            assert_step_effect(&client, step).await;
        }
        assert!(matches!(panel.checklist.unwrap().phase, Phase::Complete));
        daemon.shutdown().await.unwrap();
    }
}
