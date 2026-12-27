// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! "What would run tonight": the [`Engine`] driven against a virtual clock with a modelled
//! acquisition. Every decided exposure costs its length plus the overheads of target change,
//! filter change, refocus, meridian flip and dither; every frame is accepted unless the options
//! reject it; an unsafe period aborts the running frame and waits.

use std::collections::{BTreeMap, HashMap};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::engine::{Engine, VisitEnd};
use crate::ledger::{FrameEntry, FrameMetrics, Grade, Ledger, LedgerLine, TargetProgress};
use crate::model::{MeridianMode, Project};
use crate::planner::{
    Decision, Outcome, PlanError, PlannerSettings, Snapshot, Visit, WaitReason, duration_s,
    next_cadence,
};
use crate::sky::{NightContext, SiteModel};

/// Upper bound on simulated decisions per preview.
const MAX_STEPS: usize = 200_000;

/// What the preview runs on.
#[derive(Clone, Copy, Debug)]
pub struct PreviewInput<'a> {
    /// The site of the active profile.
    pub site: &'a SiteModel,
    /// Tonight's shared sky context.
    pub night: &'a NightContext,
    /// All projects, by rank.
    pub projects: &'a [Project],
    /// Ledger per project id; a missing ledger is empty. The preview works on copies.
    pub ledgers: &'a HashMap<Uuid, Ledger>,
    /// Filter names of the active profile.
    pub filters: &'a [String],
    /// Planner preferences.
    pub settings: &'a PlannerSettings,
    /// The current visit, if one is running.
    pub previous: Option<&'a Visit>,
    /// One-shot pin.
    pub pin_next: Option<Uuid>,
    /// Targets skipped tonight.
    pub skipped: &'a [Uuid],
}

/// Simulation options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewOptions {
    /// Start of the simulation.
    pub start: Timestamp,
    /// End of the simulation; the night's end when `None`.
    pub until: Option<Timestamp>,
    /// Spans in which the safety monitor reports unsafe (tests and what-if).
    pub unsafe_periods: Vec<[Timestamp; 2]>,
    /// Per target: every n-th frame of that target is rejected.
    pub reject: Vec<(Uuid, u32)>,
}

/// A modelled event inside a visit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlanEvent {
    /// Slew and centre on a new target.
    TargetChange(Timestamp),
    /// Filter change.
    FilterChange(Timestamp),
    /// Autofocus.
    Refocus(Timestamp),
    /// Meridian flip.
    MeridianFlip(Timestamp),
}

/// One span of the simulated night.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PreviewBlock {
    /// A visit with its frames per goal (first-seen goal order) and events.
    #[schema(rename_all = "camelCase")]
    Visit {
        /// The target.
        target_id: Uuid,
        /// Its project.
        project_id: Uuid,
        /// Start, including the overheads of the first frame.
        start: Timestamp,
        /// End of the last frame.
        end: Timestamp,
        /// Frames per goal.
        frames: Vec<(Uuid, u32)>,
        /// Modelled events.
        events: Vec<PlanEvent>,
    },
    /// A wait.
    Wait {
        /// Start.
        start: Timestamp,
        /// End.
        end: Timestamp,
        /// Why.
        reason: WaitReason,
    },
}

/// Completion estimate of one project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEstimate {
    /// The project.
    pub project_id: Uuid,
    /// Integration time booked tonight in seconds.
    pub tonight_s: f64,
    /// Integration time still needed after tonight in seconds.
    pub remaining_s: f64,
    /// Nights to completion including tonight; `Some(0)` when already complete, `None` when
    /// nothing runs tonight and work remains.
    pub nights: Option<u32>,
}

/// The simulated night.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// The night as visits and waits.
    pub blocks: Vec<PreviewBlock>,
    /// The first decision with its reasons and scores.
    pub first: Outcome,
    /// Progress per project at the end of the simulation.
    pub progress: BTreeMap<Uuid, Vec<TargetProgress>>,
    /// Nights to completion per project.
    pub estimates: Vec<ProjectEstimate>,
}

/// Mutable simulation state.
struct Sim<'a> {
    input: &'a PreviewInput<'a>,
    options: &'a PreviewOptions,
    engine: Engine,
    ledgers: HashMap<Uuid, Ledger>,
    progress: HashMap<Uuid, Vec<TargetProgress>>,
    cadence: HashMap<Uuid, (Uuid, u32)>,
    blocks: Vec<PreviewBlock>,
    clock: Timestamp,
    end: Timestamp,
    frame_counter: u128,
    target_frames: HashMap<Uuid, u32>,
    /// Filter in the wheel; `None` until the first frame or without filters.
    last_filter: Option<String>,
    last_focus: Option<Timestamp>,
    visit_frames: u32,
    last_frame_end: Option<Timestamp>,
    flipped: bool,
    tonight_s: HashMap<Uuid, f64>,
    decided: bool,
}

fn plus(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.checked_add(by).unwrap_or(at)
}

/// Simulate the night from `options.start`.
///
/// # Errors
///
/// Returns the planner's error.
pub fn preview(input: &PreviewInput<'_>, options: &PreviewOptions) -> Result<Preview, PlanError> {
    let mut sim = Sim::new(input, options);
    let mut first = None;
    for _ in 0..MAX_STEPS {
        if sim.clock >= sim.end {
            break;
        }
        let outcome = sim.decide()?;
        let decision = outcome.decision.clone();
        if first.is_none() {
            first = Some(outcome);
        }
        let carry_on = match decision {
            Decision::Exposure { .. } => sim.expose(&decision),
            Decision::Wait { until, reason, .. } => {
                sim.wait(until, reason);
                true
            }
            Decision::Done => false,
        };
        if !carry_on {
            break;
        }
    }
    let first = match first {
        Some(first) => first,
        None => sim.decide()?,
    };
    let estimates = sim.estimates();
    Ok(Preview {
        blocks: sim.blocks,
        first,
        progress: sim.progress.into_iter().collect(),
        estimates,
    })
}

impl<'a> Sim<'a> {
    fn new(input: &'a PreviewInput<'a>, options: &'a PreviewOptions) -> Self {
        let night_end = input.night.night.end;
        let mut ledgers = HashMap::new();
        let mut progress = HashMap::new();
        let mut cadence = HashMap::new();
        for project in input.projects {
            let ledger = input.ledgers.get(&project.id).cloned().unwrap_or_default();
            progress.insert(
                project.id,
                ledger.progress(project, input.settings.exposure_throttle_percent),
            );
            for target in &project.targets {
                if let Some(pointer) = ledger.cadence(target.id) {
                    cadence.insert(target.id, pointer);
                }
            }
            ledgers.insert(project.id, ledger);
        }
        let mut engine = Engine::new();
        engine.pin_next(input.pin_next);
        Self {
            input,
            options,
            engine,
            ledgers,
            progress,
            cadence,
            blocks: Vec::new(),
            clock: options.start,
            end: options
                .until
                .map_or(night_end, |until| until.min(night_end)),
            frame_counter: 0,
            target_frames: HashMap::new(),
            last_filter: None,
            last_focus: None,
            visit_frames: 0,
            last_frame_end: None,
            flipped: false,
            tonight_s: HashMap::new(),
            decided: false,
        }
    }

    /// The unsafe period containing `at`.
    fn unsafe_at(&self, at: Timestamp) -> Option<[Timestamp; 2]> {
        self.options
            .unsafe_periods
            .iter()
            .copied()
            .find(|[start, end]| *start <= at && at < *end)
    }

    fn decide(&mut self) -> Result<Outcome, PlanError> {
        let input = self.input;
        let snapshot = Snapshot {
            now: self.clock,
            site: input.site,
            night: input.night,
            projects: input.projects,
            progress: &self.progress,
            cadence: &self.cadence,
            filters: input.filters,
            safe: self.unsafe_at(self.clock).is_none(),
            // The running visit only seeds the first decision; the engine tracks the rest.
            previous: if self.decided { None } else { input.previous },
            pin_next: None,
            skipped: input.skipped,
            settings: input.settings,
        };
        let outcome = self.engine.next(&snapshot)?;
        self.decided = true;
        Ok(outcome)
    }

    /// Overheads before the next frame, and the events they belong to.
    fn overheads(&mut self, decision: &Decision, events: &mut Vec<PlanEvent>) -> SignedDuration {
        let Decision::Exposure {
            project_id,
            target_id,
            filter,
            exposure_s,
            new_visit,
            ..
        } = decision
        else {
            return SignedDuration::ZERO;
        };
        let settings = self.input.settings;
        let costs = settings.overheads;
        let mut total = 0.0;
        if *new_visit {
            events.push(PlanEvent::TargetChange(self.clock));
            total += costs.target_change_s;
            self.visit_frames = 0;
            self.last_frame_end = None;
            self.flipped = false;
        }
        if filter.is_some() && self.last_filter != *filter {
            events.push(PlanEvent::FilterChange(self.clock));
            total += costs.filter_change_s;
            self.last_filter.clone_from(filter);
        }
        match (settings.autofocus_after_minutes, self.last_focus) {
            (Some(minutes), Some(last))
                if self.clock.duration_since(last)
                    >= SignedDuration::from_secs(i64::from(minutes) * 60) =>
            {
                events.push(PlanEvent::Refocus(self.clock));
                total += costs.autofocus_s;
                self.last_focus = Some(self.clock);
            }
            (_, None) => self.last_focus = Some(self.clock),
            _ => {}
        }
        if let Some(every) = settings.dither_every
            && every > 0
            && self.visit_frames > 0
            && self.visit_frames.is_multiple_of(every)
        {
            total += costs.dither_s;
        }
        if !self.flipped
            && let Some(transit) = self.transit(*project_id, *target_id)
        {
            let since = self.last_frame_end.unwrap_or(self.clock);
            let finish = plus(self.clock, duration_s(total + exposure_s));
            if since <= transit && transit < finish {
                events.push(PlanEvent::MeridianFlip(self.clock));
                total += costs.flip_s;
                self.flipped = true;
            }
        }
        duration_s(total)
    }

    /// Transit of a target whose project flips at the meridian.
    fn transit(&mut self, project_id: Uuid, target_id: Uuid) -> Option<Timestamp> {
        let project = self.input.projects.iter().find(|p| p.id == project_id)?;
        if !matches!(project.constraints.meridian, MeridianMode::Flip) {
            return None;
        }
        let target = project.targets.iter().find(|t| t.id == target_id)?;
        let windows = self
            .engine
            .windows(self.input.night, self.input.site, project, target)
            .ok()?;
        windows.transit
    }

    /// Simulate one exposure; `false` ends the simulation.
    fn expose(&mut self, decision: &Decision) -> bool {
        let Decision::Exposure {
            project_id,
            target_id,
            goal_id,
            exposure_s,
            new_visit,
            ..
        } = decision
        else {
            return false;
        };
        let decided_at = self.clock;
        let mut events = Vec::new();
        let overhead = self.overheads(decision, &mut events);
        let start = plus(decided_at, overhead);
        let finish = plus(start, duration_s(*exposure_s));
        if finish > self.end {
            return false;
        }
        let interrupted = self
            .options
            .unsafe_periods
            .iter()
            .find(|[from, to]| *from < finish && *to > decided_at)
            .map(|[from, _]| *from);
        if let Some(from) = interrupted {
            self.engine.end_visit(VisitEnd::Stopped);
            self.clock = from.max(plus(decided_at, SignedDuration::from_secs(1)));
            return true;
        }
        self.book(decision, start);
        self.visit_frames += 1;
        self.last_frame_end = Some(finish);
        self.clock = finish;
        self.record_visit(
            *new_visit,
            (*project_id, *target_id, *goal_id),
            [decided_at, finish],
            events,
        );
        true
    }

    fn record_visit(
        &mut self,
        new_visit: bool,
        (project, target, goal): (Uuid, Uuid, Uuid),
        [start, finish]: [Timestamp; 2],
        mut new_events: Vec<PlanEvent>,
    ) {
        if !new_visit
            && let Some(PreviewBlock::Visit {
                target_id,
                end,
                frames,
                events,
                ..
            }) = self.blocks.last_mut()
            && *target_id == target
        {
            *end = finish;
            events.append(&mut new_events);
            match frames.iter_mut().find(|(id, _)| *id == goal) {
                Some((_, count)) => *count += 1,
                None => frames.push((goal, 1)),
            }
            return;
        }
        self.blocks.push(PreviewBlock::Visit {
            target_id: target,
            project_id: project,
            start,
            end: finish,
            frames: vec![(goal, 1)],
            events: new_events,
        });
    }

    /// Book a frame in the copied ledger and refresh progress and cadence.
    fn book(&mut self, decision: &Decision, captured_at: Timestamp) {
        let Decision::Exposure {
            project_id,
            target_id,
            goal_id,
            filter,
            exposure_s,
            gain,
            offset,
            binning,
            ..
        } = decision
        else {
            return;
        };
        let count = self.target_frames.entry(*target_id).or_default();
        *count += 1;
        let rejected = self.options.reject.iter().any(|(target, every)| {
            target == target_id && *every > 0 && count.is_multiple_of(*every)
        });
        self.frame_counter += 1;
        let entry = FrameEntry {
            image_id: Uuid::from_u128(self.frame_counter),
            target_id: *target_id,
            goal_id: *goal_id,
            captured_at,
            filter: filter.clone(),
            exposure_s: *exposure_s,
            gain: *gain,
            offset: *offset,
            binning: binning.unwrap_or(1),
            metrics: FrameMetrics::default(),
            grade: if rejected {
                Grade::Rejected {
                    reasons: Vec::new(),
                }
            } else {
                Grade::Accepted
            },
            manual: false,
            file_name: None,
        };
        let pointer = next_cadence(self.cadence.get(target_id).copied(), *goal_id);
        self.cadence.insert(*target_id, pointer);
        *self.tonight_s.entry(*project_id).or_default() += if rejected { 0.0 } else { *exposure_s };
        let Some(project) = self.input.projects.iter().find(|p| p.id == *project_id) else {
            return;
        };
        let ledger = self.ledgers.entry(*project_id).or_default();
        ledger.book(entry);
        ledger.apply(LedgerLine::Cadence {
            target_id: *target_id,
            goal_id: pointer.0,
            position: pointer.1,
        });
        self.progress.insert(
            *project_id,
            ledger.progress(project, self.input.settings.exposure_throttle_percent),
        );
    }

    fn wait(&mut self, until: Timestamp, reason: WaitReason) {
        let longest = plus(
            self.clock,
            SignedDuration::from_secs(i64::from(self.input.settings.idle_wait_max_s)),
        );
        let mut end = until.min(longest).min(self.end);
        if reason == WaitReason::Unsafe
            && let Some([_, safe_again]) = self.unsafe_at(self.clock)
        {
            end = end.min(safe_again);
        }
        let end = end.max(plus(self.clock, SignedDuration::from_secs(1)));
        if let Some(PreviewBlock::Wait {
            end: last_end,
            reason: last_reason,
            ..
        }) = self.blocks.last_mut()
            && *last_reason == reason
            && *last_end == self.clock
        {
            *last_end = end;
        } else {
            self.blocks.push(PreviewBlock::Wait {
                start: self.clock,
                end,
                reason,
            });
        }
        self.clock = end;
    }

    fn estimates(&self) -> Vec<ProjectEstimate> {
        let throttle = self.input.settings.exposure_throttle_percent;
        self.input
            .projects
            .iter()
            .map(|project| {
                let progress = self.progress.get(&project.id);
                let mut remaining_s = 0.0;
                for target in project.targets.iter().filter(|t| t.enabled) {
                    let found =
                        progress.and_then(|all| all.iter().find(|p| p.target_id == target.id));
                    for goal in target.goals.iter().filter(|g| g.enabled) {
                        let state =
                            found.and_then(|p| p.goals.iter().find(|g2| g2.goal_id == goal.id));
                        if state.is_some_and(|s| s.complete) {
                            continue;
                        }
                        let needed = if project.grading.enabled {
                            goal.wanted
                        } else {
                            u32::try_from(
                                (u64::from(goal.wanted) * u64::from(throttle)).div_ceil(100),
                            )
                            .unwrap_or(u32::MAX)
                        };
                        let counted = state.map_or(0, |s| {
                            if project.grading.enabled {
                                s.accepted
                            } else {
                                s.acquired - s.rejected.min(s.acquired)
                            }
                        });
                        remaining_s +=
                            f64::from(needed.saturating_sub(counted).max(1)) * goal.exposure_s;
                    }
                }
                let tonight_s = self.tonight_s.get(&project.id).copied().unwrap_or(0.0);
                let nights = if remaining_s <= 0.0 {
                    Some(u32::from(tonight_s > 0.0))
                } else if tonight_s > 0.0 {
                    let more = (remaining_s / tonight_s).ceil().max(0.0);
                    Some(
                        1 + if more >= f64::from(u32::MAX - 1) {
                            u32::MAX - 1
                        } else {
                            #[allow(
                                clippy::cast_sign_loss,
                                reason = "clamped to [0, u32::MAX - 1]"
                            )]
                            let more = more as u32;
                            more
                        },
                    )
                } else {
                    None
                };
                ProjectEstimate {
                    project_id: project.id,
                    tonight_s,
                    remaining_s,
                    nights,
                }
            })
            .collect()
    }
}
