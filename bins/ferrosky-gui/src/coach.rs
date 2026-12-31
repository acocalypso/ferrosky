// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guiding Coach view (Guiding area): start a coach session, follow its steps, apply the
//! suggested setting changes, browse past reports and live hints, and inspect what the guide
//! algorithms have learned (with a way to forget the periodic error).
//!
//! All calls run off the UI thread; results come back as [`Update`]s. The panel refreshes
//! itself every two seconds while the view is open and immediately on coach events.

mod texts;

use crate::i18n::tr;
use crate::theme::components::status_text;
use crate::theme::components::{
    Banner, Button, Card, Chip, Readout, Severity, Status, TitleLevel, title,
};
use crate::theme::{Palette, Theme, tokens};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{
    CoachActionsRequest, CoachFindingDto, CoachHistoryQuery, CoachReportDto, CoachStartRequest,
    CoachStartResultDto, CoachStatusDto, GuideAlgorithmStateDto, GuideAlgorithmsDto, Timestamp,
};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Refresh period while the view is open.
const POLL: Duration = Duration::from_secs(2);

/// Reports requested for the history list.
const HISTORY: u32 = 20;

/// An API failure, kept as data until it is shown so the text follows the interface language.
/// The common refusals get a hint; the rest keeps the server's or client's message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ApiError {
    /// 409: the request conflicts with the current state.
    Busy(String),
    /// 501: the active guider does not offer it.
    Unsupported(String),
    /// 404.
    NotFound(String),
    /// 422: invalid values.
    Rejected(String),
    /// The daemon did not answer.
    Unreachable(String),
    /// Any other failure, with its own message.
    Other(String),
}

impl ApiError {
    /// Classify a client error.
    pub(super) fn new(error: &ClientError) -> Self {
        if let Some(problem) = error.problem() {
            let detail = crate::i18n::problem_text(problem);
            return match problem.status {
                409 => Self::Busy(detail),
                501 => Self::Unsupported(detail),
                404 => Self::NotFound(detail),
                422 => Self::Rejected(detail),
                _ => Self::Other(error.to_string()),
            };
        }
        match error {
            ClientError::Http(_) | ClientError::Timeout => Self::Unreachable(error.to_string()),
            _ => Self::Other(error.to_string()),
        }
    }

    /// The one-line text in `language`.
    pub(super) fn text(&self, language: Language) -> String {
        match self {
            Self::Busy(detail) => tr!(language, "coach-error-busy", detail = detail.as_str()),
            Self::Unsupported(detail) => {
                tr!(
                    language,
                    "coach-error-unsupported",
                    detail = detail.as_str()
                )
            }
            Self::NotFound(detail) => {
                tr!(language, "coach-error-not-found", detail = detail.as_str())
            }
            Self::Rejected(detail) => {
                tr!(language, "coach-error-rejected", detail = detail.as_str())
            }
            Self::Unreachable(error) => {
                tr!(language, "coach-error-unreachable", error = error.as_str())
            }
            Self::Other(message) => message.clone(),
        }
    }
}

/// A friendly one-line English text for an API error. Transitional: callers that can keep the
/// error until render time use [`ApiError`] and show it in the interface language.
pub(super) fn friendly_error(error: &ClientError) -> String {
    ApiError::new(error).text(Language::English)
}

/// `MM-DD HH:MM` of a timestamp in the time zone of this computer.
pub(super) fn stamp(t: Timestamp) -> String {
    crate::platform::local_time(t.0, "%m-%d %H:%M")
}

fn severity_chip(severity: &str, language: Language) -> Chip<'static> {
    let (status, label) = match severity {
        "good" => (Status::Done, language.t("coach-severity-good")),
        "warning" => (Status::NeedsYou, language.t("coach-severity-warning")),
        "problem" => (Status::Failed, language.t("coach-severity-problem")),
        _ => (Status::Idle, language.t("coach-severity-info")),
    };
    Chip::new(status, label)
}

/// Name of a coach step (`CameraCheck`, ...); unknown names stay as sent.
fn step_name(name: &str, language: Language) -> &str {
    match name {
        "CameraCheck" | "Camera check" => language.t("coach-step-camera-check"),
        "Calibrating" => language.t("coach-step-calibrating"),
        "Drift" => language.t("coach-step-drift"),
        "MountResponse" | "Mount response" => language.t("coach-step-mount-response"),
        "Trials" => language.t("coach-step-trials"),
        "Report" => language.t("coach-step-report"),
        "Live" => language.t("coach-step-live"),
        other => other,
    }
}

/// State of a step or trial (`Pending`, `Running`, ...); unknown states stay as sent.
fn state_name(state: &str, language: Language) -> &str {
    match state {
        "Pending" => language.t("coach-state-pending"),
        "Running" => language.t("coach-state-running"),
        "Settling" => language.t("coach-state-settling"),
        "Done" => language.t("coach-state-done"),
        "Skipped" => language.t("coach-state-skipped"),
        "Failed" => language.t("coach-state-failed"),
        other => other,
    }
}

/// Phase of a learning algorithm or of its periodic error model.
fn phase_name(phase: &str, language: Language) -> &str {
    match phase {
        "Learning" => language.t("coach-phase-learning"),
        "Adapted" => language.t("coach-phase-adapted"),
        "Off" => language.t("coach-phase-off"),
        "Ready" => language.t("coach-phase-ready"),
        "Predicting" => language.t("coach-phase-predicting"),
        "Negligible" => language.t("coach-phase-negligible"),
        other => other,
    }
}

/// Dec guide direction of the drift mode.
fn direction_name(direction: &str, language: Language) -> &str {
    match direction {
        "North" => language.t("coach-direction-north"),
        "South" => language.t("coach-direction-south"),
        "Both" => language.t("coach-direction-both"),
        other => other,
    }
}

/// Grade of a coach report.
fn grade_name(grade: &str, language: Language) -> &str {
    match grade {
        "excellent" => language.t("coach-grade-excellent"),
        "good" => language.t("coach-grade-good"),
        "fair" => language.t("coach-grade-fair"),
        "poor" => language.t("coach-grade-poor"),
        "unknown" => language.t("coach-grade-unknown"),
        other => other,
    }
}

/// Kind of a coach trial.
fn trial_kind(kind: &str, language: Language) -> &str {
    match kind {
        "current" => language.t("coach-trial-current"),
        "suggestion" => language.t("coach-trial-suggestion"),
        "variant" => language.t("coach-trial-variant"),
        "exposure" => language.t("coach-trial-exposure"),
        "currentRepeat" => language.t("coach-trial-current-repeat"),
        other => other,
    }
}

/// Progress as a whole percent, clamped to 0..=100.
#[allow(clippy::cast_sign_loss, reason = "the value is clamped to 0..=100")]
fn percent(progress: f64) -> u32 {
    (progress.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// `m:ss` of a number of seconds.
#[allow(clippy::cast_sign_loss, reason = "negative values are clamped to 0")]
fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// The session's failure or interruption reason in the interface language.
fn status_message(status: &CoachStatusDto, language: Language) -> Option<String> {
    texts::localized(
        language,
        status.message_code.as_deref(),
        &status.message_parameters,
        status.message.as_deref(),
    )
}

/// The text of a finding or live hint; the daemon's English for unknown codes.
fn finding_text(finding: &CoachFindingDto, language: Language) -> String {
    texts::coach_text(language, &finding.code, &finding.parameters)
        .unwrap_or_else(|| finding.message.clone())
}

/// One-line summary of the session state.
fn status_line(status: &CoachStatusDto, language: Language) -> String {
    match status.phase.as_str() {
        "Running" => {
            let step = status.step.as_deref().map_or_else(
                || language.t("coach-status-starting"),
                |step| step_name(step, language),
            );
            tr!(
                language,
                "coach-status-running",
                step = step,
                percent = percent(status.progress),
                elapsed = clock(status.elapsed_seconds),
                total = clock(status.estimated_total_seconds),
            )
        }
        "Complete" => language.t("coach-status-complete").to_owned(),
        "Cancelled" => language.t("coach-status-cancelled").to_owned(),
        "Failed" => tr!(
            language,
            "coach-status-failed",
            reason = status_message(status, language)
                .unwrap_or_else(|| language.t("coach-status-unknown-reason").to_owned()),
        ),
        _ => language.t("coach-status-none").to_owned(),
    }
}

/// An error shown in the banner of the view.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Problem {
    Api(ApiError),
    /// The daemon refused to start a session, with its reason.
    NotStarted {
        code: Option<String>,
        params: std::collections::BTreeMap<String, serde_json::Value>,
        message: Option<String>,
    },
}

impl Problem {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Api(error) => error.text(language),
            Self::NotStarted {
                code,
                params,
                message,
            } => tr!(
                language,
                "coach-not-started",
                reason = texts::localized(language, code.as_deref(), params, message.as_deref())
                    .unwrap_or_else(|| language.t("coach-refused").to_owned()),
            ),
        }
    }
}

/// A success message of the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Started,
    Applied(usize),
    Forgotten,
}

impl Notice {
    fn text(self, language: Language) -> String {
        match self {
            Self::Started => language.t("coach-started").to_owned(),
            Self::Applied(count) => tr!(language, "coach-applied", count = count),
            Self::Forgotten => language.t("coach-forgotten").to_owned(),
        }
    }
}

/// Finding ids that can be applied (they carry setting changes that are not applied yet).
fn applicable(findings: &[CoachFindingDto]) -> Vec<&CoachFindingDto> {
    findings
        .iter()
        .filter(|f| !f.applied && !f.changes.is_empty())
        .collect()
}

/// Form state of the start options.
#[allow(clippy::struct_excessive_bools, reason = "one checkbox per option")]
struct StartForm {
    camera_check: bool,
    drift: bool,
    mount_response: bool,
    trials: bool,
    frames: i32,
    drift_seconds: f64,
    trial_seconds: f64,
    repeat_baseline: bool,
    exposure_trial: bool,
    allow_calibration: bool,
}

impl Default for StartForm {
    fn default() -> Self {
        Self {
            camera_check: true,
            drift: true,
            mount_response: true,
            trials: true,
            frames: 5,
            drift_seconds: 180.0,
            trial_seconds: 120.0,
            repeat_baseline: true,
            exposure_trial: true,
            allow_calibration: true,
        }
    }
}

impl StartForm {
    fn request(&self) -> CoachStartRequest {
        let steps: Vec<String> = [
            (self.camera_check, "CameraCheck"),
            (self.drift, "Drift"),
            (self.mount_response, "MountResponse"),
            (self.trials, "Trials"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name.to_owned())
        .collect();
        CoachStartRequest {
            steps: if steps.len() == 4 { None } else { Some(steps) },
            exposure_seconds: None,
            gains: None,
            frames_per_combination: Some(self.frames),
            drift_seconds: Some(self.drift_seconds),
            trial_seconds: Some(self.trial_seconds),
            repeat_baseline: Some(self.repeat_baseline),
            exposure_trial: Some(self.exposure_trial),
            allow_calibration: Some(self.allow_calibration),
        }
    }

    fn any_step(&self) -> bool {
        self.camera_check || self.drift || self.mount_response || self.trials
    }
}

pub(super) enum Request {
    /// Status, hints and algorithm state.
    Refresh,
    History,
    Start(CoachStartRequest),
    Skip,
    Cancel,
    Apply(Vec<String>),
    Dismiss(String),
    ForgetPeriodicError,
}

/// Result of one refresh round; each part can fail on its own (e.g. algorithms with PHD2).
pub(super) struct Refreshed {
    status: Result<CoachStatusDto, ApiError>,
    hints: Result<Vec<CoachFindingDto>, ApiError>,
    algorithms: Result<GuideAlgorithmsDto, ApiError>,
}

pub(super) enum Update {
    Refreshed(Box<Refreshed>),
    History(Result<Vec<CoachReportDto>, ApiError>),
    Started(Result<CoachStartResultDto, ApiError>),
    Status(Result<CoachStatusDto, ApiError>),
    Applied(Result<usize, ApiError>),
    Dismissed(Result<(), ApiError>),
    Forgotten(Result<(), ApiError>),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        let text = |e: ClientError| ApiError::new(&e);
        match self {
            Self::Refresh => {
                let (status, hints, algorithms) = futures::join!(
                    client.guider_coach(),
                    client.guider_coach_hints(),
                    client.guider_algorithms()
                );
                Update::Refreshed(Box::new(Refreshed {
                    status: status.map_err(text),
                    hints: hints.map_err(text),
                    algorithms: algorithms.map_err(text),
                }))
            }
            Self::History => Update::History(
                client
                    .guider_coach_history(&CoachHistoryQuery { max: Some(HISTORY) })
                    .await
                    .map_err(text),
            ),
            Self::Start(request) => {
                Update::Started(client.guider_start_coach(&request).await.map_err(text))
            }
            Self::Skip => Update::Status(client.guider_coach_skip().await.map_err(text)),
            Self::Cancel => Update::Status(client.guider_coach_cancel().await.map_err(text)),
            Self::Apply(ids) => {
                let count = ids.len();
                let result = client
                    .guider_coach_actions(&CoachActionsRequest { ids })
                    .await;
                Update::Applied(result.map(|()| count).map_err(text))
            }
            Self::Dismiss(id) => {
                Update::Dismissed(client.guider_dismiss_hint(&id).await.map_err(text))
            }
            Self::ForgetPeriodicError => {
                Update::Forgotten(client.guider_forget_periodic_error().await.map_err(text))
            }
        }
    }
}

/// State of the coach view.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent request flags, as in the other panels"
)]
pub(super) struct Panel {
    status: Option<CoachStatusDto>,
    hints: Vec<CoachFindingDto>,
    algorithms: Option<GuideAlgorithmsDto>,
    algorithms_error: Option<ApiError>,
    history: Vec<CoachReportDto>,
    history_loaded: bool,
    /// The coach could not be read.
    unread: Option<Problem>,
    /// The last action was refused; stays until the next one.
    error: Option<Problem>,
    notice: Option<Notice>,
    form: StartForm,
    selected: BTreeSet<String>,
    busy: bool,
    refreshing: bool,
    history_pending: bool,
    /// When a failed history is asked for again.
    next_history: Instant,
    next_refresh: Instant,
    confirm_forget: bool,
    was_running: bool,
    /// Why nothing can be started now: a sequence or a flat run uses the equipment.
    pub(super) occupied: Option<&'static str>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            status: None,
            hints: Vec::new(),
            algorithms: None,
            algorithms_error: None,
            history: Vec::new(),
            history_loaded: false,
            unread: None,
            error: None,
            notice: None,
            form: StartForm::default(),
            selected: BTreeSet::new(),
            busy: false,
            refreshing: false,
            history_pending: false,
            next_history: Instant::now(),
            next_refresh: Instant::now(),
            confirm_forget: false,
            was_running: false,
            occupied: None,
        }
    }
}

impl Panel {
    /// Forget everything (new daemon connection).
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A coach event arrived: refresh at the next opportunity.
    pub(super) fn poke(&mut self) {
        self.next_refresh = Instant::now();
    }

    /// Requests due now (called every frame while the view is open).
    pub(super) fn due_requests(&mut self) -> Vec<Request> {
        let mut out = Vec::new();
        if !self.refreshing && Instant::now() >= self.next_refresh {
            self.refreshing = true;
            out.push(Request::Refresh);
        }
        let due = Instant::now() >= self.next_history;
        if !self.history_loaded && !self.history_pending && due {
            self.history_pending = true;
            out.push(Request::History);
        }
        out
    }

    #[allow(clippy::too_many_lines, reason = "one arm per update kind")]
    pub(super) fn apply(&mut self, update: Update) -> Vec<Request> {
        let mut follow = Vec::new();
        match update {
            Update::Refreshed(r) => {
                self.refreshing = false;
                self.next_refresh = Instant::now() + POLL;
                self.unread = None;
                match r.status {
                    Ok(status) => self.take_status(status, &mut follow),
                    Err(e) => self.unread = Some(Problem::Api(e)),
                }
                match r.hints {
                    Ok(hints) => self.hints = hints,
                    Err(e) => {
                        self.unread.get_or_insert(Problem::Api(e));
                    }
                }
                match r.algorithms {
                    Ok(a) => {
                        self.algorithms = Some(a);
                        self.algorithms_error = None;
                    }
                    Err(e) => {
                        self.algorithms = None;
                        self.algorithms_error = Some(e);
                    }
                }
            }
            Update::History(result) => {
                self.history_pending = false;
                match result {
                    Ok(list) => {
                        self.history = list;
                        self.history_loaded = true;
                    }
                    Err(e) => {
                        self.unread = Some(Problem::Api(e));
                        self.next_history = Instant::now() + POLL;
                    }
                }
            }
            Update::Started(result) => {
                self.busy = false;
                match result {
                    Ok(r) if r.accepted => {
                        self.take_status(r.status, &mut follow);
                        self.notice = Some(Notice::Started);
                        self.error = None;
                    }
                    Ok(r) => {
                        self.error = Some(Problem::NotStarted {
                            code: r.message_code,
                            params: r.message_parameters,
                            message: r.message,
                        });
                    }
                    Err(e) => self.error = Some(Problem::Api(e)),
                }
                self.poke();
            }
            Update::Status(result) => {
                self.busy = false;
                match result {
                    Ok(status) => {
                        self.take_status(status, &mut follow);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(Problem::Api(e)),
                }
                self.poke();
            }
            Update::Applied(result) => {
                self.busy = false;
                match result {
                    Ok(count) => {
                        self.selected.clear();
                        self.notice = Some(Notice::Applied(count));
                        self.error = None;
                        self.history_loaded = false;
                    }
                    Err(e) => self.error = Some(Problem::Api(e)),
                }
                self.poke();
            }
            Update::Dismissed(result) => {
                if let Err(e) = result {
                    self.error = Some(Problem::Api(e));
                }
                self.poke();
            }
            Update::Forgotten(result) => {
                self.busy = false;
                match result {
                    Ok(()) => {
                        self.notice = Some(Notice::Forgotten);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(Problem::Api(e)),
                }
                self.poke();
            }
        }
        follow
    }

    fn take_status(&mut self, status: CoachStatusDto, follow: &mut Vec<Request>) {
        let running = status.phase == "Running";
        if self.was_running && !running && !self.history_pending {
            // a session just ended: its report is now in the history
            self.history_loaded = false;
            self.history_pending = true;
            follow.push(Request::History);
        }
        self.was_running = running;
        self.status = Some(status);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        ready: bool,
        language: Language,
    ) -> Vec<Request> {
        let palette = theme.palette();
        let mut out = Vec::new();
        egui::ScrollArea::vertical()
            .id_salt("coach-main")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(760.0));
                ui.horizontal_wrapped(|ui| {
                    title(ui, TitleLevel::Area, language.t("coach-title"));
                    if let Some(status) = &self.status {
                        ui.label(RichText::new(status_line(status, language)).color(palette.muted));
                    }
                });
                ui.label(
                    RichText::new(language.t("coach-intro"))
                        .small()
                        .color(palette.muted),
                );
                ui.add_space(tokens(ui.ctx()).space.inline);
                if !ready {
                    Banner::new(Severity::Warning, language.t("coach-connect-daemon")).show(ui);
                    return;
                }
                for error in self.unread.iter().chain(&self.error) {
                    Banner::new(Severity::Danger, &error.text(language)).show(ui);
                }
                if let Some(notice) = self.notice {
                    Banner::new(Severity::Success, &notice.text(language)).show(ui);
                }
                self.session_card(ui, palette, language, &mut out);
                self.findings_card(ui, palette, language, &mut out);
                self.hints_card(ui, palette, language, &mut out);
                self.algorithms_card(ui, palette, language, &mut out);
                self.history_card(ui, palette, language);
            });
        out
    }

    fn session_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        out: &mut Vec<Request>,
    ) {
        let running = self.status.as_ref().is_some_and(|s| s.phase == "Running");
        let heading = if running {
            language.t("coach-session-running")
        } else {
            language.t("coach-session-new")
        };
        Card::new().title(heading).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if running {
                if let Some(status) = &self.status {
                    crate::theme::components::progress(
                        ui,
                        status.progress as f32,
                        Some(&status_line(status, language)),
                    );
                    ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
                    for step in &status.steps {
                        let status = match step.state.as_str() {
                            "Done" => Status::Done,
                            "Running" => Status::Running,
                            "Failed" => Status::Failed,
                            _ => Status::Idle,
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(step_name(&step.name, language));
                            ui.add(Chip::new(status, state_name(&step.state, language)));
                            if step.state == "Running" {
                                ui.label(
                                    RichText::new(format!("{} %", percent(step.progress)))
                                        .color(palette.muted),
                                );
                            }
                            let detail = texts::localized(
                                language,
                                step.detail_code.as_deref(),
                                &step.detail_parameters,
                                step.detail.as_deref(),
                            );
                            if let Some(detail) = detail {
                                ui.label(RichText::new(detail).small().color(palette.muted));
                            }
                        });
                    }
                    if let Some(message) = status_message(status, language) {
                        ui.label(RichText::new(message).color(palette.muted));
                    }
                }
                ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.busy, Button::secondary(language.t("coach-skip-step")))
                        .clicked()
                    {
                        self.busy = true;
                        out.push(Request::Skip);
                    }
                    if ui
                        .add_enabled(
                            !self.busy,
                            Button::danger(language.t("coach-cancel-session")),
                        )
                        .on_hover_text(language.t_attr("coach-cancel-session", "tooltip"))
                        .clicked()
                    {
                        self.busy = true;
                        out.push(Request::Cancel);
                    }
                });
            } else {
                self.start_form(ui, language, out);
            }
        });
        ui.add_space(tokens(ui.ctx()).space.inline);
    }

    fn start_form(&mut self, ui: &mut egui::Ui, language: Language, out: &mut Vec<Request>) {
        ui.horizontal_wrapped(|ui| {
            for (value, id) in [
                (&mut self.form.camera_check, "coach-step-camera-check"),
                (&mut self.form.drift, "coach-step-drift"),
                (&mut self.form.mount_response, "coach-step-mount-response"),
                (&mut self.form.trials, "coach-step-trials"),
            ] {
                ui.checkbox(value, language.t(id))
                    .on_hover_text(language.t_attr(id, "tooltip"));
            }
        });
        egui::CollapsingHeader::new(language.t("coach-options"))
            .id_salt("coach-options")
            .show(ui, |ui| {
                egui::Grid::new("coach-form").num_columns(2).show(ui, |ui| {
                    ui.label(language.t("coach-frames-per-combination"));
                    ui.add(
                        crate::theme::components::number_drag(&mut self.form.frames).range(3..=50),
                    );
                    ui.end_row();
                    ui.label(language.t("coach-drift-measurement"));
                    ui.add(
                        crate::theme::components::number_drag(&mut self.form.drift_seconds)
                            .range(120.0..=1800.0)
                            .speed(10.0)
                            .suffix(" s"),
                    );
                    ui.end_row();
                    ui.label(language.t("coach-trial-time"));
                    ui.add(
                        crate::theme::components::number_drag(&mut self.form.trial_seconds)
                            .range(30.0..=600.0)
                            .speed(5.0)
                            .suffix(" s"),
                    );
                    ui.end_row();
                });
                ui.checkbox(
                    &mut self.form.repeat_baseline,
                    language.t("coach-repeat-baseline"),
                );
                ui.checkbox(
                    &mut self.form.exposure_trial,
                    language.t("coach-exposure-trial"),
                );
                ui.checkbox(
                    &mut self.form.allow_calibration,
                    language.t("coach-allow-calibration"),
                );
            });
        ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
        if let Some(why) = self.occupied {
            status_text(ui, Severity::Info, language.t(why));
        }
        ui.horizontal(|ui| {
            let can = !self.busy && self.form.any_step() && self.occupied.is_none();
            if ui
                .add_enabled(can, Button::primary(language.t("coach-start")))
                .clicked()
            {
                self.busy = true;
                self.notice = None;
                out.push(Request::Start(self.form.request()));
            }
            if !self.form.any_step() {
                status_text(ui, Severity::Warning, language.t("coach-choose-step"));
            }
            if self.busy {
                ui.spinner();
            }
        });
    }

    fn findings_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        out: &mut Vec<Request>,
    ) {
        let Some(status) = &self.status else { return };
        if status.findings.is_empty() {
            return;
        }
        let findings = status.findings.clone();
        let actionable = applicable(&findings);
        Card::new()
            .title(language.t("coach-findings"))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for finding in &findings {
                    finding_row(ui, palette, language, finding, Some(&mut self.selected));
                }
                ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
                ui.horizontal(|ui| {
                    let chosen: Vec<String> = actionable
                        .iter()
                        .filter(|f| self.selected.contains(&f.id))
                        .map(|f| f.id.clone())
                        .collect();
                    let label = tr!(language, "coach-apply-selected", count = chosen.len());
                    if ui
                        .add_enabled(!chosen.is_empty() && !self.busy, Button::primary(label))
                        .on_hover_text(language.t("coach-apply-selected-hint"))
                        .clicked()
                    {
                        self.busy = true;
                        out.push(Request::Apply(chosen));
                    }
                    if actionable.len() > 1 && ui.button(language.t("coach-select-all")).clicked() {
                        self.selected = actionable.iter().map(|f| f.id.clone()).collect();
                    }
                    if !self.selected.is_empty()
                        && ui.button(language.t("coach-clear-selection")).clicked()
                    {
                        self.selected.clear();
                    }
                });
            });
        ui.add_space(tokens(ui.ctx()).space.inline);
    }

    fn hints_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        out: &mut Vec<Request>,
    ) {
        Card::new()
            .title(language.t("coach-live-hints"))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.hints.is_empty() {
                    ui.label(RichText::new(language.t("coach-no-hints")).color(palette.muted));
                }
                for hint in &self.hints {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(severity_chip(&hint.severity, language));
                        ui.label(finding_text(hint, language));
                        if ui
                            .add(crate::theme::components::Button::secondary(
                                language.t("coach-dismiss"),
                            ))
                            .clicked()
                        {
                            out.push(Request::Dismiss(hint.id.clone()));
                        }
                    });
                }
            });
        ui.add_space(tokens(ui.ctx()).space.inline);
    }

    fn algorithms_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        out: &mut Vec<Request>,
    ) {
        Card::new()
            .title(language.t("coach-algorithms"))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(error) = &self.algorithms_error {
                    Banner::new(Severity::Warning, &error.text(language)).show(ui);
                    return;
                }
                let Some(a) = &self.algorithms else {
                    ui.label(language.t("coach-loading-algorithms"));
                    return;
                };
                if a.ra.is_none() && a.dec.is_none() {
                    ui.label(RichText::new(language.t("coach-no-learning")).color(palette.muted));
                }
                for (axis, state) in [("RA", &a.ra), ("Dec", &a.dec)] {
                    if let Some(state) = state {
                        algorithm_row(ui, palette, language, axis, state);
                    }
                }
                if let Some(d) = &a.dec_drift {
                    let drift = d.drift_arcsec_per_min.map_or_else(
                        || language.t("coach-drift-measuring").to_owned(),
                        |v| format!("{} arcsec/min", language.signed(v, 2)),
                    );
                    ui.label(tr!(
                        language,
                        "coach-dec-drift",
                        direction = direction_name(&d.direction, language),
                        drift = drift,
                        valve = if d.safety_valve_open {
                            "open"
                        } else {
                            "closed"
                        },
                    ));
                }
                if let Some(b) = &a.dec_backlash {
                    ui.label(tr!(
                        language,
                        "coach-dec-backlash",
                        full = format!("{:.0}", b.full_reversal_ms),
                        reversals = b.reversals,
                        last = b.last_compensation_ms,
                    ));
                }
                let has_pe = a
                    .ra
                    .as_ref()
                    .is_some_and(|s| s.periodic_error.as_ref().is_some_and(|p| p.phase != "Off"));
                ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
                if self.confirm_forget {
                    ui.horizontal(|ui| {
                        status_text(ui, Severity::Warning, language.t("coach-forget-confirm"));
                        if ui.add(Button::danger(language.t("coach-forget"))).clicked() {
                            self.confirm_forget = false;
                            self.busy = true;
                            out.push(Request::ForgetPeriodicError);
                        }
                        if ui.add(Button::quiet(language.t("coach-keep"))).clicked() {
                            self.confirm_forget = false;
                        }
                    });
                } else if ui
                    .add_enabled(
                        has_pe && !self.busy,
                        Button::secondary(language.t("coach-forget-periodic-error")),
                    )
                    .on_hover_text(if has_pe {
                        language.t("coach-forget-periodic-error-hint")
                    } else {
                        language.t("coach-nothing-learned")
                    })
                    .on_disabled_hover_text(language.t("coach-no-periodic-error-model"))
                    .clicked()
                {
                    self.confirm_forget = true;
                }
                if !has_pe {
                    status_text(
                        ui,
                        Severity::Info,
                        language.t("coach-no-periodic-error-model"),
                    );
                }
            });
        ui.add_space(tokens(ui.ctx()).space.inline);
    }

    fn history_card(&mut self, ui: &mut egui::Ui, palette: Palette, language: Language) {
        Card::new()
            .title(language.t("coach-history"))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.history.is_empty() {
                    let message = if self.history_pending {
                        language.t("coach-loading-reports")
                    } else {
                        language.t("coach-no-reports")
                    };
                    ui.label(RichText::new(message).color(palette.muted));
                    return;
                }
                for report in &self.history {
                    let time = stamp(report.timestamp);
                    let profile = report
                        .profile_name
                        .as_deref()
                        .unwrap_or_else(|| language.t("coach-no-profile"));
                    let grade = grade_name(&report.grade, language);
                    let title = match report.guided_rms_arcsec {
                        Some(rms) => tr!(
                            language,
                            "coach-report-title-rms",
                            time = time,
                            profile = profile,
                            grade = grade,
                            rms = language.decimal(rms, 2),
                        ),
                        None => tr!(
                            language,
                            "coach-report-title",
                            time = time,
                            profile = profile,
                            grade = grade,
                        ),
                    };
                    egui::CollapsingHeader::new(title)
                        .id_salt(("coach-report", &report.id))
                        .show(ui, |ui| report_view(ui, palette, language, report));
                }
            });
    }
}

fn algorithm_row(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    axis: &str,
    s: &GuideAlgorithmStateDto,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(axis).strong());
        ui.label(format!("{}, {}", s.name, phase_name(&s.phase, language)));
        if s.phase == "Learning" {
            crate::theme::components::progress_width(
                ui,
                s.progress as f32,
                Some(&format!("{} %", percent(s.progress))),
                Some(tokens(ui.ctx()).size.field_width[0]),
            );
        }
        ui.label(
            RichText::new(tr!(
                language,
                "coach-algorithm-stats",
                seeing = language.decimal(s.seeing_arcsec, 2),
                wander = language.decimal(s.wander_arcsec, 2),
                drift = language.signed(s.drift_arcsec_per_min, 2),
                frames = s.frames_learned,
            ))
            .color(palette.muted),
        );
    });
    if let Some(pe) = &s.periodic_error {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(tokens(ui.ctx()).space.section);
            ui.label(tr!(
                language,
                "coach-periodic-error-phase",
                phase = phase_name(&pe.phase, language),
            ));
            if pe.phase == "Learning" {
                ui.label(RichText::new(format!("{} %", percent(pe.progress))).color(palette.muted));
            }
            if let (Some(period), Some(amp)) = (pe.period_seconds, pe.amplitude_arcsec) {
                ui.label(
                    RichText::new(tr!(
                        language,
                        "coach-periodic-error-curve",
                        period = format!("{period:.0}"),
                        amplitude = language.decimal(amp, 2),
                    ))
                    .color(palette.muted),
                );
            }
            if pe.stable {
                ui.label(RichText::new(language.t("coach-stable")).color(palette.accent));
            }
        });
    }
}

fn finding_row(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    finding: &CoachFindingDto,
    selection: Option<&mut BTreeSet<String>>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.add(severity_chip(&finding.severity, language));
        ui.label(finding_text(finding, language));
        if finding.applied {
            ui.label(
                RichText::new(language.t("coach-applied-tag"))
                    .small()
                    .color(palette.accent),
            );
        }
    });
    if finding.changes.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.add_space(tokens(ui.ctx()).space.section);
        ui.vertical(|ui| {
            let text = finding
                .changes
                .iter()
                .map(|c| match &c.current_value {
                    Some(old) => tr!(
                        language,
                        "coach-setting-change",
                        name = c.name.as_str(),
                        old = old.as_str(),
                        value = c.value.as_str(),
                    ),
                    None => format!("{}: {}", c.name, c.value),
                })
                .collect::<Vec<_>>()
                .join("; ");
            match selection {
                Some(selected) if !finding.applied => {
                    let mut on = selected.contains(&finding.id);
                    if ui.checkbox(&mut on, text).changed() {
                        if on {
                            selected.insert(finding.id.clone());
                        } else {
                            selected.remove(&finding.id);
                        }
                    }
                }
                _ => {
                    ui.label(RichText::new(text).small().color(palette.muted));
                }
            }
        });
    });
}

fn report_view(ui: &mut egui::Ui, palette: Palette, language: Language, r: &CoachReportDto) {
    let opt = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |v| language.decimal(v, 2));
    let measurements = [
        (
            language.t("coach-guided-rms"),
            r.guided_rms_arcsec,
            "arcsec",
        ),
        ("RA RMS", r.guided_rms_ra_arcsec, "arcsec"),
        ("Dec RMS", r.guided_rms_dec_arcsec, "arcsec"),
        (language.t("coach-seeing"), r.seeing_arcsec, "arcsec"),
        (language.t("coach-mount"), r.mount_arcsec, "arcsec"),
        (language.t("coach-backlash"), r.backlash_arcsec, "arcsec"),
        (
            language.t("coach-polar-error"),
            r.polar_alignment_error_arcmin,
            "arcmin",
        ),
        (
            language.t("coach-periodic-error"),
            r.periodic_error_amplitude_arcsec,
            "arcsec",
        ),
    ];
    ui.horizontal_wrapped(|ui| {
        let space = tokens(ui.ctx()).space;
        ui.spacing_mut().item_spacing = egui::vec2(space.section, space.stack);
        for (label, value, unit) in measurements {
            ui.add(Readout::new(label, &opt(value)).unit(unit));
        }
    });
    if !r.steps.is_empty() {
        let steps = r
            .steps
            .iter()
            .map(|step| step_name(step, language))
            .collect::<Vec<_>>()
            .join(", ");
        ui.label(tr!(language, "coach-report-steps", steps = steps));
    }
    if !r.findings.is_empty() {
        ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
        for finding in &r.findings {
            finding_row(ui, palette, language, finding, None);
        }
    }
    if !r.trials.is_empty() {
        ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
        title(ui, TitleLevel::Section, language.t("coach-step-trials"));
        for t in &r.trials {
            let kind = trial_kind(&t.kind, language);
            let state = state_name(&t.state, language);
            let rms = opt(t.rms_total_arcsec);
            ui.label(if t.is_winner {
                tr!(
                    language,
                    "coach-trial-line-best",
                    kind = kind,
                    state = state,
                    rms = rms,
                )
            } else {
                tr!(
                    language,
                    "coach-trial-line",
                    kind = kind,
                    state = state,
                    rms = rms,
                )
            });
        }
    }
}

#[cfg(test)]
pub(super) fn visual_fixture() -> Panel {
    use serde_json::json;

    let findings = [
        json!({
            "id": "dec-drift", "code": "coach.decDrift", "step": "Drift", "severity": "warning",
            "parameters": {}, "changes": [], "applied": false,
            "message": "Dec drift measured at 0.41 arcsec per minute.",
            "timestamp": "2026-12-11T22:36:00Z"
        }),
        json!({
            "id": "settling", "code": "coach.settling", "step": "Trials", "severity": "info",
            "parameters": {}, "changes": [], "applied": false,
            "message": "Allow settling to finish before starting the next exposure.",
            "timestamp": "2026-12-11T22:36:00Z"
        }),
    ];
    let status = serde_json::from_value(json!({
        "phase": "Complete", "messageParameters": {}, "steps": [], "progress": 1.0,
        "elapsedSeconds": 323.0, "estimatedTotalSeconds": 323.0, "currentExposureSeconds": 2.0,
        "trials": [], "findings": [&findings[0]]
    }))
    .unwrap();
    let report = serde_json::from_value(json!({
        "id": "fixture-report", "timestamp": "2026-12-11T22:36:00Z", "night": "2026-12-11",
        "profileName": "Portable rig", "pixelScale": 1.4, "guidedRmsArcsec": 0.67,
        "guidedRmsRaArcsec": 0.55, "guidedRmsDecArcsec": 0.39, "seeingArcsec": 1.86,
        "polarAlignmentErrorArcmin": 1.9, "guidedSource": "trials", "grade": "good",
        "steps": ["Camera check", "Drift", "Trials"], "actions": [], "findings": [], "trials": []
    }))
    .unwrap();
    Panel {
        status: Some(status),
        history: vec![report],
        history_loaded: true,
        algorithms: Some(GuideAlgorithmsDto {
            ra: None,
            dec: None,
            dec_drift: None,
            dec_backlash: None,
        }),
        hints: vec![serde_json::from_value(findings[1].clone()).unwrap()],
        ..Panel::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::CoachSettingChangeDto;

    fn finding(id: &str, changes: usize, applied: bool) -> CoachFindingDto {
        serde_json::from_value(serde_json::json!({
            "id": id, "code": "x", "step": "Drift", "severity": "info",
            "parameters": {},
            "changes": (0..changes).map(|i| serde_json::json!({
                "name": format!("s{i}"), "value": "1", "currentValue": "0"
            })).collect::<Vec<_>>(),
            "applied": applied, "message": "m", "timestamp": "2026-11-19T20:31:07.412Z"
        }))
        .expect("finding json")
    }

    #[test]
    fn form_request_narrows_steps_only_when_needed() {
        let mut form = StartForm::default();
        assert!(form.request().steps.is_none());
        form.trials = false;
        assert_eq!(form.request().steps.map(|s| s.len()), Some(3));
        form.camera_check = false;
        form.drift = false;
        form.mount_response = false;
        assert!(!form.any_step());
    }

    #[test]
    fn only_unapplied_findings_with_changes_are_actionable() {
        let all = vec![
            finding("a", 1, false),
            finding("b", 0, false),
            finding("c", 2, true),
        ];
        let ids: Vec<_> = applicable(&all).iter().map(|f| f.id.clone()).collect();
        assert_eq!(ids, vec!["a".to_owned()]);
        let _ = CoachSettingChangeDto {
            name: String::new(),
            value: String::new(),
            current_value: None,
        };
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(clock(125.0), "2:05");
        assert_eq!(percent(1.7), 100);
        assert_eq!(percent(0.456), 46);
        let ts: Timestamp =
            serde_json::from_value(serde_json::json!("2026-11-19T20:31:07.412Z")).expect("ts");
        assert_eq!(stamp(ts).len(), 11);
    }

    #[test]
    fn refresh_is_throttled_and_history_loads_once() {
        let mut panel = Panel::default();
        let first = panel.due_requests();
        assert_eq!(first.len(), 2);
        assert!(panel.due_requests().is_empty());
        let follow = panel.apply(Update::History(Ok(Vec::new())));
        assert!(follow.is_empty());
        assert!(panel.history_loaded);
    }

    #[test]
    fn errors_are_shown_not_fatal() {
        let mut panel = Panel::default();
        let _ = panel.due_requests();
        let _ = panel.apply(Update::Refreshed(Box::new(Refreshed {
            status: Err(ApiError::Busy("guider not connected".into())),
            hints: Err(ApiError::Other("x".into())),
            algorithms: Err(ApiError::Unsupported("Not available".into())),
        })));
        assert_eq!(
            panel.unread,
            Some(Problem::Api(ApiError::Busy("guider not connected".into())))
        );
        let text = |language| panel.unread.as_ref().map(|e| e.text(language));
        assert_eq!(
            text(Language::English).as_deref(),
            Some("Not possible right now: guider not connected")
        );
        assert_eq!(
            text(Language::German).as_deref(),
            Some("Gerade nicht möglich: guider not connected")
        );
        assert!(panel.algorithms_error.is_some());
        assert!(!panel.refreshing);
    }
}
