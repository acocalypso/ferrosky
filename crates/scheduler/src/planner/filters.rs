// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Rejection filters and the "ready now" test of one target.

use std::sync::Arc;

use jiff::Timestamp;

use super::{RejectionRow, Snapshot, duration_s, minutes, unsigned};
use crate::interval::IntervalSet;
use crate::ledger::{GoalProgress, TargetProgress};
use crate::model::{ExposureGoal, GradingRules, Project, SchedTarget};
use crate::planner::{PlanError, Rejection};
use crate::sky::{TargetWindows, WindowCache, moon};

/// A goal with work left and a window tonight.
#[derive(Debug)]
pub(crate) struct Work<'a> {
    /// The goal.
    pub goal: &'a ExposureGoal,
    /// Index into the target's `per_goal` windows.
    pub set: usize,
    /// Frames still needed.
    pub remaining: u32,
    /// Counted frames as a fraction of wanted, for "least complete" ties.
    pub fraction: f64,
}

/// Whether a target can start now or later tonight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Ready now; the target's usable interval ends at `window_end`.
    Ready { window_end: Timestamp },
    /// Possible from `at`.
    Later { at: Timestamp },
}

/// A target that passed the static filters.
#[derive(Debug)]
pub(crate) struct Candidate<'a> {
    /// Position of the project in the snapshot (by rank).
    pub index: usize,
    /// The project.
    pub project: &'a Project,
    /// The target.
    pub target: &'a SchedTarget,
    /// Tonight's windows.
    pub windows: Arc<TargetWindows>,
    /// Recorded progress.
    pub progress: Option<&'a TargetProgress>,
    /// Goals with work left and a window tonight, in goal order.
    pub work: Vec<Work<'a>>,
    /// Ready or later; only meaningful outside the continue check.
    pub status: Status,
}

impl Candidate<'_> {
    /// A target-level rejection row.
    pub fn row(&self, reason: Rejection) -> RejectionRow {
        RejectionRow {
            project_id: self.project.id,
            target_id: Some(self.target.id),
            goal_id: None,
            reason,
        }
    }

    /// The window of a work goal.
    pub fn set(&self, work: &Work<'_>) -> &IntervalSet {
        &self.windows.per_goal[work.set].1
    }

    /// Whether the goal's window contains `now` and its next exposure ends before both the
    /// window's end and `limit`.
    pub fn exposable(&self, work: &Work<'_>, now: Timestamp, limit: Option<Timestamp>) -> bool {
        let Some(end) = self.set(work).end_of_containing(now) else {
            return false;
        };
        let end = limit.map_or(end, |limit| end.min(limit));
        now.checked_add(duration_s(work.goal.exposure_s))
            .is_ok_and(|finish| finish <= end)
    }

    /// Completion of the target in `[0, 1]`.
    pub fn percent(&self) -> f64 {
        self.progress
            .map_or(0.0, |p| p.percent / 100.0)
            .clamp(0.0, 1.0)
    }

    /// Every work goal waits for a darker sky.
    pub fn waits_for_darkness(&self, snapshot: &Snapshot<'_>) -> bool {
        self.work.iter().all(|work| {
            !snapshot
                .night
                .goal_twilight(work.goal.twilight)
                .contains(snapshot.now)
        })
    }

    /// Why a work goal cannot take an exposure now.
    fn goal_reason(&self, work: &Work<'_>, now: Timestamp) -> Rejection {
        let set = self.set(work);
        if !set.contains(now)
            && let Some(at) = set.next_start(now)
        {
            return Rejection::VisibleLater { at };
        }
        if !self.windows.geometry.contains(now) {
            return Rejection::NotVisible;
        }
        let dark = self
            .windows
            .dark
            .iter()
            .find(|(id, _)| *id == work.goal.id)
            .is_some_and(|(_, dark)| dark.contains(now));
        if !dark {
            Rejection::Twilight
        } else if !set.contains(now) {
            moon::reason(&work.goal.moon)
        } else {
            Rejection::NotVisible
        }
    }
}

fn goal_progress<'a>(
    progress: Option<&'a TargetProgress>,
    goal: &ExposureGoal,
) -> Option<&'a GoalProgress> {
    progress?.goals.iter().find(|p| p.goal_id == goal.id)
}

/// Frames still needed by a goal and its counted fraction of `wanted`.
fn remaining(
    goal: &ExposureGoal,
    progress: Option<&GoalProgress>,
    grading: &GradingRules,
    throttle_percent: u32,
) -> (u32, f64) {
    let needed = if grading.enabled {
        goal.wanted
    } else {
        let throttled = u64::from(goal.wanted) * u64::from(throttle_percent);
        u32::try_from(throttled.div_ceil(100)).unwrap_or(u32::MAX)
    };
    let Some(progress) = progress else {
        return (needed, 0.0);
    };
    let counted = if grading.enabled {
        progress.accepted
            + if grading.delay_percent > 0 {
                progress.pending
            } else {
                0
            }
    } else {
        progress.acquired - progress.rejected.min(progress.acquired)
    };
    let left = if progress.complete {
        0
    } else {
        needed.saturating_sub(counted).max(1)
    };
    (left, f64::from(counted) / f64::from(goal.wanted.max(1)))
}

fn filter_known(snapshot: &Snapshot<'_>, goal: &ExposureGoal) -> bool {
    goal.filter.as_deref().is_none_or(|name| {
        snapshot
            .filters
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name))
    })
}

/// Run every filter on one target of an enabled project. Pushes the rows of rejected goals and,
/// when the target is rejected, its own row; returns the candidate when it is ready or later.
pub(crate) fn evaluate<'a>(
    snapshot: &Snapshot<'a>,
    cache: &mut WindowCache,
    index: usize,
    project: &'a Project,
    target: &'a SchedTarget,
    rows: &mut Vec<RejectionRow>,
) -> Result<Option<Candidate<'a>>, PlanError> {
    let target_row = |reason| RejectionRow {
        project_id: project.id,
        target_id: Some(target.id),
        goal_id: None,
        reason,
    };
    if !target.enabled {
        rows.push(target_row(Rejection::Disabled));
        return Ok(None);
    }
    if snapshot.skipped.contains(&target.id) {
        rows.push(target_row(Rejection::Skipped));
        return Ok(None);
    }
    let Some(mut candidate) = evaluate_window(snapshot, cache, index, project, target, rows)?
    else {
        return Ok(None);
    };
    let now = snapshot.now;
    let mut goal_reasons = Vec::new();
    for work in &candidate.work {
        if !candidate.exposable(work, now, None) {
            let reason = candidate.goal_reason(work, now);
            goal_reasons.push(reason);
            rows.push(RejectionRow {
                project_id: project.id,
                target_id: Some(target.id),
                goal_id: Some(work.goal.id),
                reason,
            });
        }
    }
    match status(snapshot, &candidate) {
        Ok(status) => {
            candidate.status = status;
            Ok(Some(candidate))
        }
        Err(short) => {
            let reason = if short {
                Rejection::NotVisible
            } else {
                Rejection::summarise(goal_reasons).unwrap_or(Rejection::NotVisible)
            };
            rows.push(target_row(reason));
            Ok(None)
        }
    }
}

/// The static per-goal filters (disabled, complete, filter, sky) of one target. Returns `None`
/// after pushing the target's row when no goal is left; the status is not yet evaluated.
pub(crate) fn evaluate_window<'a>(
    snapshot: &Snapshot<'a>,
    cache: &mut WindowCache,
    index: usize,
    project: &'a Project,
    target: &'a SchedTarget,
    rows: &mut Vec<RejectionRow>,
) -> Result<Option<Candidate<'a>>, PlanError> {
    let windows = cache.get_or_compute(snapshot.night, snapshot.site, project, target)?;
    let progress = snapshot
        .progress
        .get(&project.id)
        .and_then(|all| all.iter().find(|p| p.target_id == target.id));
    let mut work = Vec::new();
    let mut reasons = Vec::new();
    for goal in &target.goals {
        let progress_of = goal_progress(progress, goal);
        let static_reason = if !goal.enabled {
            Some(Rejection::Disabled)
        } else if progress_of.is_some_and(|p| p.complete) {
            Some(Rejection::Complete)
        } else if !filter_known(snapshot, goal) {
            Some(Rejection::NoFilter)
        } else {
            windows
                .reasons
                .iter()
                .find(|(id, _)| *id == goal.id)
                .map(|(_, reason)| *reason)
        };
        let set = windows.per_goal.iter().position(|(id, _)| *id == goal.id);
        match (static_reason, set) {
            (None, Some(set)) => {
                let (left, fraction) = remaining(
                    goal,
                    progress_of,
                    &project.grading,
                    snapshot.settings.exposure_throttle_percent,
                );
                work.push(Work {
                    goal,
                    set,
                    remaining: left,
                    fraction,
                });
            }
            (reason, _) => {
                let reason = reason.unwrap_or(Rejection::NotVisible);
                reasons.push(reason);
                rows.push(RejectionRow {
                    project_id: project.id,
                    target_id: Some(target.id),
                    goal_id: Some(goal.id),
                    reason,
                });
            }
        }
    }
    if work.is_empty() {
        rows.push(RejectionRow {
            project_id: project.id,
            target_id: Some(target.id),
            goal_id: None,
            reason: Rejection::summarise(reasons).unwrap_or(Rejection::Disabled),
        });
        return Ok(None);
    }
    Ok(Some(Candidate {
        index,
        project,
        target,
        windows,
        progress,
        work,
        status: Status::Later {
            at: snapshot.night.night.end,
        },
    }))
}

/// Ready now, later, or `Err(short)`: `short` when a window exists tonight but none holds the
/// minimum time or the remaining work.
fn status(snapshot: &Snapshot<'_>, candidate: &Candidate<'_>) -> Result<Status, bool> {
    let now = snapshot.now;
    let available = candidate
        .work
        .iter()
        .fold(IntervalSet::empty(), |all, work| {
            all.union(candidate.set(work))
        });
    let work_s: f64 = candidate
        .work
        .iter()
        .map(|work| f64::from(work.remaining) * work.goal.exposure_s)
        .sum();
    let minimum = unsigned(minutes(candidate.project.minimum_time_minutes));
    // The minimum time gates starting a visit, not continuing the running one.
    let running = snapshot
        .previous
        .is_some_and(|visit| visit.target_id == candidate.target.id);
    let holds = |from: Timestamp, to: Timestamp| {
        let span = unsigned(to.duration_since(from));
        span >= minimum || work_s <= span.as_secs_f64()
    };
    let ready_now = candidate
        .work
        .iter()
        .any(|work| candidate.exposable(work, now, None));
    if ready_now
        && let Some(end) = available.end_of_containing(now)
        && (running || holds(now, end))
    {
        return Ok(Status::Ready { window_end: end });
    }
    let later = available
        .intervals()
        .iter()
        .find(|[start, end]| *start > now && holds(*start, *end));
    if let Some([at, _]) = later {
        return Ok(Status::Later { at: *at });
    }
    let short = available.contains(now) || available.next_start(now).is_some();
    Err(short)
}
