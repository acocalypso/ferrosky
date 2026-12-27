// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The decision planner: a pure function from an immutable [`Snapshot`] to the next action, with
//! the reason of every rejected project, target and goal and the score table of the candidates.
//!
//! Pipeline: the continue check for the previous visit inside its minimum span (or bonus time);
//! otherwise the rejection filters in the fixed order disabled, skipped, complete, filter, date
//! range, visibility, twilight, Moon, later, safety and outscored; "ready now" (a goal's window
//! contains `now`, its next exposure fits, and the target's remaining window holds the project's
//! minimum time or the remaining work); exposure selection per ready target; scoring; the
//! deterministic tie-break. With none ready the decision is a wait until the earliest next
//! possible time, else done.

use std::collections::HashMap;
use std::time::Duration;

use ferrosky_sequencer::build::J2000;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::ledger::TargetProgress;
use crate::model::{Project, RuleWeights};
use crate::sky::{NightContext, SiteModel, SkyError, WindowCache};

mod filters;
mod score;
mod select;
#[cfg(test)]
pub(crate) mod tests;

pub use select::next_cadence;

use filters::{Candidate, Status};

/// Modelled time costs of the preview, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Overheads {
    /// Slew, centre and settle on a target change.
    pub target_change_s: f64,
    /// One filter change.
    pub filter_change_s: f64,
    /// One autofocus run.
    pub autofocus_s: f64,
    /// One meridian flip.
    pub flip_s: f64,
    /// One dither and settle.
    pub dither_s: f64,
}

impl Default for Overheads {
    fn default() -> Self {
        Self {
            target_change_s: 180.0,
            filter_change_s: 10.0,
            autofocus_s: 180.0,
            flip_s: 300.0,
            dither_s: 10.0,
        }
    }
}

/// Planner preferences; mirrors the profile's `settings.scheduler`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlannerSettings {
    /// Rule weights, overridden per project by [`Project::weights`].
    pub weights: RuleWeights,
    /// Over-shoot allowance without grading, 100 to 300 percent.
    pub exposure_throttle_percent: u32,
    /// Longest single wait in seconds, 60 to 86400.
    pub idle_wait_max_s: u32,
    /// Modelled overheads (preview only).
    pub overheads: Overheads,
    /// Dither after every this many frames (preview only).
    pub dither_every: Option<u32>,
    /// Refocus after this many minutes (preview only).
    pub autofocus_after_minutes: Option<u32>,
}

impl Default for PlannerSettings {
    fn default() -> Self {
        Self {
            weights: RuleWeights::default(),
            exposure_throttle_percent: 125,
            idle_wait_max_s: 1800,
            overheads: Overheads::default(),
            dither_every: None,
            autofocus_after_minutes: None,
        }
    }
}

/// The current stay at one target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Visit {
    /// Project of the target.
    pub project_id: Uuid,
    /// The target.
    pub target_id: Uuid,
    /// When the visit began.
    pub started_at: Timestamp,
    /// Until then only the continue check runs.
    pub min_span_end: Timestamp,
    /// End of the target's usable interval: no exposure of this visit may end later.
    pub allowed_end: Timestamp,
    /// The visibility left after the span is shorter than the minimum time, so the visit runs
    /// to `allowed_end` under the continue check.
    pub bonus: bool,
}

/// Everything one decision depends on, immutable.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot<'a> {
    /// The decision time.
    pub now: Timestamp,
    /// The site of the active profile.
    pub site: &'a SiteModel,
    /// Tonight's shared sky context.
    pub night: &'a NightContext,
    /// All projects, by rank.
    pub projects: &'a [Project],
    /// Progress per project id.
    pub progress: &'a HashMap<Uuid, Vec<TargetProgress>>,
    /// Cadence pointer per target id: goal id and frames taken at that position.
    pub cadence: &'a HashMap<Uuid, (Uuid, u32)>,
    /// Filter names of the active profile.
    pub filters: &'a [String],
    /// The safety monitor reports safe.
    pub safe: bool,
    /// The current visit, if any.
    pub previous: Option<&'a Visit>,
    /// Run this target first when it is ready (one shot).
    pub pin_next: Option<Uuid>,
    /// Targets skipped for tonight.
    pub skipped: &'a [Uuid],
    /// Planner preferences.
    pub settings: &'a PlannerSettings,
}

/// The next action.
#[allow(
    clippy::large_enum_variant,
    reason = "one decision per exposure; boxing would leak into the wire type"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Decision {
    /// Take one exposure.
    #[schema(rename_all = "camelCase")]
    Exposure {
        /// The visit this exposure belongs to.
        visit: Visit,
        /// Project of the target.
        project_id: Uuid,
        /// The target.
        target_id: Uuid,
        /// The goal the frame counts towards.
        goal_id: Uuid,
        /// Target name, used as the frame's target name.
        target_name: String,
        /// J2000 coordinates.
        coordinates: J2000,
        /// Framing rotation.
        rotation_deg: Option<f64>,
        /// Filter.
        filter: Option<String>,
        /// Exposure length in seconds.
        exposure_s: f64,
        /// Gain.
        gain: Option<i32>,
        /// Offset.
        offset: Option<i32>,
        /// Binning.
        binning: Option<u32>,
        /// The exposure starts a new visit.
        new_visit: bool,
    },
    /// Nothing can run now.
    #[schema(rename_all = "camelCase")]
    Wait {
        /// The next possible time (unsafe: now plus the longest wait).
        until: Timestamp,
        /// Why.
        reason: WaitReason,
        /// The target that becomes possible at `until`.
        next_target: Option<Uuid>,
    },
    /// Nothing can run for the rest of the night.
    Done,
}

/// Why the planner waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum WaitReason {
    /// No target is in a usable window now.
    NothingVisible,
    /// The safety monitor reports unsafe.
    Unsafe,
    /// The sky is not dark enough for any waiting goal yet.
    Twilight,
}

impl WaitReason {
    /// Stable id of the reason, the suffix of the message id `scheduler-wait-<id>`.
    #[must_use]
    pub const fn reason_id(self) -> &'static str {
        match self {
            Self::NothingVisible => "nothing-visible",
            Self::Unsafe => "unsafe",
            Self::Twilight => "twilight",
        }
    }

    /// Every reason id, for catalogue checks.
    pub const REASON_IDS: [&'static str; 3] = ["nothing-visible", "unsafe", "twilight"];
}

/// Why a project, target or goal does not run now. The order of the variants follows the
/// filter order; [`Rejection::stage`] gives it.
///
/// Wire shape: an object `{"kind": "notVisible"}`; `visibleLater` adds `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Rejection {
    /// Disabled by the user.
    Disabled,
    /// Skipped for tonight.
    Skipped,
    /// Every goal is complete.
    Complete,
    /// The goal's filter is not in the active profile.
    NoFilter,
    /// The night is outside the project's date range.
    DateRange,
    /// Not high enough for long enough tonight (or the window is shorter than the minimum
    /// time and the remaining work).
    NotVisible,
    /// Only above the maximum altitude.
    MaxAltitude,
    /// Not inside the meridian window.
    MeridianWindow,
    /// Only inside the flip pause zone.
    FlipPause,
    /// Not inside the hour-angle window.
    HourAngle,
    /// The sky is not dark enough.
    Twilight,
    /// The Moon is too close.
    Moon,
    /// The Moon is up.
    MoonMustBeDown,
    /// Possible later tonight.
    VisibleLater {
        /// Start of the next usable window.
        at: Timestamp,
    },
    /// Ready, but the safety monitor reports unsafe.
    Unsafe,
    /// Ready, but another target scored higher.
    Outscored,
}

impl Rejection {
    /// Stable id of the reason, the suffix of the message id `scheduler-reject-<id>` in the
    /// GUI catalogue (`locales/<lang>/scheduler.ftl`).
    #[must_use]
    pub const fn reason_id(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Skipped => "skipped",
            Self::Complete => "complete",
            Self::NoFilter => "no-filter",
            Self::DateRange => "date-range",
            Self::NotVisible => "not-visible",
            Self::MaxAltitude => "max-altitude",
            Self::MeridianWindow => "meridian-window",
            Self::FlipPause => "flip-pause",
            Self::HourAngle => "hour-angle",
            Self::Twilight => "twilight",
            Self::Moon => "moon",
            Self::MoonMustBeDown => "moon-must-be-down",
            Self::VisibleLater { .. } => "visible-later",
            Self::Unsafe => "unsafe",
            Self::Outscored => "outscored",
        }
    }

    /// Every reason id, for catalogue checks.
    pub const REASON_IDS: [&'static str; 16] = [
        "disabled",
        "skipped",
        "complete",
        "no-filter",
        "date-range",
        "not-visible",
        "max-altitude",
        "meridian-window",
        "flip-pause",
        "hour-angle",
        "twilight",
        "moon",
        "moon-must-be-down",
        "visible-later",
        "unsafe",
        "outscored",
    ];

    /// Position in the filter order; an entity whose children are all rejected takes the
    /// reason of the filter at which its last child dropped out (the highest stage).
    #[must_use]
    pub const fn stage(self) -> u8 {
        match self {
            Self::Disabled => 0,
            Self::Skipped => 1,
            Self::Complete => 2,
            Self::NoFilter => 3,
            Self::DateRange => 4,
            Self::NotVisible
            | Self::MaxAltitude
            | Self::MeridianWindow
            | Self::FlipPause
            | Self::HourAngle => 5,
            Self::Twilight => 6,
            Self::Moon | Self::MoonMustBeDown => 7,
            Self::VisibleLater { .. } => 8,
            Self::Unsafe => 9,
            Self::Outscored => 10,
        }
    }

    /// The reason of an entity whose children all failed: the highest stage, the earliest
    /// `VisibleLater` time among equals, else the first.
    pub(crate) fn summarise(reasons: impl IntoIterator<Item = Self>) -> Option<Self> {
        reasons.into_iter().fold(None, |best, reason| match best {
            None => Some(reason),
            Some(current) if reason.stage() > current.stage() => Some(reason),
            Some(Self::VisibleLater { at: a }) => match reason {
                Self::VisibleLater { at: b } if b < a => Some(reason),
                _ => best,
            },
            Some(_) => best,
        })
    }
}

/// One line of the rejection table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RejectionRow {
    /// The project.
    pub project_id: Uuid,
    /// The target, for target and goal rows.
    pub target_id: Option<Uuid>,
    /// The goal, for goal rows.
    pub goal_id: Option<Uuid>,
    /// Why.
    pub reason: Rejection,
}

/// Scores of one ready target; each rule in `[0, 1]`, 0 when its weight is 0 (not evaluated).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScoreRow {
    /// The target.
    pub target_id: Uuid,
    /// Weighted total in `[0, 1]`.
    pub total: f64,
    /// Project priority.
    pub priority: f64,
    /// Percent complete.
    pub percent_complete: f64,
    /// Setting soonest.
    pub setting_soonest: f64,
    /// Meridian-window preference.
    pub meridian_window: f64,
    /// Switch stickiness.
    pub stickiness: f64,
    /// Moon tolerance.
    pub moon_tolerance: f64,
    /// Position after the tie-break, 0 = chosen (unless pinned).
    pub tie_rank: u32,
}

/// A decision with its explanation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Outcome {
    /// The next action.
    pub decision: Decision,
    /// Every rejected project, target and goal. With `continued` only the visited target's
    /// rows are evaluated.
    pub rejections: Vec<RejectionRow>,
    /// Scores of the ready targets, by tie rank.
    pub scores: Vec<ScoreRow>,
    /// The minimum-span short-circuit was used (no scoring).
    pub continued: bool,
}

/// Why planning failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// A window calculation failed.
    #[error("sky calculation failed: {0}")]
    Sky(SkyError),
    /// No valid site is configured.
    #[error("no valid observing site is configured")]
    NoSite,
}

impl From<SkyError> for PlanError {
    fn from(error: SkyError) -> Self {
        match error {
            SkyError::SiteInvalid => Self::NoSite,
            other => Self::Sky(other),
        }
    }
}

pub(crate) fn duration_s(seconds: f64) -> SignedDuration {
    SignedDuration::from_secs_f64(seconds.max(0.0))
}

pub(crate) fn minutes(value: u32) -> SignedDuration {
    SignedDuration::from_secs(i64::from(value) * 60)
}

fn plus(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.checked_add(by).unwrap_or(at)
}

/// Decide the next action.
///
/// # Errors
///
/// [`PlanError::NoSite`] for an invalid site, [`PlanError::Sky`] when a window calculation fails.
pub fn decide(snapshot: &Snapshot<'_>, cache: &mut WindowCache) -> Result<Outcome, PlanError> {
    if !snapshot.site.valid() {
        return Err(PlanError::NoSite);
    }
    if let Some(outcome) = continue_visit(snapshot, cache)? {
        return Ok(outcome);
    }
    let mut rejections = Vec::new();
    let mut candidates = Vec::new();
    for (index, project) in snapshot.projects.iter().enumerate() {
        if !project.enabled {
            rejections.push(RejectionRow {
                project_id: project.id,
                target_id: None,
                goal_id: None,
                reason: Rejection::Disabled,
            });
            continue;
        }
        let before = candidates.len();
        let mut target_reasons = Vec::new();
        for target in &project.targets {
            let candidate =
                filters::evaluate(snapshot, cache, index, project, target, &mut rejections)?;
            if let Some(candidate) = candidate {
                candidates.push(candidate);
            } else if let Some(row) = rejections
                .iter()
                .rev()
                .find(|row| row.target_id == Some(target.id) && row.goal_id.is_none())
            {
                target_reasons.push(row.reason);
            }
        }
        if candidates.len() == before
            && let Some(reason) = Rejection::summarise(target_reasons)
        {
            rejections.push(RejectionRow {
                project_id: project.id,
                target_id: None,
                goal_id: None,
                reason,
            });
        }
    }
    Ok(conclude(snapshot, candidates, rejections))
}

/// Turn the filtered candidates into a decision.
fn conclude(
    snapshot: &Snapshot<'_>,
    candidates: Vec<Candidate<'_>>,
    mut rejections: Vec<RejectionRow>,
) -> Outcome {
    let (ready, later): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|candidate| matches!(candidate.status, Status::Ready { .. }));
    for candidate in &later {
        if let Status::Later { at } = candidate.status {
            rejections.push(candidate.row(Rejection::VisibleLater { at }));
        }
    }
    let earliest = later
        .iter()
        .filter_map(|candidate| match candidate.status {
            Status::Later { at } => Some((at, candidate)),
            Status::Ready { .. } => None,
        })
        .min_by_key(|(at, candidate)| (*at, candidate.target.id));
    if !snapshot.safe {
        rejections.extend(ready.iter().map(|c| c.row(Rejection::Unsafe)));
        let decision = if ready.is_empty() && earliest.is_none() {
            Decision::Done
        } else {
            Decision::Wait {
                until: plus(
                    snapshot.now,
                    SignedDuration::from_secs(i64::from(snapshot.settings.idle_wait_max_s)),
                ),
                reason: WaitReason::Unsafe,
                next_target: None,
            }
        };
        return Outcome {
            decision,
            rejections,
            scores: Vec::new(),
            continued: false,
        };
    }
    if ready.is_empty() {
        let decision = match earliest {
            Some((at, candidate)) => Decision::Wait {
                until: at,
                reason: if later.iter().all(|c| c.waits_for_darkness(snapshot)) {
                    WaitReason::Twilight
                } else {
                    WaitReason::NothingVisible
                },
                next_target: Some(candidate.target.id),
            },
            None => Decision::Done,
        };
        return Outcome {
            decision,
            rejections,
            scores: Vec::new(),
            continued: false,
        };
    }
    let (scores, order) = score::rank(snapshot, &ready);
    let pinned = snapshot
        .pin_next
        .and_then(|pin| ready.iter().position(|c| c.target.id == pin));
    let chosen = pinned.unwrap_or(order[0]);
    for (index, candidate) in ready.iter().enumerate() {
        if index != chosen {
            rejections.push(candidate.row(Rejection::Outscored));
        }
    }
    let decision = start_exposure(snapshot, &ready[chosen]);
    Outcome {
        decision,
        rejections,
        scores,
        continued: false,
    }
}

/// The exposure decision for a chosen ready target.
fn start_exposure(snapshot: &Snapshot<'_>, candidate: &Candidate<'_>) -> Decision {
    let Status::Ready { window_end } = candidate.status else {
        return Decision::Done;
    };
    let minimum = minutes(candidate.project.minimum_time_minutes);
    let now = snapshot.now;
    let visit = match snapshot.previous {
        Some(previous) if previous.target_id == candidate.target.id => Visit {
            allowed_end: window_end,
            bonus: window_end.duration_since(now) < minimum,
            ..previous.clone()
        },
        _ => {
            let min_span_end = plus(now, minimum).min(window_end);
            Visit {
                project_id: candidate.project.id,
                target_id: candidate.target.id,
                started_at: now,
                min_span_end,
                allowed_end: window_end,
                bonus: window_end.duration_since(min_span_end) < minimum,
            }
        }
    };
    let new_visit = snapshot
        .previous
        .is_none_or(|previous| previous.target_id != candidate.target.id);
    exposure(snapshot, candidate, visit, new_visit)
}

fn exposure(
    snapshot: &Snapshot<'_>,
    candidate: &Candidate<'_>,
    visit: Visit,
    new_visit: bool,
) -> Decision {
    let Some(goal) = select::choose(snapshot, candidate, visit.allowed_end) else {
        return Decision::Done;
    };
    let target = candidate.target;
    Decision::Exposure {
        project_id: candidate.project.id,
        target_id: target.id,
        goal_id: goal.id,
        target_name: target.name.clone(),
        coordinates: target.coordinates,
        rotation_deg: target.rotation_deg,
        filter: goal.filter.clone(),
        exposure_s: goal.exposure_s,
        gain: goal.gain,
        offset: goal.offset,
        binning: goal.binning,
        new_visit,
        visit,
    }
}

/// The minimum-span short-circuit: keep the previous visit when its target can still take an
/// exposure that ends before the visit's allowed end.
fn continue_visit(
    snapshot: &Snapshot<'_>,
    cache: &mut WindowCache,
) -> Result<Option<Outcome>, PlanError> {
    let Some(previous) = snapshot.previous else {
        return Ok(None);
    };
    let now = snapshot.now;
    let inside = now < previous.min_span_end || (previous.bonus && now < previous.allowed_end);
    if !inside || !snapshot.safe || snapshot.skipped.contains(&previous.target_id) {
        return Ok(None);
    }
    let Some((index, project)) = snapshot
        .projects
        .iter()
        .enumerate()
        .find(|(_, project)| project.id == previous.project_id)
    else {
        return Ok(None);
    };
    let Some(target) = project
        .targets
        .iter()
        .find(|target| target.id == previous.target_id)
    else {
        return Ok(None);
    };
    if !project.enabled || !target.enabled {
        return Ok(None);
    }
    let mut rejections = Vec::new();
    let Some(candidate) =
        filters::evaluate_window(snapshot, cache, index, project, target, &mut rejections)?
    else {
        return Ok(None);
    };
    if select::choose(snapshot, &candidate, previous.allowed_end).is_none() {
        return Ok(None);
    }
    let decision = exposure(snapshot, &candidate, previous.clone(), false);
    Ok(Some(Outcome {
        decision,
        rejections,
        scores: Vec::new(),
        continued: true,
    }))
}

/// Length of `duration` as a standard duration, zero when negative.
pub(crate) fn unsigned(duration: SignedDuration) -> Duration {
    Duration::try_from(duration).unwrap_or_default()
}
