// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night scheduler service (S1, API.md section 13): one per daemon.
//!
//! It owns the project store with its ledgers, the planner [`Engine`], the grading queue and the
//! visit keywords. Nothing here polls: a decision is made when the sequence host calls
//! [`SchedulerService::next`], and the running visit is re-checked on events only (a saved frame,
//! a grade, a safety or weather change, a project, priority, pin or skip edit, a profile change).
//! Planning runs on the blocking pool; booking and grading run on their own tasks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ferrosky_astrometry::IersCache;
use ferrosky_astrometry::coords_atlas::HorizonPoint;
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::{EventBus, Stamped};
use ferrosky_core::clock::Clock;
use ferrosky_core::coords::Site;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::{GenericHeader, HeaderValue, ImageType};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{DeviceManager, EquipmentEvent};
use ferrosky_imaging::{ExtraHeadersFn, ImageRecord, ImagingEvent};
use ferrosky_profile::settings::{SchedulerSettings, Settings, SiteSettings};
use ferrosky_profile::{Profile, ProfileStore};
use ferrosky_scheduler::RuleWeights;
use ferrosky_scheduler::engine::{Engine, VisitEnd};
use ferrosky_scheduler::example::{dark_time, example_project};
use ferrosky_scheduler::grading::{grade, release_delayed};
use ferrosky_scheduler::ledger::{
    FrameEntry, FrameMetrics, Grade, GradeReason, Ledger, LedgerLine, TargetProgress,
};
use ferrosky_scheduler::model::Project;
use ferrosky_scheduler::planner::{
    Outcome, Overheads, PlanError, PlannerSettings, Snapshot, Visit, next_cadence,
};
use ferrosky_scheduler::preview::{Preview, PreviewInput, PreviewOptions, preview};
use ferrosky_scheduler::sky::{NightContext, SiteModel, SkyError};
use ferrosky_scheduler::store::plans::StoredPlan;
use ferrosky_scheduler::store::{ProjectStore, StoreError, StoredProject};
use ferrosky_scheduler::validate::{MAX_PROJECTS, Violation};
use ferrosky_scheduler::wire::{
    FramePage, FrameQuery, GradeChoice, PlanSummary, ProjectList, SchedulerDecisionEvent,
    SchedulerFrameEvent, SchedulerProgressEvent, SchedulerProjectEvent, SchedulerStatus,
    SchedulerVisitEvent, UnreadableFile, VisitState, grade_name,
};
use jiff::Timestamp;
use parking_lot::Mutex;
use tokio::sync::{broadcast, mpsc, watch};
use uuid::Uuid;

use crate::events::Event;

#[cfg(test)]
mod tests;

/// Capacity of the grading queue; a frame that does not fit stays `pending`.
const GRADING_QUEUE: usize = 64;
/// Default page of the frame list.
const FRAMES_DEFAULT: u32 = 100;
/// Largest page of the frame list.
const FRAMES_MAX: u32 = 500;

/// An event of the scheduler on the application bus (topics `scheduler.*`).
#[derive(Clone, Debug)]
pub enum SchedulerEvent {
    /// The last decision changed (a state event, topic `scheduler.decision`).
    Decision(SchedulerDecisionEvent),
    /// A visit started or ended (`scheduler.visit`).
    Visit(SchedulerVisitEvent),
    /// Progress of a project changed (a state event keyed by the project, `scheduler.progress`).
    Progress(SchedulerProgressEvent),
    /// A frame was booked or graded (`scheduler.frame`).
    Frame(SchedulerFrameEvent),
    /// A project changed (`scheduler.project`).
    Project(SchedulerProjectEvent),
}

/// Why a scheduler call failed.
#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    /// The active profile has no valid observing site.
    #[error("the active profile has no valid observing site")]
    NoSite,
    /// A sky calculation or a worker failed.
    #[error("the night plan is unavailable: {0}")]
    Unavailable(String),
    /// A request or a profile setting is invalid.
    #[error("invalid scheduler input ({} violation(s))", .0.len())]
    Invalid(Vec<Violation>),
    /// No such project.
    #[error("project {0} not found")]
    ProjectNotFound(Uuid),
    /// The project is being imaged right now.
    #[error("project {0} has a running visit")]
    ProjectActive(Uuid),
    /// No such target in any project.
    #[error("target {0} not found")]
    TargetNotFound(Uuid),
    /// No such frame in the project.
    #[error("frame {0} not found")]
    FrameNotFound(Uuid),
    /// No such saved plan.
    #[error("plan {0} not found")]
    PlanNotFound(Uuid),
    /// Neither this night nor the next one has two dark hours.
    #[error("the coming night does not get dark for two hours")]
    NoDarkTime,
    /// No decision has been made yet.
    #[error("no decision has been made yet")]
    NoDecision,
    /// The project store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// A store `NotFound` for a known project id becomes the typed error.
fn not_found(error: StoreError, id: Uuid) -> SchedulerError {
    match error {
        StoreError::NotFound => SchedulerError::ProjectNotFound(id),
        other => SchedulerError::Store(other),
    }
}

/// A missing plan becomes the typed error with its id.
fn plan_error(error: StoreError, id: Uuid) -> SchedulerError {
    match error {
        StoreError::PlanNotFound => SchedulerError::PlanNotFound(id),
        other => SchedulerError::Store(other),
    }
}

fn violation(pointer: &str, message: &str) -> SchedulerError {
    SchedulerError::Invalid(vec![Violation {
        pointer: pointer.to_owned(),
        message: message.to_owned(),
    }])
}

impl From<PlanError> for SchedulerError {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::NoSite | PlanError::Sky(SkyError::SiteInvalid) => Self::NoSite,
            PlanError::Sky(other) => Self::Unavailable(other.to_string()),
        }
    }
}

impl From<SkyError> for SchedulerError {
    fn from(error: SkyError) -> Self {
        PlanError::from(error).into()
    }
}

/// What the service needs from the daemon.
pub struct SchedulerDeps {
    /// Directory of the project store (`<data>/scheduler`).
    pub data: PathBuf,
    /// Profiles: site, horizon, filters and preferences.
    pub profiles: Arc<ProfileStore>,
    /// The application bus.
    pub bus: EventBus<Event>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Devices, for the safety monitor.
    pub equipment: Arc<DeviceManager>,
    /// Earth orientation data, when configured.
    pub iers: Option<Arc<IersCache>>,
    /// Stops the background tasks.
    pub shutdown: CancellationToken,
}

/// The visit whose keywords frames carry.
#[derive(Clone, Copy, Debug)]
struct VisitIds {
    project_id: Uuid,
    target_id: Uuid,
    started_at: Timestamp,
}

/// Synchronous mirror of the engine for status reads.
#[derive(Default)]
struct View {
    visit: Option<Visit>,
    last: Option<Outcome>,
    pin_next: Option<Uuid>,
    skipped: Vec<Uuid>,
    last_decision_at: Option<Timestamp>,
    /// Number of the newest started decision, and of the one shown.
    asked: u64,
    shown: u64,
}

/// What invalidates cached plans when the profile changes.
#[derive(Clone, PartialEq)]
struct Fingerprint {
    site: SiteSettings,
    filters: Vec<String>,
    scheduler: SchedulerSettings,
    dither_every: u32,
}

impl Fingerprint {
    fn of(settings: &Settings) -> Self {
        Self {
            site: settings.site.clone(),
            filters: filter_names(settings),
            scheduler: settings.scheduler.clone(),
            dither_every: settings.guiding.dither.every_n_exposures,
        }
    }
}

struct NightSlot {
    key: u64,
    night: Arc<NightContext>,
}

struct GradeJob {
    project_id: Uuid,
    image_id: Uuid,
}

/// Everything one planning call reads, owned so it can move to the blocking pool.
struct Inputs {
    now: Timestamp,
    site: Arc<SiteModel>,
    night: Arc<NightContext>,
    projects: Vec<Project>,
    ledgers: HashMap<Uuid, Arc<Ledger>>,
    filters: Vec<String>,
    safe: bool,
    settings: PlannerSettings,
}

impl Inputs {
    fn progress(&self) -> HashMap<Uuid, Vec<TargetProgress>> {
        let throttle = self.settings.exposure_throttle_percent;
        self.projects
            .iter()
            .map(|project| {
                let progress = self.ledgers.get(&project.id).map_or_else(
                    || Ledger::new().progress(project, throttle),
                    |ledger| ledger.progress(project, throttle),
                );
                (project.id, progress)
            })
            .collect()
    }

    fn cadence(&self) -> HashMap<Uuid, (Uuid, u32)> {
        let mut cadence = HashMap::new();
        for project in &self.projects {
            let Some(ledger) = self.ledgers.get(&project.id) else {
                continue;
            };
            for target in &project.targets {
                if let Some(pointer) = ledger.cadence(target.id) {
                    cadence.insert(target.id, pointer);
                }
            }
        }
        cadence
    }

    fn with_snapshot<R>(&self, run: impl FnOnce(&Snapshot<'_>) -> R) -> R {
        let progress = self.progress();
        let cadence = self.cadence();
        run(&Snapshot {
            now: self.now,
            site: &self.site,
            night: &self.night,
            projects: &self.projects,
            progress: &progress,
            cadence: &cadence,
            filters: &self.filters,
            safe: self.safe,
            previous: None,
            pin_next: None,
            skipped: &[],
            settings: &self.settings,
        })
    }
}

fn filter_names(settings: &Settings) -> Vec<String> {
    settings.filters.iter().map(|f| f.name.clone()).collect()
}

/// The planner preferences of a profile; the default project template is checked here because
/// the profile crate does not know the project model.
fn planner_settings(settings: &Settings) -> Result<PlannerSettings, SchedulerError> {
    let s = &settings.scheduler;
    if let Some(template) = &s.default_project {
        let violations = match serde_json::from_value::<Project>(template.clone()) {
            Ok(project) => project.validate(),
            Err(error) => vec![Violation {
                pointer: String::new(),
                message: error.to_string(),
            }],
        };
        if !violations.is_empty() {
            return Err(SchedulerError::Invalid(
                violations
                    .into_iter()
                    .map(|v| Violation {
                        pointer: format!("/scheduler/defaultProject{}", v.pointer),
                        message: v.message,
                    })
                    .collect(),
            ));
        }
    }
    let dither = settings.guiding.dither.every_n_exposures;
    Ok(PlannerSettings {
        weights: RuleWeights {
            priority: s.weights.priority,
            percent_complete: s.weights.percent_complete,
            setting_soonest: s.weights.setting_soonest,
            meridian_window: s.weights.meridian_window,
            stickiness: s.weights.stickiness,
            moon_tolerance: s.weights.moon_tolerance,
        },
        exposure_throttle_percent: s.exposure_throttle_percent,
        idle_wait_max_s: s.idle_wait_max_s,
        overheads: Overheads {
            target_change_s: s.overheads.target_change_s,
            filter_change_s: s.overheads.filter_change_s,
            autofocus_s: s.overheads.autofocus_s,
            flip_s: s.overheads.flip_s,
            dither_s: s.overheads.dither_s,
        },
        dither_every: (dither > 0).then_some(dither),
        autofocus_after_minutes: None,
    })
}

/// The site model of a profile. The flip pause is not part of the profile (the sequence's flip
/// trigger owns it), so none is modelled.
#[must_use]
pub fn site_model(site: &SiteSettings, iers: Option<Arc<IersCache>>) -> SiteModel {
    let mut horizon: Vec<HorizonPoint> = site
        .horizon
        .iter()
        .map(|p| HorizonPoint {
            azimuth_deg: p.azimuth_deg,
            altitude_deg: p.altitude_deg,
        })
        .collect();
    horizon.sort_by(|a, b| a.azimuth_deg.total_cmp(&b.azimuth_deg));
    SiteModel {
        site: Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        },
        horizon,
        iers,
        flip_pause: None,
    }
}

fn join_error(error: &tokio::task::JoinError) -> SchedulerError {
    SchedulerError::Unavailable(format!("the planner task failed: {error}"))
}

/// The scheduler of one daemon.
pub struct SchedulerService {
    store: ProjectStore,
    engine: Arc<tokio::sync::Mutex<Engine>>,
    /// Serialises bookings against planning: a decision waits for a booking in flight.
    booking: tokio::sync::Mutex<()>,
    night: Mutex<Option<NightSlot>>,
    last_night: Mutex<Option<Timestamp>>,
    view: Mutex<View>,
    valid: AtomicBool,
    keywords: Arc<Mutex<Option<VisitIds>>>,
    grading: mpsc::Sender<GradeJob>,
    fingerprint: Mutex<Fingerprint>,
    last_safe: Mutex<Option<bool>>,
    deps: SchedulerDeps,
}

impl SchedulerService {
    /// Open the store and start the booking, grading and profile tasks.
    ///
    /// # Errors
    ///
    /// Fails when the store directory cannot be opened.
    pub async fn start(deps: SchedulerDeps) -> Result<Arc<Self>, StoreError> {
        let store = ProjectStore::open(deps.data.clone()).await?;
        let (grading, grading_rx) = mpsc::channel(GRADING_QUEUE);
        let fingerprint = Fingerprint::of(&deps.profiles.active().settings);
        let bus_rx = deps.bus.subscribe();
        let profile_rx = deps.profiles.subscribe();
        let service = Arc::new(Self {
            store,
            engine: Arc::new(tokio::sync::Mutex::new(Engine::new())),
            booking: tokio::sync::Mutex::new(()),
            night: Mutex::new(None),
            last_night: Mutex::new(None),
            view: Mutex::new(View::default()),
            valid: AtomicBool::new(false),
            keywords: Arc::new(Mutex::new(None)),
            grading,
            fingerprint: Mutex::new(fingerprint),
            last_safe: Mutex::new(None),
            deps,
        });
        tokio::spawn(Arc::clone(&service).run_events(bus_rx));
        tokio::spawn(Arc::clone(&service).run_profile(profile_rx));
        tokio::spawn(Arc::clone(&service).run_grading(grading_rx));
        Ok(service)
    }

    /// The source of the `FSKPROJ` and `FSKTARG` cards: only frames whose exposure began inside
    /// a visit carry them.
    #[must_use]
    pub fn headers(&self) -> ExtraHeadersFn {
        let keywords = Arc::clone(&self.keywords);
        Arc::new(move |start, _end| {
            let Some(ids) = *keywords.lock() else {
                return Vec::new();
            };
            if start < ids.started_at {
                return Vec::new();
            }
            vec![
                card(
                    "FSKPROJ",
                    ids.project_id.simple().to_string(),
                    "Ferrosky scheduler project",
                ),
                card(
                    "FSKTARG",
                    ids.target_id.simple().to_string(),
                    "Ferrosky scheduler target",
                ),
            ]
        })
    }

    fn emit(&self, event: SchedulerEvent) {
        self.deps.bus.emit(Event::Scheduler(Arc::new(event)));
    }

    fn settings(&self) -> SchedulerSettings {
        self.deps.profiles.active().settings.scheduler.clone()
    }

    fn safe(&self) -> bool {
        self.deps
            .equipment
            .safety_monitor()
            .filter(|monitor| monitor.is_connected())
            .and_then(|monitor| monitor.state().status)
            .and_then(|status| status.safe)
            .unwrap_or(true)
    }

    /// Mirror the engine into the synchronous view; call with the engine lock held.
    fn refresh(&self, engine: &Engine) {
        self.valid.store(engine.visit_valid(), Ordering::Release);
        *self.keywords.lock() = engine.visit().map(|visit| VisitIds {
            project_id: visit.project_id,
            target_id: visit.target_id,
            started_at: visit.started_at,
        });
        let mut view = self.view.lock();
        view.visit = engine.visit().cloned();
        view.pin_next = engine.pin();
        view.skipped = engine.skipped().to_vec();
    }

    /// The number of a new decision; take it before reading what the decision depends on.
    fn decision_number(&self) -> u64 {
        let mut view = self.view.lock();
        view.asked += 1;
        view.asked
    }

    /// Show a decision, unless one that was started later is already shown: on a busy computer
    /// a slow one would bring back an older state of the profile and the projects.
    fn publish_decision(&self, number: u64, at: Timestamp, outcome: &Outcome) {
        let mut view = self.view.lock();
        if number < view.shown {
            return;
        }
        view.shown = number;
        view.last = Some(outcome.clone());
        view.last_decision_at = Some(at);
        // With the lock, so that the events keep this order.
        self.emit(SchedulerEvent::Decision(SchedulerDecisionEvent::new(
            at, outcome,
        )));
    }

    /// The night that holds `at` for this site, cached for its life.
    async fn night_for(
        &self,
        site: &Arc<SiteModel>,
        at: Timestamp,
    ) -> Result<Arc<NightContext>, SchedulerError> {
        let key = site.key();
        if let Some(slot) = self.night.lock().as_ref()
            && slot.key == key
            && slot.night.night.start <= at
            && at < slot.night.night.end
        {
            return Ok(Arc::clone(&slot.night));
        }
        let owned = Arc::clone(site);
        let night = tokio::task::spawn_blocking(move || NightContext::compute(&owned, at))
            .await
            .map_err(|e| join_error(&e))??;
        let night = Arc::new(night);
        *self.night.lock() = Some(NightSlot {
            key,
            night: Arc::clone(&night),
        });
        Ok(night)
    }

    async fn inputs(&self, at: Timestamp) -> Result<Inputs, SchedulerError> {
        let profile = self.deps.profiles.active();
        let settings = planner_settings(&profile.settings)?;
        let site = Arc::new(site_model(&profile.settings.site, self.deps.iers.clone()));
        let night = self.night_for(&site, at).await?;
        let stored = self.store.list();
        let ledgers = stored
            .iter()
            .filter_map(|s| {
                self.store
                    .ledger(s.project.id)
                    .map(|ledger| (s.project.id, ledger))
            })
            .collect();
        Ok(Inputs {
            now: at,
            site,
            night,
            projects: stored.into_iter().map(|s| s.project).collect(),
            ledgers,
            filters: filter_names(&profile.settings),
            safe: self.safe(),
            settings,
        })
    }

    /// Decide the next action for the sequence host and record the visit it starts or
    /// continues.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::NoSite`] without a valid site, [`SchedulerError::Unavailable`] when the
    /// sky calculation fails.
    pub async fn next(&self) -> Result<Outcome, SchedulerError> {
        let _booking = self.booking.lock().await;
        let number = self.decision_number();
        let now = self.deps.clock.now();
        let inputs = self.inputs(now).await?;
        let night_start = inputs.night.night.start;
        let mut guard = Arc::clone(&self.engine).lock_owned().await;
        let rolled = {
            let mut last = self.last_night.lock();
            let rolled = last.is_some_and(|start| start != night_start);
            *last = Some(night_start);
            rolled
        };
        if rolled {
            guard.new_night();
        }
        let before = guard.visit().cloned();
        let (guard, result) = tokio::task::spawn_blocking(move || {
            let result = inputs.with_snapshot(|snapshot| guard.next(snapshot));
            (guard, result)
        })
        .await
        .map_err(|e| join_error(&e))?;
        let outcome = result?;
        self.refresh(&guard);
        let after = guard.visit().cloned();
        let why = guard.ended();
        drop(guard);
        self.visit_events(before.as_ref(), after.as_ref(), why);
        self.publish_decision(number, now, &outcome);
        Ok(outcome)
    }

    fn visit_events(&self, before: Option<&Visit>, after: Option<&Visit>, why: Option<VisitEnd>) {
        match (before, after) {
            (Some(old), Some(new)) if old.target_id != new.target_id => {
                self.emit(ended(old, Some(VisitEnd::Switched)));
                self.emit(started(new));
            }
            (None, Some(new)) => self.emit(started(new)),
            (Some(old), None) => self.emit(ended(old, why)),
            _ => {}
        }
    }

    /// Whether the current visit is still valid; read by `condition.schedulerVisit`.
    #[must_use]
    pub fn visit_valid(&self) -> bool {
        self.valid.load(Ordering::Acquire)
    }

    /// End the current visit (the sequence stopped or an instruction failed).
    pub fn end_visit(self: &Arc<Self>, why: VisitEnd) {
        self.valid.store(false, Ordering::Release);
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut engine = service.engine.lock().await;
            let old = engine.visit().cloned();
            engine.end_visit(why);
            service.refresh(&engine);
            drop(engine);
            if let Some(old) = old {
                service.emit(ended(&old, Some(why)));
            }
        });
    }

    /// Whether a saved image has reached this project's durable ledger.
    #[must_use]
    pub fn frame_booked(&self, project: Uuid, image: Uuid) -> bool {
        self.store
            .ledger(project)
            .is_some_and(|ledger| ledger.frame(image).is_some())
    }

    /// The scheduler's status.
    #[must_use]
    pub fn status(&self) -> SchedulerStatus {
        let view = self.view.lock();
        SchedulerStatus {
            running: view.visit.is_some() && self.visit_valid(),
            visit: view.visit.clone(),
            last: view.last.clone(),
            pin_next: view.pin_next,
            skipped: view.skipped.clone(),
            last_decision_at: view.last_decision_at,
        }
    }

    /// The last decision shown (made by [`SchedulerService::next`] or re-evaluated after an
    /// event).
    ///
    /// # Errors
    ///
    /// [`SchedulerError::NoDecision`] before the first one.
    pub fn decision(&self) -> Result<Outcome, SchedulerError> {
        self.view
            .lock()
            .last
            .clone()
            .ok_or(SchedulerError::NoDecision)
    }

    /// What the planner would decide at `at` (now by default), without recording anything.
    ///
    /// # Errors
    ///
    /// As [`SchedulerService::next`].
    pub async fn evaluate(&self, at: Option<Timestamp>) -> Result<Outcome, SchedulerError> {
        let at = at.unwrap_or_else(|| self.deps.clock.now());
        let inputs = self.inputs(at).await?;
        let mut guard = Arc::clone(&self.engine).lock_owned().await;
        let (_guard, result) = tokio::task::spawn_blocking(move || {
            let result = inputs.with_snapshot(|snapshot| guard.peek(snapshot));
            (guard, result)
        })
        .await
        .map_err(|e| join_error(&e))?;
        Ok(result?)
    }

    /// Simulate the night from `at` (now by default) to `until` (the end of the night). No
    /// store, engine or event changes.
    ///
    /// # Errors
    ///
    /// As [`SchedulerService::next`].
    pub async fn preview(
        &self,
        at: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> Result<Preview, SchedulerError> {
        let mut start = at.unwrap_or_else(|| self.deps.clock.now());
        let mut inputs = self.inputs(start).await?;
        // The night lasts until noon. After its dusk and dawn, tonight is the next one. Only the
        // preview looks ahead: a run ends in the morning instead of waiting for the evening.
        let dark = inputs.night.twilight[2].intervals().last();
        let morning = at.is_none() && dark.is_some_and(|[_, dawn]| *dawn <= start);
        if morning {
            start = inputs.night.night.end;
            let site = Arc::clone(&inputs.site);
            inputs.now = start;
            inputs.night = Arc::new(
                tokio::task::spawn_blocking(move || NightContext::compute(&site, start))
                    .await
                    .map_err(|e| join_error(&e))??,
            );
        }
        let (previous, pin_next, skipped) = if morning {
            (None, None, Vec::new())
        } else {
            let engine = self.engine.lock().await;
            (
                engine.visit().cloned(),
                engine.pin(),
                engine.skipped().to_vec(),
            )
        };
        tokio::task::spawn_blocking(move || {
            let ledgers: HashMap<Uuid, Ledger> = inputs
                .ledgers
                .iter()
                .map(|(id, ledger)| (*id, (**ledger).clone()))
                .collect();
            let input = PreviewInput {
                site: &inputs.site,
                night: &inputs.night,
                projects: &inputs.projects,
                ledgers: &ledgers,
                filters: &inputs.filters,
                settings: &inputs.settings,
                previous: previous.as_ref(),
                pin_next,
                skipped: &skipped,
            };
            let options = PreviewOptions {
                start,
                until,
                ..PreviewOptions::default()
            };
            preview(&input, &options)
        })
        .await
        .map_err(|e| join_error(&e))?
        .map_err(SchedulerError::from)
    }

    /// Re-decide after an event and publish the result as `scheduler.decision` without
    /// recording a visit. Failures are logged: an event must not fail because the plan cannot
    /// be calculated.
    async fn republish(&self) {
        let number = self.decision_number();
        let now = self.deps.clock.now();
        match self.evaluate(Some(now)).await {
            Ok(outcome) => self.publish_decision(number, now, &outcome),
            Err(error) => tracing::debug!(%error, "the scheduler decision was not refreshed"),
        }
    }

    /// Mark the running visit invalid and publish a fresh decision.
    async fn invalidate(&self, why: VisitEnd) {
        {
            let mut engine = self.engine.lock().await;
            engine.invalidate(why);
            self.refresh(&engine);
        }
        self.republish().await;
    }

    // ----- projects -------------------------------------------------------------------------

    /// All projects by rank and the store files that could not be read.
    #[must_use]
    pub fn projects(&self) -> ProjectList {
        ProjectList {
            projects: self.store.list(),
            unreadable: self
                .store
                .unreadable()
                .iter()
                .map(|u| UnreadableFile {
                    path: u.path.display().to_string(),
                    message: u.message.clone(),
                })
                .collect(),
        }
    }

    /// One project.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::ProjectNotFound`].
    pub fn project(&self, id: Uuid) -> Result<StoredProject, SchedulerError> {
        self.store
            .get(id)
            .ok_or(SchedulerError::ProjectNotFound(id))
    }

    /// Add a project at the end of the priority order.
    ///
    /// # Errors
    ///
    /// The store's validation and limit errors.
    pub async fn create_project(&self, project: Project) -> Result<StoredProject, SchedulerError> {
        let stored = self.store.create(project).await?;
        self.project_changed(stored.project.id, Some(&stored.revision))
            .await;
        Ok(stored)
    }

    /// Replace a project; the visit of an edited running target ends at the next check.
    ///
    /// # Errors
    ///
    /// The store's errors (not found, changed, invalid).
    pub async fn replace_project(
        &self,
        id: Uuid,
        if_match: Option<&str>,
        project: Project,
    ) -> Result<StoredProject, SchedulerError> {
        let stored = self
            .store
            .replace(id, if_match, project)
            .await
            .map_err(|error| not_found(error, id))?;
        self.project_changed(id, Some(&stored.revision)).await;
        Ok(stored)
    }

    /// Delete a project and its ledger.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::ProjectActive`] during its visit, else the store's errors.
    pub async fn delete_project(
        &self,
        id: Uuid,
        if_match: Option<&str>,
    ) -> Result<(), SchedulerError> {
        {
            let engine = self.engine.lock().await;
            if engine.visit().is_some_and(|visit| visit.project_id == id) {
                return Err(SchedulerError::ProjectActive(id));
            }
        }
        self.store
            .delete(id, if_match)
            .await
            .map_err(|error| not_found(error, id))?;
        self.project_changed(id, None).await;
        Ok(())
    }

    /// The saved night plans by name.
    ///
    /// # Errors
    ///
    /// The store's I/O errors.
    pub async fn plans(&self) -> Result<Vec<PlanSummary>, SchedulerError> {
        let plans = self.store.plans().await?;
        Ok(plans.iter().map(StoredPlan::summary).collect())
    }

    /// Save the current projects as a named plan; a plan with this name is replaced.
    ///
    /// # Errors
    ///
    /// The store's errors (invalid name, no projects, limit).
    pub async fn save_plan(&self, name: &str) -> Result<PlanSummary, SchedulerError> {
        let projects = self.store.list().into_iter().map(|s| s.project).collect();
        Ok(self.store.save_plan(name, projects).await?.summary())
    }

    /// Delete a saved plan; the projects stay.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::PlanNotFound`].
    pub async fn delete_plan(&self, id: Uuid) -> Result<(), SchedulerError> {
        self.store
            .delete_plan(id)
            .await
            .map_err(|error| plan_error(error, id))
    }

    /// Save an example plan for the coming night: four well-known targets that follow each
    /// other while they stand high at the site of the profile.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::NoSite`], [`SchedulerError::NoDarkTime`] and the store's errors.
    pub async fn example_plan(&self, name: &str) -> Result<PlanSummary, SchedulerError> {
        let profile = self.deps.profiles.active();
        let settings = planner_settings(&profile.settings)?;
        let site = Arc::new(site_model(&profile.settings.site, self.deps.iers.clone()));
        let now = self.deps.clock.now();
        let mut night = self.night_for(&site, now).await?;
        if dark_time(&night, now).is_none() {
            // The rest of this night is too short: plan the next one.
            let (owned, next) = (Arc::clone(&site), night.night.end);
            night = Arc::new(
                tokio::task::spawn_blocking(move || NightContext::compute(&owned, next))
                    .await
                    .map_err(|e| join_error(&e))??,
            );
        }
        let filters = filter_names(&profile.settings);
        let title = name.trim().to_owned();
        let project = tokio::task::spawn_blocking(move || {
            example_project(
                &site,
                &night,
                now,
                &title,
                &filters,
                settings.exposure_throttle_percent,
            )
        })
        .await
        .map_err(|e| join_error(&e))?
        .ok_or(SchedulerError::NoDarkTime)?;
        Ok(self.store.save_plan(name, vec![project]).await?.summary())
    }

    /// Bring a saved plan back: its projects return as they were saved, in their order and with
    /// the progress they have made since. Projects that are not in the plan are switched off
    /// and stay below; nothing is deleted.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::PlanNotFound`] and the store's errors.
    pub async fn load_plan(&self, id: Uuid) -> Result<ProjectList, SchedulerError> {
        let plan = self
            .store
            .plan(id)
            .await
            .map_err(|error| plan_error(error, id))?;
        let mut order: Vec<Uuid> = plan.projects.iter().map(|project| project.id).collect();
        let current = self.store.list();
        let new = order
            .iter()
            .filter(|id| self.store.get(**id).is_none())
            .count();
        if current.len() + new > MAX_PROJECTS {
            return Err(StoreError::Limit.into());
        }
        for project in plan.projects {
            if self.store.get(project.id).is_some() {
                self.store.replace(project.id, None, project).await?;
            } else {
                self.store.create(project).await?;
            }
        }
        for stored in current {
            let mut project = stored.project;
            if order.contains(&project.id) {
                continue;
            }
            order.push(project.id);
            if project.enabled {
                project.enabled = false;
                self.store.replace(project.id, None, project).await?;
            }
        }
        self.set_order(&order).await?;
        for id in order {
            self.publish_progress(id);
        }
        Ok(self.projects())
    }

    /// Set the priority order.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::Invalid`] with pointer `/order` unless `order` lists every project once.
    pub async fn set_order(&self, order: &[Uuid]) -> Result<(), SchedulerError> {
        self.store.set_order(order).await?;
        for id in order {
            let revision = self.store.get(*id).map(|s| s.revision);
            self.emit(SchedulerEvent::Project(SchedulerProjectEvent {
                id: *id,
                revision,
                deleted: false,
            }));
        }
        self.invalidate(VisitEnd::Invalidated).await;
        Ok(())
    }

    async fn project_changed(&self, id: Uuid, revision: Option<&str>) {
        self.emit(SchedulerEvent::Project(SchedulerProjectEvent {
            id,
            revision: revision.map(str::to_owned),
            deleted: revision.is_none(),
        }));
        if revision.is_some() {
            self.publish_progress(id);
        }
        self.invalidate(VisitEnd::Invalidated).await;
    }

    /// Progress of every target of a project.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::ProjectNotFound`].
    pub fn progress(&self, id: Uuid) -> Result<Vec<TargetProgress>, SchedulerError> {
        let stored = self.project(id)?;
        let ledger = self
            .store
            .ledger(id)
            .ok_or(SchedulerError::ProjectNotFound(id))?;
        Ok(ledger.progress(&stored.project, self.settings().exposure_throttle_percent))
    }

    fn publish_progress(&self, id: Uuid) {
        if let Ok(targets) = self.progress(id) {
            self.emit(SchedulerEvent::Progress(SchedulerProgressEvent {
                project_id: id,
                targets,
            }));
        }
    }

    /// One page of a project's frames in booking order.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::ProjectNotFound`], [`SchedulerError::Invalid`] for a bad query.
    pub fn frames(&self, id: Uuid, query: &FrameQuery) -> Result<FramePage, SchedulerError> {
        self.project(id)?;
        let limit = query.limit.unwrap_or(FRAMES_DEFAULT);
        if !(1..=FRAMES_MAX).contains(&limit) {
            return Err(violation("/limit", "must be between 1 and 500"));
        }
        let wanted = match query.grade.as_deref() {
            None => None,
            Some(name @ ("pending" | "accepted" | "rejected")) => Some(name),
            Some(_) => {
                return Err(violation("/grade", "must be pending, accepted or rejected"));
            }
        };
        let from = match &query.cursor {
            None => 0,
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| violation("/cursor", "is not a cursor of this list"))?,
        };
        let ledger = self
            .store
            .ledger(id)
            .ok_or(SchedulerError::ProjectNotFound(id))?;
        let mut page = Vec::new();
        let mut next = None;
        for (index, frame) in ledger.frames().iter().enumerate().skip(from) {
            let matches = query.target_id.is_none_or(|t| t == frame.target_id)
                && query.goal_id.is_none_or(|g| g == frame.goal_id)
                && wanted.is_none_or(|name| name == grade_name(&frame.grade));
            if !matches {
                continue;
            }
            if page.len() == limit as usize {
                next = Some(index.to_string());
                break;
            }
            page.push(frame.clone());
        }
        Ok(FramePage { frames: page, next })
    }

    /// Set the grade of a frame by hand; the grade is final.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::FrameNotFound`] unless the frame belongs to the project.
    pub async fn grade_frame(
        &self,
        project: Uuid,
        image: Uuid,
        choice: GradeChoice,
    ) -> Result<FrameEntry, SchedulerError> {
        self.project(project)?;
        let known = self
            .store
            .ledger(project)
            .is_some_and(|ledger| ledger.frame(image).is_some());
        if !known {
            return Err(SchedulerError::FrameNotFound(image));
        }
        let grade = match choice {
            GradeChoice::Accepted => Grade::Accepted,
            GradeChoice::Rejected => Grade::Rejected {
                reasons: vec![GradeReason::Manual],
            },
        };
        self.store
            .append(
                project,
                LedgerLine::Graded {
                    image_id: image,
                    grade,
                    manual: true,
                },
            )
            .await?;
        let entry = self
            .store
            .ledger(project)
            .and_then(|ledger| ledger.frame(image).cloned())
            .ok_or(SchedulerError::FrameNotFound(image))?;
        self.emit(SchedulerEvent::Frame(SchedulerFrameEvent {
            project_id: project,
            entry: entry.clone(),
        }));
        self.publish_progress(project);
        self.recheck(project).await;
        Ok(entry)
    }

    // ----- pin and skip ---------------------------------------------------------------------

    fn target_exists(&self, target: Uuid) -> bool {
        self.store
            .list()
            .iter()
            .any(|s| s.project.targets.iter().any(|t| t.id == target))
    }

    /// Run `target` first the next time it is ready; `None` clears the pin.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::TargetNotFound`].
    pub async fn pin(&self, target: Option<Uuid>) -> Result<(), SchedulerError> {
        if let Some(target) = target
            && !self.target_exists(target)
        {
            return Err(SchedulerError::TargetNotFound(target));
        }
        {
            let mut engine = self.engine.lock().await;
            engine.pin_next(target);
            self.refresh(&engine);
        }
        self.invalidate(VisitEnd::Invalidated).await;
        Ok(())
    }

    /// Skip `target` for the rest of the night.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::TargetNotFound`].
    pub async fn skip(&self, target: Uuid) -> Result<(), SchedulerError> {
        if !self.target_exists(target) {
            return Err(SchedulerError::TargetNotFound(target));
        }
        {
            let mut engine = self.engine.lock().await;
            engine.skip_tonight(target);
            self.refresh(&engine);
        }
        self.republish().await;
        Ok(())
    }

    // ----- events ---------------------------------------------------------------------------

    async fn run_events(self: Arc<Self>, mut rx: broadcast::Receiver<Stamped<Event>>) {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            tokio::select! {
                () = self.deps.shutdown.cancelled() => break,
                received = rx.recv() => match received {
                    Ok(stamped) => match stamped.event {
                        Event::Imaging(ImagingEvent::Saved(record)) => self.on_saved(&record).await,
                        Event::Equipment(EquipmentEvent::AuxiliaryStateChanged { kind })
                        | Event::DeviceState(kind)
                            if matches!(kind, DeviceKind::SafetyMonitor | DeviceKind::Weather) =>
                        {
                            self.on_safety().await;
                        }
                        _ => {}
                    },
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "the scheduler missed bus events");
                        self.on_safety().await;
                    }
                    Err(RecvError::Closed) => break,
                },
            }
        }
    }

    async fn run_profile(self: Arc<Self>, mut rx: watch::Receiver<Arc<Profile>>) {
        loop {
            tokio::select! {
                () = self.deps.shutdown.cancelled() => break,
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let profile = Arc::clone(&rx.borrow_and_update());
                    self.on_profile(&profile).await;
                }
            }
        }
    }

    /// A profile change: site, horizon, filters or preferences invalidate the cached night and
    /// the running visit.
    async fn on_profile(&self, profile: &Profile) {
        let next = Fingerprint::of(&profile.settings);
        let changed = {
            let mut current = self.fingerprint.lock();
            let changed = *current != next;
            *current = next;
            changed
        };
        if changed {
            *self.night.lock() = None;
            self.invalidate(VisitEnd::Invalidated).await;
        }
    }

    /// A safety or weather change: unsafe invalidates the visit; every change refreshes the
    /// decision shown.
    async fn on_safety(&self) {
        let safe = self.safe();
        let changed = {
            let mut last = self.last_safe.lock();
            let changed = *last != Some(safe);
            *last = Some(safe);
            changed
        };
        if !changed {
            return;
        }
        if safe {
            self.republish().await;
        } else {
            self.invalidate(VisitEnd::Invalidated).await;
        }
    }

    /// Book a completed light frame of the current visit.
    async fn on_saved(&self, record: &ImageRecord) {
        if record.image_type != ImageType::Light || !record.saved {
            return;
        }
        let _booking = self.booking.lock().await;
        let attributed = {
            let engine = self.engine.lock().await;
            engine.attribute(
                record.captured_at,
                record.filter.as_deref(),
                record.exposure.as_secs_f64(),
            )
        };
        let Some((project_id, target_id, goal_id)) = attributed else {
            return;
        };
        let Some(stored) = self.store.get(project_id) else {
            return;
        };
        let Some(ledger) = self.store.ledger(project_id) else {
            return;
        };
        if ledger.frame(record.id).is_some() {
            return;
        }
        let grading = stored.project.grading.enabled;
        let stars = record.stars;
        let entry = FrameEntry {
            image_id: record.id,
            target_id,
            goal_id,
            captured_at: record.captured_at,
            filter: record.filter.clone(),
            exposure_s: record.exposure.as_secs_f64(),
            gain: record.gain,
            offset: record.offset,
            binning: u32::from(record.binning),
            metrics: FrameMetrics {
                star_count: stars.map(|s| f64::from(s.count)),
                hfr_px: stars.and_then(|s| s.hfr_px),
                fwhm_px: stars.and_then(|s| s.fwhm_px),
                eccentricity: stars.and_then(|s| s.eccentricity),
                guide_rms_arcsec: record
                    .meta
                    .image
                    .guider_rms
                    .as_ref()
                    .map(|r| r.total_arcsec),
            },
            grade: if grading {
                Grade::Pending
            } else {
                Grade::Accepted
            },
            manual: false,
            file_name: record.file.as_ref().map(|f| f.relative.clone()),
        };
        let pointer = next_cadence(ledger.cadence(target_id), goal_id);
        drop(ledger);
        if let Err(error) = self
            .store
            .append(project_id, LedgerLine::Booked(entry.clone()))
            .await
        {
            tracing::error!(%error, image = %record.id, "a frame could not be booked");
            return;
        }
        let cadence = LedgerLine::Cadence {
            target_id,
            goal_id,
            position: pointer.1,
        };
        if let Err(error) = self.store.append(project_id, cadence).await {
            tracing::error!(%error, "the cadence pointer could not be saved");
        }
        self.emit(SchedulerEvent::Frame(SchedulerFrameEvent {
            project_id,
            entry,
        }));
        self.publish_progress(project_id);
        if grading
            && self
                .grading
                .try_send(GradeJob {
                    project_id,
                    image_id: record.id,
                })
                .is_err()
        {
            tracing::warn!(image = %record.id, "the grading queue is full, the frame stays pending");
        }
        self.recheck(project_id).await;
    }

    /// End the visit once its target has nothing left to take.
    async fn recheck(&self, project_id: Uuid) {
        let (Ok(progress), Ok(stored)) = (self.progress(project_id), self.project(project_id))
        else {
            return;
        };
        let mut engine = self.engine.lock().await;
        let Some(target_id) = engine
            .visit()
            .filter(|v| v.project_id == project_id)
            .map(|v| v.target_id)
        else {
            return;
        };
        let done = stored
            .project
            .targets
            .iter()
            .find(|t| t.id == target_id)
            .zip(progress.iter().find(|p| p.target_id == target_id))
            .is_some_and(|(target, progress)| {
                target.goals.iter().filter(|g| g.enabled).all(|goal| {
                    progress
                        .goals
                        .iter()
                        .find(|p| p.goal_id == goal.id)
                        .is_some_and(|p| p.complete)
                })
            });
        if done {
            engine.invalidate(VisitEnd::Complete);
            self.refresh(&engine);
        }
    }

    // ----- grading --------------------------------------------------------------------------

    async fn run_grading(self: Arc<Self>, mut rx: mpsc::Receiver<GradeJob>) {
        loop {
            tokio::select! {
                () = self.deps.shutdown.cancelled() => break,
                job = rx.recv() => match job {
                    Some(job) => self.grade_job(&job).await,
                    None => break,
                },
            }
        }
    }

    /// Grade the pending frames of the job's goal once grading may start (delayed grading waits
    /// for `delayPercent`). A frame that cannot be graded stays pending; nothing here rejects on
    /// an error.
    async fn grade_job(&self, job: &GradeJob) {
        let Some(stored) = self.store.get(job.project_id) else {
            return;
        };
        let rules = stored.project.grading;
        let Some(ledger) = self.store.ledger(job.project_id) else {
            return;
        };
        let Some(frame) = ledger.frame(job.image_id) else {
            return;
        };
        let throttle = self.settings().exposure_throttle_percent;
        let released = ledger
            .progress(&stored.project, throttle)
            .iter()
            .filter(|t| t.target_id == frame.target_id)
            .flat_map(|t| t.goals.iter())
            .find(|g| g.goal_id == frame.goal_id)
            .is_none_or(|goal| release_delayed(&rules, goal));
        if !released {
            return;
        }
        let pending = ledger.pending(frame.goal_id);
        drop(ledger);
        for image_id in pending {
            let Some(ledger) = self.store.ledger(job.project_id) else {
                return;
            };
            let Some(entry) = ledger.frame(image_id) else {
                continue;
            };
            if entry.grade != Grade::Pending || entry.manual {
                continue;
            }
            let population = ledger.population(entry, rules.population_size as usize);
            let result = grade(&rules, &entry.metrics, &population);
            drop(ledger);
            let line = LedgerLine::Graded {
                image_id,
                grade: result,
                manual: false,
            };
            if let Err(error) = self.store.append(job.project_id, line).await {
                tracing::error!(%error, "a grade could not be saved");
                return;
            }
            if let Some(entry) = self
                .store
                .ledger(job.project_id)
                .and_then(|ledger| ledger.frame(image_id).cloned())
            {
                self.emit(SchedulerEvent::Frame(SchedulerFrameEvent {
                    project_id: job.project_id,
                    entry,
                }));
            }
        }
        self.publish_progress(job.project_id);
        self.recheck(job.project_id).await;
    }
}

fn started(visit: &Visit) -> SchedulerEvent {
    SchedulerEvent::Visit(SchedulerVisitEvent {
        project_id: visit.project_id,
        target_id: visit.target_id,
        state: VisitState::Started,
        why: None,
    })
}

fn ended(visit: &Visit, why: Option<VisitEnd>) -> SchedulerEvent {
    SchedulerEvent::Visit(SchedulerVisitEvent {
        project_id: visit.project_id,
        target_id: visit.target_id,
        state: VisitState::Ended,
        why,
    })
}

fn card(key: &str, value: String, comment: &str) -> GenericHeader {
    GenericHeader {
        key: key.to_owned(),
        value: HeaderValue::Str(value),
        comment: Some(comment.to_owned()),
    }
}

/// Chain two header sources: the cards of `first`, then those of `second`.
#[must_use]
pub fn chain_headers(first: ExtraHeadersFn, second: ExtraHeadersFn) -> ExtraHeadersFn {
    Arc::new(move |start, end| {
        let mut cards = first(start, end);
        cards.extend(second(start, end));
        cards
    })
}
