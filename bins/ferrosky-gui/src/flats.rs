// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat wizard: build a run list, start it as a server-side `flats.run` job (API.md §9.6),
//! follow its live status and `flats.frame` events, answer cover prompts and manage trained
//! exposures. The run belongs to the daemon: closing this window or losing the connection
//! does not stop it, and the view resumes it after a reconnect.

mod editor;
mod progress;
use crate::i18n::tr;
use crate::theme::components::status_text;
use crate::theme::components::{
    Banner, Button, Card, Dialog, DialogSize, Severity, dialog_actions,
};
use crate::theme::{self, Palette, Theme};
use crate::ui_preferences::Language;
use editor::{RowAction, equipment_hints, mode_label, row_editor};
use eframe::egui::{self, RichText};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{
    DevicesSummaryDto, FlatEntryRequest, FlatEntryStatus, FlatFrameEvent, FlatItemState, FlatMode,
    FlatRunPhase, FlatRunRequest, FlatRunStatus, Job, JobState, ProblemCode, PromptAnswer,
    PromptDto, PromptState, TrainedExposureDto, Uuid,
};
pub(crate) use progress::cover_text;
use progress::{entries_table, frame_log, live_card, prompt_card, run_heading};
use serde::Deserialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How often a running flat run is re-read (the job progress updates at 4 Hz).
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
/// Most recent `flats.frame` events kept for the frame log.
const FRAME_LOG: usize = 10;
/// Entries a run accepts (API.md §9.6).
const MAX_ENTRIES: usize = 64;
/// Pause before a failed load is tried again.
const RELOAD: Duration = Duration::from_secs(5);
/// Frames an entry accepts.
const MAX_COUNT: u32 = 10_000;

/// Daemon calls of the wizard.
pub(super) enum Request {
    /// Filters, profile flat defaults, the run to show (the given one or the newest active run)
    /// and the trained exposures.
    Load(Option<Uuid>),
    Start(FlatRunRequest),
    Refresh(Uuid),
    Answer {
        prompt: Uuid,
        option: u32,
    },
    Cancel(Uuid),
    Trained,
    DeleteTrained(String),
    ClearTrained,
}

/// Results of [`Request`]s, and frame events from the event stream.
pub(super) enum Update {
    Loaded(Result<Loaded, String>),
    Started(Result<Job, ClientError>),
    Refreshed(Uuid, Result<(Job, Option<PromptDto>), ClientError>),
    Answered(Result<(), String>),
    Cancelled(Result<Job, String>),
    Trained(Result<Vec<TrainedExposureDto>, String>),
    Frame(FlatFrameEvent),
}

pub(super) struct Loaded {
    filters: Vec<FilterChoice>,
    run: Option<Job>,
    trained: Result<Vec<TrainedExposureDto>, String>,
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Load(run) => Update::Loaded(load(client, run).await),
            Self::Start(request) => Update::Started(client.flats_start(&request, None).await),
            Self::Refresh(id) => Update::Refreshed(id, refresh(client, id).await),
            Self::Answer { prompt, option } => Update::Answered(
                client
                    .answer_prompt(prompt, &PromptAnswer { option })
                    .await
                    .map(drop)
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Cancel(id) => Update::Cancelled(
                client
                    .cancel_flat_run(id)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Trained => Update::Trained(trained(client).await),
            Self::DeleteTrained(id) => {
                Update::Trained(match client.delete_trained_flat_exposure(&id).await {
                    Ok(()) => trained(client).await,
                    Err(error) => Err(crate::i18n::client_error_text(&error)),
                })
            }
            Self::ClearTrained => {
                Update::Trained(match client.clear_trained_flat_exposures().await {
                    Ok(_) => trained(client).await,
                    Err(error) => Err(crate::i18n::client_error_text(&error)),
                })
            }
        }
    }
}

async fn trained(client: &Client) -> Result<Vec<TrainedExposureDto>, String> {
    client
        .trained_flat_exposures()
        .await
        .map(|page| page.items)
        .map_err(|error| crate::i18n::client_error_text(&error))
}

async fn load(client: &Client, run: Option<Uuid>) -> Result<Loaded, String> {
    let (wheel, profile, runs, trained) = tokio::join!(
        client.filter_wheel_filters(),
        client.active_profile(),
        client.flat_runs(),
        trained(client),
    );
    let profile = profile
        .ok()
        .map(|profile| profile_filters(&profile.settings.0));
    let filters = merge_filters(wheel.ok(), profile.unwrap_or_default());
    let run = match run {
        Some(id) => match client.flat_run(id).await {
            Ok(job) => Some(job),
            Err(error) if error.code() == Some(ProblemCode::NotFound) => None,
            Err(error) => return Err(crate::i18n::client_error_text(&error)),
        },
        None => runs
            .map_err(|error| crate::i18n::client_error_text(&error))?
            .items
            .into_iter()
            .find(|job| !job.state.is_terminal()),
    };
    Ok(Loaded {
        filters,
        run,
        trained,
    })
}

async fn refresh(client: &Client, id: Uuid) -> Result<(Job, Option<PromptDto>), ClientError> {
    let job = client.flat_run(id).await?;
    let prompt = match run_status(&job).and_then(|status| status.prompt_id) {
        Some(prompt) if !job.state.is_terminal() => client
            .prompts()
            .await?
            .into_iter()
            .find(|item| item.id == prompt && item.state == PromptState::Open),
        _ => None,
    };
    Ok((job, prompt))
}

/// Per-filter flat defaults from the profile (`filters[].flat`), all optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct FlatDefaults {
    mode: Option<FlatMode>,
    count: Option<u32>,
    binning: Option<u32>,
    gain: Option<i32>,
    offset: Option<i32>,
    exposure_s: Option<f64>,
    min_exposure_s: Option<f64>,
    max_exposure_s: Option<f64>,
    brightness: Option<u32>,
    min_brightness: Option<u32>,
    max_brightness: Option<u32>,
    target_fraction: Option<f64>,
    tolerance_fraction: Option<f64>,
    dark_count: Option<u32>,
}

impl FlatDefaults {
    fn apply(&self, entry: &mut FlatEntryRequest) {
        if let Some(mode) = self.mode {
            entry.mode = mode;
        }
        if let Some(count) = self.count {
            entry.count = count;
        }
        entry.binning = self.binning.or(entry.binning);
        entry.gain = self.gain.or(entry.gain);
        entry.offset = self.offset.or(entry.offset);
        entry.exposure_s = self.exposure_s.or(entry.exposure_s);
        entry.min_exposure_s = self.min_exposure_s.or(entry.min_exposure_s);
        entry.max_exposure_s = self.max_exposure_s.or(entry.max_exposure_s);
        entry.brightness = self.brightness.or(entry.brightness);
        entry.min_brightness = self.min_brightness.or(entry.min_brightness);
        entry.max_brightness = self.max_brightness.or(entry.max_brightness);
        if let Some(target) = self.target_fraction {
            entry.target_fraction = target;
        }
        if let Some(tolerance) = self.tolerance_fraction {
            entry.tolerance_fraction = tolerance;
        }
        if let Some(darks) = self.dark_count {
            entry.dark_count = darks;
        }
    }
}

/// A filter the run list can use.
#[derive(Clone, Debug, PartialEq)]
struct FilterChoice {
    name: String,
    slot: i32,
    defaults: Option<FlatDefaults>,
}

/// Filters of the profile settings document with their flat defaults, in slot order. A filter
/// without a valid `flat` object has none.
fn profile_filters(settings: &serde_json::Value) -> Vec<FilterChoice> {
    let mut filters: Vec<FilterChoice> = settings
        .get("filters")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|filter| {
            let name = filter.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let slot = filter
                .get("slot")
                .and_then(serde_json::Value::as_i64)
                .and_then(|slot| i32::try_from(slot).ok())
                .unwrap_or(i32::MAX);
            let defaults = filter
                .get("flat")
                .and_then(|flat| serde_json::from_value(flat.clone()).ok());
            Some(FilterChoice {
                name: name.to_owned(),
                slot,
                defaults,
            })
        })
        .collect();
    filters.sort_by_key(|filter| filter.slot);
    filters
}

/// The connected wheel's filters (when it answers) with the profile's flat defaults by name;
/// otherwise the profile's filters.
fn merge_filters(
    wheel: Option<Vec<ferrosky_proto::FilterDto>>,
    profile: Vec<FilterChoice>,
) -> Vec<FilterChoice> {
    let Some(mut wheel) = wheel.filter(|filters| !filters.is_empty()) else {
        return profile;
    };
    wheel.sort_by_key(|filter| filter.slot);
    wheel
        .into_iter()
        .map(|filter| {
            let defaults = profile
                .iter()
                .find(|known| known.name.eq_ignore_ascii_case(&filter.name))
                .and_then(|known| known.defaults.clone());
            FilterChoice {
                name: filter.name,
                slot: filter.slot,
                defaults,
            }
        })
        .collect()
}

/// The run status of a `flats.run` job: its result when finished, the status in a failed job's
/// problem (`error.run`), or the live progress detail.
fn run_status(job: &Job) -> Option<FlatRunStatus> {
    let decode = |value: &serde_json::Value| serde_json::from_value(value.clone()).ok();
    job.result
        .as_ref()
        .and_then(decode)
        .or_else(|| {
            job.error
                .as_ref()
                .and_then(|problem| problem.extensions.get("run"))
                .and_then(decode)
        })
        .or_else(|| job.progress.detail.as_ref().and_then(decode))
}

/// A problem with the run list, on one line or the whole run.
#[derive(Clone, Debug, PartialEq)]
struct Issue {
    row: Option<usize>,
    text: String,
}

/// Checks the daemon would refuse with 422, so they show before anything starts.
fn validate(rows: &[FlatEntryRequest], language: Language) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut whole = |text: &str| {
        issues.push(Issue {
            row: None,
            text: text.to_owned(),
        });
    };
    if rows.is_empty() {
        whole(language.t("flats-add-at-least-one-line-run-list"));
    }
    if rows.len() > MAX_ENTRIES {
        whole(language.t("flats-run-holds-at-most-64-lines"));
    }
    for (row, entry) in rows.iter().enumerate() {
        let mut push = |id: &'static str| {
            issues.push(Issue {
                row: Some(row),
                text: language.t(id).to_owned(),
            });
        };
        if entry.count == 0 || entry.count > MAX_COUNT {
            push("flats-error-frame-count");
        }
        if let (Some(min), Some(max)) = (entry.min_exposure_s, entry.max_exposure_s)
            && min > max
        {
            push("flats-error-exposure-range");
        }
        if let (Some(min), Some(max)) = (entry.min_brightness, entry.max_brightness)
            && min > max
        {
            push("flats-error-brightness-range");
        }
        if !(0.0..1.0).contains(&entry.target_fraction) || entry.target_fraction <= 0.0 {
            push("flats-error-target-level");
        }
        if !(0.0..1.0).contains(&entry.tolerance_fraction) || entry.tolerance_fraction <= 0.0 {
            push("flats-error-tolerance");
        } else if entry.target_fraction * (1.0 + entry.tolerance_fraction) >= 1.0 {
            push("flats-error-too-bright");
        }
    }
    issues
}

/// Issues from a refused start: 422 pointers `/entries/{i}/...` go to their line.
fn start_issues(error: &ClientError) -> Vec<Issue> {
    let Some(problem) = error.problem() else {
        return vec![Issue {
            row: None,
            text: error.to_string(),
        }];
    };
    let items = crate::i18n::refused_values(problem);
    if items.is_empty() {
        return vec![Issue {
            row: None,
            text: error.to_string(),
        }];
    }
    items
        .into_iter()
        .map(|item| {
            let mut parts = item.pointer.trim_start_matches('/').split('/');
            let row = (parts.next() == Some("entries"))
                .then(|| parts.next().and_then(|index| index.parse().ok()))
                .flatten();
            let field = parts.next().unwrap_or_default();
            let why = crate::i18n::refused_value_text(&item, crate::i18n::error_language());
            let text = if field.is_empty() {
                why
            } else {
                format!("{field}: {why}")
            };
            Issue { row, text }
        })
        .collect()
}

/// How a run ended, or that it still runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Running,
    Succeeded,
    /// Some lines failed or were skipped, others succeeded.
    Partial,
    Failed,
    Cancelled,
}

fn outcome(job: &Job, status: Option<&FlatRunStatus>) -> Outcome {
    match job.state {
        JobState::Queued | JobState::Running => Outcome::Running,
        JobState::Succeeded => {
            if status.is_some_and(|status| {
                status
                    .entries
                    .iter()
                    .any(|entry| entry.state == FlatItemState::Skipped)
            }) {
                Outcome::Partial
            } else {
                Outcome::Succeeded
            }
        }
        JobState::Cancelled => Outcome::Cancelled,
        JobState::Failed => {
            if status.is_some_and(|status| {
                status
                    .entries
                    .iter()
                    .any(|entry| entry.state == FlatItemState::Succeeded)
            }) {
                Outcome::Partial
            } else {
                Outcome::Failed
            }
        }
    }
}

/// The run on screen.
struct Run {
    job: Job,
    status: Option<FlatRunStatus>,
    prompt: Option<PromptDto>,
    frames: VecDeque<FlatFrameEvent>,
    refresh_pending: bool,
    next_refresh: Instant,
    /// The last refresh failed: what is shown may be old.
    stale: Option<Stale>,
    cancel_pending: bool,
    /// The prompt whose "Done" button already took the keyboard focus.
    focused_prompt: Option<Uuid>,
}

impl Run {
    fn new(job: Job) -> Self {
        let status = run_status(&job);
        Self {
            job,
            status,
            prompt: None,
            frames: VecDeque::new(),
            refresh_pending: false,
            next_refresh: Instant::now(),
            stale: None,
            cancel_pending: false,
            focused_prompt: None,
        }
    }

    fn outcome(&self) -> Outcome {
        outcome(&self.job, self.status.as_ref())
    }

    /// Frames taken and planned, light and dark.
    fn frames(&self) -> (u32, u32) {
        self.status.as_ref().map_or((0, 0), |status| {
            status.entries.iter().fold((0, 0), |(done, total), entry| {
                (
                    done + entry.frames_done + entry.dark_frames_done,
                    total + entry.count + entry.dark_count,
                )
            })
        })
    }
}

/// The flat wizard panel.
// Pending requests, confirmations and run options are independent flags, not a state machine.
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Panel {
    rows: Vec<FlatEntryRequest>,
    stop_on_failure: bool,
    keep_panel_closed: bool,
    dither: bool,
    save: bool,
    prompt_timeout_min: f64,
    filters: Vec<FilterChoice>,
    loaded: bool,
    load_pending: bool,
    load_error: Option<String>,
    /// When a failed load is tried again.
    next_load: Instant,
    /// The lines "Clear list" removed, for its undo.
    cleared: Vec<FlatEntryRequest>,
    issues: Vec<Issue>,
    start_pending: bool,
    run: Option<Run>,
    /// A run id to resume after a reconnect.
    resume: Option<Uuid>,
    trained: Option<Vec<TrainedExposureDto>>,
    trained_pending: bool,
    /// A run finished: the trained exposures may have changed.
    trained_stale: bool,
    trained_error: Option<String>,
    confirm_cancel: bool,
    confirm_clear: bool,
    answer_pending: bool,
    answer_error: Option<String>,
    /// Why nothing can be started now: a sequence or a flat run uses the equipment.
    pub(super) occupied: Option<&'static str>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            stop_on_failure: false,
            keep_panel_closed: false,
            dither: true,
            save: true,
            prompt_timeout_min: 30.0,
            filters: Vec::new(),
            loaded: false,
            load_pending: false,
            load_error: None,
            next_load: Instant::now(),
            cleared: Vec::new(),
            issues: Vec::new(),
            start_pending: false,
            run: None,
            resume: None,
            trained: None,
            trained_pending: false,
            trained_stale: false,
            trained_error: None,
            confirm_cancel: false,
            confirm_clear: false,
            answer_pending: false,
            answer_error: None,
            occupied: None,
        }
    }
}

impl Panel {
    /// The open prompt handled by this panel while it is visible.
    pub(super) fn visible_prompt(&self) -> Option<Uuid> {
        self.run.as_ref()?.prompt.as_ref().map(|prompt| prompt.id)
    }

    /// A new connection: keep the run list, drop requests in flight and resume the run on
    /// screen (it kept running on the daemon) with the next load.
    pub(super) fn reconnected(&mut self) {
        let rows = std::mem::take(&mut self.rows);
        let resume = self
            .run
            .as_ref()
            .map(|run| run.job.id)
            .or(self.resume)
            .filter(|_| {
                self.run
                    .as_ref()
                    .is_none_or(|run| run.outcome() == Outcome::Running)
            });
        *self = Self {
            rows,
            stop_on_failure: self.stop_on_failure,
            keep_panel_closed: self.keep_panel_closed,
            dither: self.dither,
            save: self.save,
            prompt_timeout_min: self.prompt_timeout_min,
            resume,
            ..Self::default()
        };
    }

    /// The equipment profile changed: filters and trained exposures are reloaded.
    pub(super) fn invalidate(&mut self) {
        if !self.load_pending {
            self.loaded = false;
        }
    }

    /// A job was created: with no run on screen, look for a flat run another client started.
    pub(super) fn job_created(&mut self) {
        if self.run.is_none() && self.loaded && !self.start_pending {
            self.loaded = false;
        }
    }

    /// A job finished or a prompt opened or closed: refresh the run now.
    pub(super) fn poke(&mut self) {
        if let Some(run) = &mut self.run {
            run.next_refresh = Instant::now();
        }
    }

    /// Requests due now: the first load and the refresh of an active run.
    pub(super) fn due_requests(&mut self) -> Vec<Request> {
        let mut requests = Vec::new();
        if !self.loaded && !self.load_pending && Instant::now() >= self.next_load {
            self.load_pending = true;
            requests.push(Request::Load(self.resume));
        }
        if let Some(run) = &mut self.run
            && run.outcome() == Outcome::Running
            && !run.refresh_pending
            && Instant::now() >= run.next_refresh
        {
            run.refresh_pending = true;
            requests.push(Request::Refresh(run.job.id));
        }
        requests
    }

    pub(super) fn apply(&mut self, update: Update) {
        match update {
            Update::Loaded(result) => {
                self.load_pending = false;
                self.loaded = true;
                match result {
                    Ok(loaded) => {
                        self.load_error = None;
                        self.filters = loaded.filters;
                        if let Some(job) = loaded.run {
                            let same = self.run.as_ref().is_some_and(|run| run.job.id == job.id);
                            if !same {
                                self.run = Some(Run::new(job));
                            }
                        }
                        self.resume = None;
                        match loaded.trained {
                            Ok(items) => {
                                self.trained = Some(items);
                                self.trained_error = None;
                            }
                            Err(error) => self.trained_error = Some(error),
                        }
                    }
                    Err(error) => {
                        self.load_error = Some(error);
                        self.next_load = Instant::now() + RELOAD;
                        self.loaded = false;
                    }
                }
            }
            Update::Started(result) => {
                self.start_pending = false;
                match result {
                    Ok(job) => {
                        self.issues.clear();
                        self.run = Some(Run::new(job));
                    }
                    Err(error) => self.issues = start_issues(&error),
                }
            }
            Update::Refreshed(id, result) => self.apply_refresh(id, result),
            Update::Answered(result) => {
                self.answer_pending = false;
                self.answer_error = result.err();
                self.poke();
            }
            Update::Cancelled(result) => {
                if let Some(run) = &mut self.run {
                    run.cancel_pending = false;
                    match result {
                        Ok(job) => {
                            run.status = run_status(&job).or(run.status.take());
                            run.job = job;
                            run.next_refresh = Instant::now();
                        }
                        Err(error) => run.stale = Some(Stale::Error(error)),
                    }
                }
            }
            Update::Trained(result) => {
                self.trained_pending = false;
                match result {
                    Ok(items) => {
                        self.trained = Some(items);
                        self.trained_error = None;
                    }
                    Err(error) => self.trained_error = Some(error),
                }
            }
            Update::Frame(frame) => {
                if let Some(run) = self.run.as_mut().filter(|run| run.job.id == frame.job_id) {
                    if run.frames.len() == FRAME_LOG {
                        run.frames.pop_back();
                    }
                    run.frames.push_front(frame);
                }
            }
        }
    }

    fn apply_refresh(&mut self, id: Uuid, result: Result<(Job, Option<PromptDto>), ClientError>) {
        let Some(run) = self.run.as_mut().filter(|run| run.job.id == id) else {
            return;
        };
        run.refresh_pending = false;
        run.next_refresh = Instant::now() + REFRESH_INTERVAL;
        match result {
            Ok((job, prompt)) => {
                run.stale = None;
                run.status = run_status(&job).or(run.status.take());
                run.prompt = prompt;
                if job.state.is_terminal() {
                    run.cancel_pending = false;
                    self.confirm_cancel = false;
                    // A finished run may have trained new exposures.
                    self.trained_stale = true;
                }
                run.job = job;
            }
            Err(error) if error.code() == Some(ProblemCode::NotFound) => {
                run.stale = Some(Stale::Forgotten);
                run.job.state = JobState::Cancelled;
            }
            Err(error) => run.stale = Some(Stale::Error(crate::i18n::client_error_text(&error))),
        }
    }

    fn request(&self) -> FlatRunRequest {
        FlatRunRequest {
            entries: self.rows.clone(),
            save: self.save,
            keep_panel_closed: self.keep_panel_closed.then_some(true),
            cover_prompt_timeout_s: Some((self.prompt_timeout_min * 60.0).clamp(10.0, 86_400.0)),
            stop_on_failure: self.stop_on_failure,
            dither: self.dither,
        }
    }

    /// Draw the wizard and return the requests the user started. `connected` is false while
    /// the daemon cannot be reached.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
        advanced: bool,
        connected: bool,
        devices: Option<&DevicesSummaryDto>,
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        self.header(ui, theme, language, connected);
        if self.run.is_some() {
            self.run_view(ui, theme, language, connected, &mut requests);
        } else {
            self.editor(
                ui,
                theme,
                language,
                advanced,
                connected,
                devices,
                &mut requests,
            );
        }
        ui.add_space(crate::theme::space(ui).region);
        self.trained_view(ui, theme, language, advanced, connected, &mut requests);
        if self.trained_stale && connected && !self.load_pending && !self.trained_pending {
            self.trained_stale = false;
            self.trained_pending = true;
            requests.push(Request::Trained);
        }
        self.cancel_dialog(ui.ctx(), language, &mut requests);
        self.clear_dialog(ui.ctx(), language, &mut requests);
        requests
    }

    /// What the wizard does, and the connection and load problems.
    fn header(&self, ui: &mut egui::Ui, theme: Theme, language: Language, connected: bool) {
        let palette = theme.palette();
        let note = RichText::new(language.t("flats-flats-optional-dark-flats-continue-if"))
            .color(palette.muted);
        // Keep the run action above the safety bar even in the German field layout.
        if crate::shell::rail::short_window(ui.ctx(), &theme::tokens(ui.ctx())) {
            ui.label(note);
        } else {
            ui.horizontal_wrapped(|ui| {
                theme::title(ui, language.t("shell-calibration"));
                ui.label(note);
            });
        }
        if !connected {
            banner(
                ui,
                language.t("flats-no-connection-daemon-running-flat-run"),
            );
        }
        if let Some(error) = &self.load_error {
            banner(ui, error);
        }
    }

    // ---- editor ----

    #[allow(clippy::too_many_arguments)]
    fn editor(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
        advanced: bool,
        connected: bool,
        devices: Option<&DevicesSummaryDto>,
        requests: &mut Vec<Request>,
    ) {
        let palette = theme.palette();
        self.list_actions(ui, language);
        if self.filters.is_empty() && self.loaded {
            ui.label(
                RichText::new(language.t("flats-using-current-filter-connect-wheel-add"))
                    .color(palette.muted),
            );
        }
        ui.add_space(crate::theme::space(ui).inline);
        if self.rows.is_empty() {
            Card::new().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(language.t("flats-no-lines-yet")).strong());
                ui.label(language.t("flats-add-all-filters-wheel-add-line-filter-in"));
            });
        }
        self.rows_view(ui, language, advanced);
        if advanced {
            self.run_options(ui, language);
        }
        let ready =
            devices.is_some_and(|devices| equipment_hints(ui, language, devices, &self.rows));
        self.start_button(ui, language, connected && ready, requests);
    }

    fn list_actions(&mut self, ui: &mut egui::Ui, language: Language) {
        ui.horizontal_wrapped(|ui| {
            theme::components::title(
                ui,
                theme::components::TitleLevel::Section,
                language.t("flats-run-list"),
            );
            if !self.filters.is_empty()
                && ui
                    .button(language.t("flats-add-all-filters"))
                    .on_hover_text(language.t("flats-one-line-per-filter-wheel-with-profile-s"))
                    .clicked()
            {
                let filters = self.filters.clone();
                for filter in &filters {
                    if self.rows.len() < MAX_ENTRIES {
                        let entry = new_entry(Some(filter));
                        self.rows.push(entry);
                    }
                }
            }
            if ui
                .add_enabled(
                    self.rows.len() < MAX_ENTRIES,
                    egui::Button::new(language.t("flats-add-line")),
                )
                .clicked()
            {
                let entry = self.rows.last().cloned().unwrap_or_else(|| new_entry(None));
                self.rows.push(entry);
            }
            if !self.rows.is_empty() && ui.button(language.t("flats-clear-list")).clicked() {
                self.cleared = std::mem::take(&mut self.rows);
                self.issues.clear();
            }
            if self.rows.is_empty()
                && !self.cleared.is_empty()
                && ui.button(language.t("flats-undo-clear")).clicked()
            {
                self.rows = std::mem::take(&mut self.cleared);
            }
        });
        if self.rows.len() >= MAX_ENTRIES {
            ui.weak(language.t("flats-run-holds-at-most-64-lines"));
        }
    }

    fn rows_view(&mut self, ui: &mut egui::Ui, language: Language, advanced: bool) {
        let mut remove = None;
        let mut swap = None;
        let filters = self.filters.clone();
        let rows = self.rows.len();
        for (index, entry) in self.rows.iter_mut().enumerate() {
            let issues: Vec<&Issue> = self
                .issues
                .iter()
                .filter(|issue| issue.row == Some(index))
                .collect();
            let stroke = if issues.is_empty() {
                ui.visuals().widgets.noninteractive.bg_stroke
            } else {
                let tokens = crate::theme::tokens(ui.ctx());
                egui::Stroke::new(tokens.shape.emphasis, tokens.color.danger)
            };
            egui::Frame::group(ui.style())
                .stroke(stroke)
                .inner_margin(crate::theme::space(ui).inline)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.push_id(index, |ui| {
                        let action =
                            row_editor(ui, language, advanced, &filters, entry, index, rows);
                        match action {
                            RowAction::Remove => remove = Some(index),
                            RowAction::Up => swap = Some((index, index - 1)),
                            RowAction::Down => swap = Some((index, index + 1)),
                            RowAction::None => {}
                        }
                    });
                    for issue in issues {
                        status_text(ui, Severity::Danger, &issue.text);
                    }
                });
        }
        if let Some(index) = remove {
            self.rows.remove(index);
            self.issues.clear();
        }
        if let Some((a, b)) = swap {
            self.rows.swap(a, b);
            self.issues.clear();
        }
    }

    fn run_options(&mut self, ui: &mut egui::Ui, language: Language) {
        ui.add_space(crate::theme::space(ui).inline);
        egui::CollapsingHeader::new(language.t("flats-run-options"))
            .default_open(false)
            .show(ui, |ui| {
                ui.checkbox(
                    &mut self.stop_on_failure,
                    language.t("flats-stop-at-first-failed-line"),
                );
                ui.checkbox(
                    &mut self.keep_panel_closed,
                    language.t("flats-leave-motorized-cover-closed-afterwards"),
                );
                ui.checkbox(&mut self.dither, language.t("flats-dither"))
                    .on_hover_text(language.t("flats-dither-help"));
                ui.checkbox(&mut self.save, language.t("flats-save-frames"));
                ui.horizontal(|ui| {
                    ui.label(language.t("flats-cover-prompt-waits"));
                    ui.add(
                        crate::theme::components::number_drag(&mut self.prompt_timeout_min)
                            .range(1.0..=1440.0)
                            .speed(1.0)
                            .suffix(" min"),
                    );
                });
            });
    }

    fn start_button(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        requests: &mut Vec<Request>,
    ) {
        ui.add_space(crate::theme::space(ui).stack);
        for issue in self.issues.iter().filter(|issue| issue.row.is_none()) {
            status_text(ui, Severity::Danger, &issue.text);
        }
        let enabled =
            connected && !self.start_pending && !self.rows.is_empty() && self.occupied.is_none();
        let modifier_start =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let start = ui
            .add_enabled(
                enabled,
                crate::theme::components::Button::primary(if self.start_pending {
                    language.t("flats-starting")
                } else {
                    language.t("flats-start-flats")
                }),
            )
            .on_hover_text(language.t("flats-start-shortcut"))
            .clicked()
            || (modifier_start && enabled);
        if let Some(why) = self.occupied {
            status_text(ui, Severity::Info, language.t(why));
        }
        if start {
            self.issues = validate(&self.rows, language);
            if self.issues.is_empty() {
                self.start_pending = true;
                requests.push(Request::Start(self.request()));
            }
        }
    }

    // ---- run ----

    fn run_view(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
        connected: bool,
        requests: &mut Vec<Request>,
    ) {
        let palette = theme.palette();
        let Some(run) = &mut self.run else {
            return;
        };
        let outcome = run.outcome();
        if let Some(stale) = &run.stale {
            banner(
                ui,
                &tr!(
                    language,
                    "flats-showing-last-known-state",
                    reason = match stale {
                        Stale::Forgotten => language.t("flats-run-forgotten"),
                        Stale::Error(error) => error.as_str(),
                    }
                ),
            );
        }
        run_heading(ui, language, outcome, run);
        ui.add_space(crate::theme::space(ui).inline);
        // The cover prompt comes first: the run waits for it.
        self.prompt_section(ui, language, connected, outcome, requests);
        if outcome == Outcome::Running
            && let Some(status) = self.run.as_ref().and_then(|run| run.status.as_ref())
            && let Some(entry) = status
                .entry_index
                .and_then(|index| status.entries.get(index as usize))
        {
            live_card(ui, palette, language, entry, status.phase);
            ui.add_space(crate::theme::space(ui).inline);
        }
        if self.run_actions(ui, language, connected, outcome) {
            return;
        }
        let Some(run) = &self.run else {
            return;
        };
        ui.add_space(crate::theme::space(ui).stack);
        if let Some(status) = &run.status {
            entries_table(ui, language, status);
            for warning in &status.warnings {
                status_text(ui, Severity::Warning, warning);
            }
        }
        if !run.frames.is_empty() {
            ui.add_space(crate::theme::space(ui).inline);
            egui::CollapsingHeader::new(language.t("flats-recent-frames"))
                .default_open(outcome == Outcome::Running)
                .show(ui, |ui| frame_log(ui, palette, language, &run.frames));
        }
    }

    /// The open cover prompt, or a note while the run waits for one.
    fn prompt_section(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        outcome: Outcome,
        requests: &mut Vec<Request>,
    ) {
        let Some(run) = self.run.as_mut().filter(|_| outcome == Outcome::Running) else {
            return;
        };
        if let Some(prompt) = run.prompt.clone() {
            let focus = run.focused_prompt != Some(prompt.id);
            run.focused_prompt = Some(prompt.id);
            if let Some(option) = prompt_card(
                ui,
                language,
                &prompt,
                connected && !self.answer_pending,
                focus,
            ) {
                self.answer_pending = true;
                requests.push(Request::Answer {
                    prompt: prompt.id,
                    option,
                });
            }
            if let Some(error) = &self.answer_error {
                status_text(ui, Severity::Danger, error);
            }
            ui.add_space(crate::theme::space(ui).stack);
        } else if run
            .status
            .as_ref()
            .is_some_and(|status| status.phase == FlatRunPhase::AwaitingCover)
        {
            ui.label(language.t("flats-waiting-cover-prompt"));
        }
    }

    /// Cancel (running) or New run (finished). Returns true when the run view closed.
    fn run_actions(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        outcome: Outcome,
    ) -> bool {
        let cancel_pending = self.run.as_ref().is_some_and(|run| run.cancel_pending);
        if outcome == Outcome::Running {
            let label = if cancel_pending {
                language.t("flats-cancelling")
            } else {
                language.t("flats-cancel-run")
            };
            if ui
                .add_enabled(
                    connected && !cancel_pending,
                    crate::theme::components::Button::danger(label),
                )
                .clicked()
            {
                self.confirm_cancel = true;
            }
        } else if ui
            .add(crate::theme::components::Button::primary(
                language.t("flats-new-run"),
            ))
            .on_hover_text(language.t("flats-back-run-list-kept-as-it-was"))
            .clicked()
        {
            self.run = None;
            self.answer_error = None;
            return true;
        }
        false
    }

    fn cancel_dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        requests: &mut Vec<Request>,
    ) {
        if !self.confirm_cancel {
            return;
        }
        let Some(run) = self
            .run
            .as_mut()
            .filter(|run| run.outcome() == Outcome::Running)
        else {
            self.confirm_cancel = false;
            return;
        };
        let modal =
            Dialog::new(
                "cancel-flat-run",
                DialogSize::Medium,
                language.t("flats-cancel-flat-run"),
            )
            .show(ctx, |ui, first| {
                ui.label(language.t("flats-stop-current-exposure-cancel-all"));
                if run.status.as_ref().is_some_and(|status| {
                    status.entries.iter().any(|entry| entry.mode.needs_panel())
                }) {
                    ui.label(language.t("flats-daemon-will-try-switch-off-panel-light"));
                }
                ui.add_space(crate::theme::space(ui).stack);
                dialog_actions(
                    ui,
                    Button::danger(language.t("flats-cancel-flat-run-2")),
                    Button::secondary(language.t("flats-keep-running")),
                    first,
                )
            });
        if modal.inner.commit.clicked() {
            run.cancel_pending = true;
            self.confirm_cancel = false;
            requests.push(Request::Cancel(run.job.id));
        } else if modal.inner.safe.clicked() || modal.close_requested {
            self.confirm_cancel = false;
        }
    }

    // ---- trained exposures ----

    #[cfg(test)]
    pub(super) fn filter_count(&self) -> usize {
        self.filters.len()
    }

    #[cfg(test)]
    pub(super) fn trained_count(&self) -> usize {
        self.trained.as_ref().map_or(0, Vec::len)
    }

    /// Frames done and planned of a finished run.
    #[cfg(test)]
    pub(super) fn finished_frames(&self) -> Option<(u32, u32)> {
        self.run
            .as_ref()
            .filter(|run| run.outcome() != Outcome::Running)
            .map(Run::frames)
    }

    /// Prepare a sky flat and a matching dark on a shutterless simulator.
    #[cfg(test)]
    pub(super) fn sky_with_dark(&mut self) {
        let mut row = FlatEntryRequest::new(FlatMode::Sky);
        row.count = 1;
        row.dark_count = 1;
        row.min_exposure_s = Some(0.01);
        row.max_exposure_s = Some(3.0);
        self.rows = vec![row];
    }

    /// Start panel flats for each selected filter and one matching dark per filter.
    #[cfg(test)]
    pub(super) fn start_first_filters(&mut self, filters: usize, count: u32) -> Vec<Request> {
        self.rows = self
            .filters
            .iter()
            .take(filters)
            .map(|filter| {
                let mut entry = new_entry(Some(filter));
                entry.count = count;
                entry.dark_count = 1;
                entry.max_exposure_s = Some(2.0);
                entry
            })
            .collect();
        self.start_pending = true;
        vec![Request::Start(self.request())]
    }

    fn stacked_trained(
        ui: &mut egui::Ui,
        items: &[TrainedExposureDto],
        language: Language,
        advanced: bool,
        mut delete: impl FnMut(&mut egui::Ui, &TrainedExposureDto),
    ) {
        for item in items {
            ui.separator();
            ui.add(
                egui::Label::new(RichText::new(item.filter.as_deref().unwrap_or("-")).strong())
                    .wrap(),
            );
            if advanced {
                ui.add(
                    egui::Label::new(tr!(
                        language,
                        "flats-trained-camera",
                        camera = item.camera_id.as_deref().unwrap_or("-")
                    ))
                    .wrap(),
                );
                ui.label(tr!(
                    language,
                    "flats-trained-bin-gain-offset",
                    binning = optional(item.binning),
                    gain = optional(item.gain),
                    offset = optional(item.offset)
                ));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(
                    language,
                    "flats-trained-exposure",
                    exposure = exposure_text(item.exposure_s, language)
                ));
                ui.label(tr!(
                    language,
                    "flats-trained-brightness",
                    brightness = optional(item.brightness)
                ));
                delete(ui, item);
            });
        }
    }

    fn trained_rows(
        ui: &mut egui::Ui,
        items: &[TrainedExposureDto],
        language: Language,
        advanced: bool,
        enabled: bool,
        pending: &mut bool,
        requests: &mut Vec<Request>,
    ) {
        let mut delete = |ui: &mut egui::Ui, item: &TrainedExposureDto| {
            if ui
                .add_enabled(
                    enabled && !*pending,
                    crate::theme::components::Button::secondary(language.t("sequence-delete")),
                )
                .clicked()
            {
                *pending = true;
                requests.push(Request::DeleteTrained(item.id.clone()));
            }
        };
        let table_width = if advanced { 960. } else { 580. };
        if ui.available_width() < table_width
            || items.iter().any(|item| {
                item.filter
                    .as_ref()
                    .is_some_and(|name| name.chars().count() > 16)
                    || advanced
                        && item
                            .camera_id
                            .as_ref()
                            .is_some_and(|id| id.chars().count() > 20)
            })
        {
            Self::stacked_trained(ui, items, language, advanced, delete);
        } else {
            egui::Grid::new("trained-grid")
                .num_columns(if advanced { 6 } else { 4 })
                .striped(true)
                .spacing(egui::vec2(
                    crate::theme::space(ui).section,
                    crate::theme::space(ui).inline,
                ))
                .show(ui, |ui| {
                    ui.strong(language.t("sequence-filter"));
                    ui.strong(language.t("guide-log-exposure"));
                    ui.strong(language.t("flats-brightness"));
                    if advanced {
                        ui.strong(language.t("guide-log-camera"));
                        ui.strong(language.t("flats-bin-gain-offset"));
                    }
                    ui.label("");
                    ui.end_row();
                    for item in items {
                        ui.label(item.filter.as_deref().unwrap_or("-"));
                        ui.label(exposure_text(item.exposure_s, language));
                        ui.label(
                            item.brightness
                                .map_or_else(|| "-".to_owned(), |b| b.to_string()),
                        );
                        if advanced {
                            ui.label(item.camera_id.as_deref().unwrap_or("-"));
                            ui.label(format!(
                                "{} / {} / {}",
                                optional(item.binning),
                                optional(item.gain),
                                optional(item.offset)
                            ));
                        }
                        delete(ui, item);
                        ui.end_row();
                    }
                });
        }
    }

    fn trained_view(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
        advanced: bool,
        connected: bool,
        requests: &mut Vec<Request>,
    ) {
        let palette = theme.palette();
        let count = self.trained.as_ref().map_or(0, Vec::len);
        egui::CollapsingHeader::new(tr!(language, "flats-trained-exposures", count = count))
            .id_salt("trained-exposures")
            .default_open(false)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(language.t("flats-auto-exposure-auto-brightness-lines"))
                        .color(palette.muted),
                );
                if let Some(error) = &self.trained_error {
                    status_text(ui, Severity::Danger, error);
                }
                let Some(items) = &self.trained else {
                    if self.trained_error.is_none() {
                        ui.label(language.t("flats-loading"));
                    }
                    return;
                };
                if items.is_empty() {
                    ui.label(language.t("flats-none-yet-run-auto-exposure-auto"));
                    return;
                }
                let enabled = connected && !self.trained_pending;
                Self::trained_rows(
                    ui,
                    items,
                    language,
                    advanced,
                    enabled,
                    &mut self.trained_pending,
                    requests,
                );
                ui.add_space(crate::theme::space(ui).inline);
                if ui
                    .add_enabled(
                        enabled,
                        crate::theme::components::Button::secondary(language.t("flats-clear-all")),
                    )
                    .clicked()
                {
                    self.confirm_clear = true;
                }
            });
    }

    fn clear_dialog(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        requests: &mut Vec<Request>,
    ) {
        if !self.confirm_clear {
            return;
        }
        let modal = Dialog::new(
            "clear-trained-flats",
            DialogSize::Medium,
            language.t("flats-delete-all-trained-exposures"),
        )
        .show(ctx, |ui, first| {
            ui.label(language.t("flats-trained-exposure-lines-fail-until-auto"));
            ui.add_space(crate::theme::space(ui).stack);
            dialog_actions(
                ui,
                Button::danger(language.t("flats-delete-all")),
                Button::secondary(language.t("flats-keep-them")),
                first,
            )
        });
        if modal.inner.commit.clicked() {
            self.confirm_clear = false;
            self.trained_pending = true;
            requests.push(Request::ClearTrained);
        } else if modal.inner.safe.clicked() || modal.close_requested {
            self.confirm_clear = false;
        }
    }
}

/// A run list entry for `filter` with the profile defaults of that filter.
fn new_entry(filter: Option<&FilterChoice>) -> FlatEntryRequest {
    let mut entry = FlatEntryRequest::new(FlatMode::AutoExposure);
    if let Some(filter) = filter {
        entry.filter = Some(filter.name.clone());
        if let Some(defaults) = &filter.defaults {
            defaults.apply(&mut entry);
        }
    }
    entry
}

/// Why the shown run state may be old.
enum Stale {
    /// The daemon no longer knows the run.
    Forgotten,
    /// The last refresh failed with this error.
    Error(String),
}

fn banner(ui: &mut egui::Ui, text: &str) {
    Banner::new(Severity::Warning, text).show(ui);
    ui.add_space(crate::theme::space(ui).inline);
}

fn exposure_text(seconds: f64, language: Language) -> String {
    if seconds < 1.0 {
        format!("{:.0} ms", seconds * 1000.0)
    } else {
        format!("{} s", language.decimal(seconds, 2))
    }
}

fn optional<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}

#[cfg(test)]
mod tests;
