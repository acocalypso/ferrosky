// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Request, response and event bodies of the scheduler API (`/scheduler/*`, API.md section 13),
//! shared by the daemon and the typed client.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::engine::VisitEnd;
use crate::ledger::{FrameEntry, Grade, TargetProgress};
use crate::planner::{Decision, Outcome, RejectionRow, ScoreRow, Visit};
use crate::store::StoredProject;

/// Rows of the rejection and score tables in a `scheduler.decision` event.
pub const EVENT_ROWS: usize = 10;

/// A file of the project store that could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableFile {
    /// The file.
    pub path: String,
    /// Why it was skipped.
    pub message: String,
}

/// `GET /scheduler/projects`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectList {
    /// Projects by rank.
    pub projects: Vec<StoredProject>,
    /// Store files that could not be read; the other projects stay available.
    pub unreadable: Vec<UnreadableFile>,
}

/// `PUT /scheduler/priorities`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriorityRequest {
    /// Every project id exactly once, highest priority first.
    pub order: Vec<Uuid>,
}

/// A saved night plan in `GET /scheduler/plans`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    /// Identifier.
    pub id: Uuid,
    /// Display name, unique among the saved plans.
    pub name: String,
    /// When it was saved.
    pub saved_at: Timestamp,
    /// Number of projects.
    pub projects: u32,
    /// Names of the targets that are switched on, in the order of the projects.
    pub targets: Vec<String>,
}

/// `POST /scheduler/plans` and `POST /scheduler/plans/example`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanRequest {
    /// Name of the plan, 1 to 200 characters; a plan with this name is replaced.
    pub name: String,
}

/// The grade a client may set by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GradeChoice {
    /// Count the frame.
    Accepted,
    /// Do not count the frame.
    Rejected,
}

/// `PATCH /scheduler/projects/{id}/frames/{imageId}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradePatch {
    /// The new grade; it is final (set by hand).
    pub grade: GradeChoice,
}

/// Filter of `GET /scheduler/projects/{id}/frames`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct FrameQuery {
    /// Only frames of this target.
    #[serde(default)]
    pub target_id: Option<Uuid>,
    /// Only frames of this goal.
    #[serde(default)]
    pub goal_id: Option<Uuid>,
    /// Only frames with this grade: `pending`, `accepted` or `rejected`.
    #[serde(default)]
    pub grade: Option<String>,
    /// Page size, 1 to 500, default 100.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Cursor from the previous page (booking index).
    #[serde(default)]
    pub cursor: Option<String>,
}

/// One page of frames in booking order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FramePage {
    /// The frames.
    pub frames: Vec<FrameEntry>,
    /// Cursor of the next page; absent on the last page.
    pub next: Option<String>,
}

/// `POST /scheduler/evaluate`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluateRequest {
    /// The time to evaluate; now when absent.
    #[serde(default)]
    pub at: Option<Timestamp>,
}

/// `POST /scheduler/preview`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewRequest {
    /// Start of the simulation; now when absent.
    #[serde(default)]
    pub at: Option<Timestamp>,
    /// End of the simulation; the end of the night when absent.
    #[serde(default)]
    pub until: Option<Timestamp>,
}

/// `PUT /scheduler/pin` and `POST /scheduler/skip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetRequest {
    /// The target.
    pub target_id: Uuid,
}

/// `GET /scheduler`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerStatus {
    /// A visit is running and still valid.
    pub running: bool,
    /// The current visit.
    pub visit: Option<Visit>,
    /// The last decision with its reasons and scores.
    pub last: Option<Outcome>,
    /// The target pinned to run next.
    pub pin_next: Option<Uuid>,
    /// Targets skipped for tonight.
    pub skipped: Vec<Uuid>,
    /// When the last decision was made.
    pub last_decision_at: Option<Timestamp>,
}

/// `scheduler.decision`: the last decision, with the tables cut to [`EVENT_ROWS`] rows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerDecisionEvent {
    /// When the decision was made.
    pub at: Timestamp,
    /// The decision.
    pub decision: Decision,
    /// The first rejection rows.
    pub rejections: Vec<RejectionRow>,
    /// Number of rejection rows in the full outcome.
    pub rejection_total: u32,
    /// The best scores.
    pub scores: Vec<ScoreRow>,
    /// The minimum-span short-circuit was used.
    pub continued: bool,
}

impl SchedulerDecisionEvent {
    /// The event for an outcome.
    #[must_use]
    pub fn new(at: Timestamp, outcome: &Outcome) -> Self {
        Self {
            at,
            decision: outcome.decision.clone(),
            rejections: outcome
                .rejections
                .iter()
                .take(EVENT_ROWS)
                .cloned()
                .collect(),
            rejection_total: u32::try_from(outcome.rejections.len()).unwrap_or(u32::MAX),
            scores: outcome.scores.iter().take(EVENT_ROWS).cloned().collect(),
            continued: outcome.continued,
        }
    }
}

/// Whether a visit started or ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum VisitState {
    /// The visit began.
    Started,
    /// The visit ended.
    Ended,
}

/// `scheduler.visit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerVisitEvent {
    /// Project of the target.
    pub project_id: Uuid,
    /// The target.
    pub target_id: Uuid,
    /// Started or ended.
    pub state: VisitState,
    /// Why the visit ended.
    pub why: Option<VisitEnd>,
}

/// `scheduler.progress` (state, key = project id).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerProgressEvent {
    /// The project.
    pub project_id: Uuid,
    /// Progress per target.
    pub targets: Vec<TargetProgress>,
}

/// `scheduler.frame`: a frame was booked or graded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerFrameEvent {
    /// The project.
    pub project_id: Uuid,
    /// The frame with its current grade.
    pub entry: FrameEntry,
}

/// `scheduler.project`: a project was created, changed, reordered or deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerProjectEvent {
    /// The project.
    pub id: Uuid,
    /// Its revision; absent after deletion.
    pub revision: Option<String>,
    /// The project was deleted.
    pub deleted: bool,
}

/// The grade of a frame as the `grade` query value.
#[must_use]
pub const fn grade_name(grade: &Grade) -> &'static str {
    match grade {
        Grade::Pending => "pending",
        Grade::Accepted => "accepted",
        Grade::Rejected { .. } => "rejected",
    }
}

/// Build an unsaved native night sequence without making a scheduling decision.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildRequest {
    /// Start and end area settings.
    pub options: ferrosky_sequencer::build::BuildOptions,
    /// Dynamic visits, idle waits and history.
    pub scheduler: ferrosky_sequencer::build::SchedulerContainerParams,
}
