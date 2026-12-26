// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The stateful wrapper around [`decide`] that both the daemon and the virtual-time preview use:
//! it owns the window cache, the current visit, the one-shot pin, tonight's skips and the
//! invalidation flag, and attributes saved frames to the decided goal.

use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::model::{Project, SchedTarget};
use crate::planner::{Decision, Outcome, PlanError, Snapshot, Visit, decide};
use crate::sky::{NightContext, SiteModel, SkyError, TargetWindows, WindowCache};

#[cfg(test)]
mod tests;

/// Why a visit ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum VisitEnd {
    /// The planner chose another target.
    Switched,
    /// The target's goals are complete.
    Complete,
    /// The target's window closed.
    WindowEnd,
    /// An event (edit, safety, profile change) made the visit invalid.
    Invalidated,
    /// The sequence was stopped.
    Stopped,
    /// An exposure or instruction failed.
    Failed,
}

/// The last decided exposure, for attributing saved frames.
#[derive(Clone, Debug, PartialEq)]
struct Current {
    project_id: Uuid,
    target_id: Uuid,
    goal_id: Uuid,
    filter: Option<String>,
    exposure_s: f64,
    decided_at: Timestamp,
}

/// Exposures remembered besides the current one: a frame can be saved after the next decision.
const EARLIER: usize = 8;

/// Planner state across decisions.
#[derive(Debug, Default)]
pub struct Engine {
    cache: WindowCache,
    visit: Option<Visit>,
    current: Option<Current>,
    earlier: Vec<Current>,
    valid: bool,
    ended: Option<VisitEnd>,
    pin: Option<Uuid>,
    skipped: Vec<Uuid>,
    last: Option<Outcome>,
}

/// Relative exposure tolerance for attribution.
const EXPOSURE_TOLERANCE: f64 = 0.01;

impl Engine {
    /// A fresh engine with no visit.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decide as [`Engine::next`] would, without recording anything: the visit, pin, skips and
    /// last outcome stay as they are (only the window cache warms up).
    ///
    /// # Errors
    ///
    /// Returns the planner's error.
    pub fn peek(&mut self, snapshot: &Snapshot<'_>) -> Result<Outcome, PlanError> {
        self.decide_with(snapshot)
    }

    fn decide_with(&mut self, snapshot: &Snapshot<'_>) -> Result<Outcome, PlanError> {
        let previous = self
            .visit
            .clone()
            .or_else(|| snapshot.previous.cloned())
            .map(|visit| {
                if self.valid || self.visit.is_none() {
                    visit
                } else {
                    Visit {
                        min_span_end: visit.min_span_end.min(snapshot.now),
                        bonus: false,
                        ..visit
                    }
                }
            });
        let mut skipped = snapshot.skipped.to_vec();
        skipped.extend(self.skipped.iter().copied());
        let view = Snapshot {
            previous: previous.as_ref(),
            pin_next: self.pin.or(snapshot.pin_next),
            skipped: &skipped,
            ..*snapshot
        };
        decide(&view, &mut self.cache)
    }

    /// Decide the next action and record the visit it starts or continues. The engine's own
    /// visit, pin and skips take precedence over the snapshot's; an invalidated visit is passed
    /// with its minimum span ended, so the full pipeline runs but stickiness still applies.
    ///
    /// # Errors
    ///
    /// Returns the planner's error; the engine state is unchanged then.
    pub fn next(&mut self, snapshot: &Snapshot<'_>) -> Result<Outcome, PlanError> {
        let outcome = self.decide_with(snapshot)?;
        match &outcome.decision {
            Decision::Exposure {
                visit,
                project_id,
                target_id,
                goal_id,
                filter,
                exposure_s,
                ..
            } => {
                if self.pin == Some(*target_id) {
                    self.pin = None;
                }
                if self
                    .visit
                    .as_ref()
                    .is_some_and(|old| old.target_id != *target_id)
                {
                    self.ended = Some(VisitEnd::Switched);
                }
                self.visit = Some(visit.clone());
                self.valid = true;
                if let Some(previous) = self.current.take() {
                    self.earlier.insert(0, previous);
                    self.earlier.truncate(EARLIER);
                }
                self.current = Some(Current {
                    project_id: *project_id,
                    target_id: *target_id,
                    goal_id: *goal_id,
                    filter: filter.clone(),
                    exposure_s: *exposure_s,
                    decided_at: snapshot.now,
                });
            }
            Decision::Wait { .. } | Decision::Done => {
                if self.visit.is_some() {
                    self.end_visit(VisitEnd::WindowEnd);
                }
            }
        }
        self.last = Some(outcome.clone());
        Ok(outcome)
    }

    /// Whether the current visit is still valid; read by `condition.schedulerVisit`.
    #[must_use]
    pub fn visit_valid(&self) -> bool {
        self.visit.is_some() && self.valid
    }

    /// The current visit.
    #[must_use]
    pub fn visit(&self) -> Option<&Visit> {
        self.visit.as_ref()
    }

    /// Why the last visit ended or was invalidated.
    #[must_use]
    pub fn ended(&self) -> Option<VisitEnd> {
        self.ended
    }

    /// Mark the current visit invalid (event driven); the next decision runs the full pipeline.
    pub fn invalidate(&mut self, why: VisitEnd) {
        if self.visit.is_some() {
            self.valid = false;
            self.ended = Some(why);
        }
    }

    /// End the current visit; the next decision starts a new one.
    pub fn end_visit(&mut self, why: VisitEnd) {
        self.visit = None;
        self.current = None;
        self.earlier.clear();
        self.valid = false;
        self.ended = Some(why);
    }

    /// The project, target and goal a saved frame belongs to: only during a visit, from the
    /// newest decided exposure (the current one or one of the last few, because a frame can be
    /// saved after the next decision) that was decided before the capture began, with the decided
    /// filter (case-insensitive) and exposure within 1 %.
    #[must_use]
    pub fn attribute(
        &self,
        captured_at: Timestamp,
        filter: Option<&str>,
        exposure_s: f64,
    ) -> Option<(Uuid, Uuid, Uuid)> {
        self.visit.as_ref()?;
        self.current
            .iter()
            .chain(self.earlier.iter())
            .find(|decided| {
                let same_filter = match (decided.filter.as_deref(), filter) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => false,
                };
                let same_exposure = (exposure_s - decided.exposure_s).abs()
                    <= EXPOSURE_TOLERANCE * decided.exposure_s.abs();
                captured_at >= decided.decided_at && same_filter && same_exposure
            })
            .map(|decided| (decided.project_id, decided.target_id, decided.goal_id))
    }

    /// Run `target` first the next time it is ready (one shot); `None` clears the pin.
    pub fn pin_next(&mut self, target: Option<Uuid>) {
        self.pin = target;
    }

    /// Skip `target` for the rest of the night; ends its visit at the next check.
    pub fn skip_tonight(&mut self, target: Uuid) {
        if !self.skipped.contains(&target) {
            self.skipped.push(target);
        }
        if self.visit.as_ref().is_some_and(|v| v.target_id == target) {
            self.invalidate(VisitEnd::Invalidated);
        }
    }

    /// Forget tonight's skips and the pin (a new night).
    pub fn new_night(&mut self) {
        self.skipped.clear();
        self.pin = None;
    }

    /// The one-shot pin, if set.
    #[must_use]
    pub const fn pin(&self) -> Option<Uuid> {
        self.pin
    }

    /// Targets skipped tonight.
    #[must_use]
    pub fn skipped(&self) -> &[Uuid] {
        &self.skipped
    }

    /// The target and goal of the last decided exposure.
    #[must_use]
    pub fn current(&self) -> Option<(Uuid, Uuid, Uuid)> {
        self.current
            .as_ref()
            .map(|c| (c.project_id, c.target_id, c.goal_id))
    }

    /// The last outcome.
    #[must_use]
    pub fn last(&self) -> Option<&Outcome> {
        self.last.as_ref()
    }

    /// Cached windows of a target, as the planner sees them.
    ///
    /// # Errors
    ///
    /// Returns the window calculation's error.
    pub fn windows(
        &mut self,
        ctx: &NightContext,
        site: &SiteModel,
        project: &Project,
        target: &SchedTarget,
    ) -> Result<Arc<TargetWindows>, SkyError> {
        self.cache.get_or_compute(ctx, site, project, target)
    }
}
