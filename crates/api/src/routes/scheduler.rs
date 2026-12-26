// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night scheduler (`/scheduler/*`, API.md section 13): projects with `ETag` and `If-Match`,
//! priorities, progress and frames, the decision with its reasons, evaluate and preview without
//! side effects, pin and skip.

use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_app::scheduler::SchedulerError;
use ferrosky_proto::{Problem, ProblemCode, Scope, ValidationErrorItem};
use ferrosky_scheduler::ledger::{FrameEntry, TargetProgress};
use ferrosky_scheduler::model::Project;
use ferrosky_scheduler::planner::Outcome;
use ferrosky_scheduler::preview::Preview;
use ferrosky_scheduler::store::{StoreError, StoredProject};
use ferrosky_scheduler::wire::BuildRequest;
use ferrosky_scheduler::wire::{
    EvaluateRequest, FramePage, FrameQuery, GradePatch, PlanRequest, PlanSummary, PreviewRequest,
    PriorityRequest, ProjectList, SchedulerStatus, TargetRequest,
};
use ferrosky_sequencer::SequenceDoc;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::{IfMatch, Json, Path, Query};
use crate::server::{BASE_PATH, RouteTable};
use crate::{ApiProblem, ApiResult, route};

/// Scheduler operations.
#[derive(OpenApi)]
#[openapi(paths(
    build_sequence,
    get_scheduler,
    list_projects,
    create_project,
    get_project,
    replace_project,
    delete_project,
    set_priorities,
    get_progress,
    list_frames,
    grade_frame,
    get_decision,
    evaluate,
    plan_preview,
    pin_target,
    clear_pin,
    skip_target,
    list_plans,
    save_plan,
    example_plan,
    load_plan,
    delete_plan
))]
pub struct Doc;

/// Register the scheduler routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = route!(RouteTable::new(), GET "/scheduler" => get_scheduler, Scope::Read);
    let t = route!(t, GET "/scheduler/projects" => list_projects, Scope::Read);
    let t = route!(t, POST "/scheduler/projects" => create_project, Scope::Control);
    let t = route!(t, GET "/scheduler/projects/{id}" => get_project, Scope::Read);
    let t = route!(t, PUT "/scheduler/projects/{id}" => replace_project, Scope::Control);
    let t = route!(t, DELETE "/scheduler/projects/{id}" => delete_project, Scope::Control);
    let t = route!(t, PUT "/scheduler/priorities" => set_priorities, Scope::Control);
    let t = route!(t, GET "/scheduler/projects/{id}/progress" => get_progress, Scope::Read);
    let t = route!(t, GET "/scheduler/projects/{id}/frames" => list_frames, Scope::Read);
    let t =
        route!(t, PATCH "/scheduler/projects/{id}/frames/{imageId}" => grade_frame, Scope::Control);
    let t = route!(t, GET "/scheduler/decision" => get_decision, Scope::Read);
    let t = route!(t, POST "/scheduler/evaluate" => evaluate, Scope::Read);
    let t = route!(t, POST "/scheduler/build" => build_sequence, Scope::Read);
    let t = route!(t, POST "/scheduler/preview" => plan_preview, Scope::Read);
    let t = route!(t, PUT "/scheduler/pin" => pin_target, Scope::Control);
    let t = route!(t, DELETE "/scheduler/pin" => clear_pin, Scope::Control);
    let t = route!(t, GET "/scheduler/plans" => list_plans, Scope::Read);
    let t = route!(t, POST "/scheduler/plans" => save_plan, Scope::Control);
    let t = route!(t, POST "/scheduler/plans/example" => example_plan, Scope::Control);
    let t = route!(t, POST "/scheduler/plans/{id}/load" => load_plan, Scope::Control);
    let t = route!(t, DELETE "/scheduler/plans/{id}" => delete_plan, Scope::Control);
    route!(t, POST "/scheduler/skip" => skip_target, Scope::Control)
}

fn validation(violations: Vec<ferrosky_scheduler::validate::Violation>) -> ApiProblem {
    let order = violations.iter().any(|v| v.pointer == "/order");
    let problem = ApiProblem::validation(
        violations
            .into_iter()
            .map(|v| ValidationErrorItem {
                pointer: v.pointer,
                message: v.message,
            })
            .collect(),
    );
    if order {
        problem.with_reason("scheduler-order-invalid", &[])
    } else {
        problem
    }
}

fn store_problem(error: StoreError) -> ApiProblem {
    match error {
        StoreError::NotFound => ApiProblem::new(ProblemCode::NotFound, "project not found")
            .with_reason("scheduler-project-not-found", &[]),
        StoreError::Changed => ApiProblem::new(
            ProblemCode::PreconditionFailed,
            "the project changed since the given revision",
        )
        .with_reason("scheduler-project-changed", &[]),
        StoreError::Invalid(violations) => validation(violations),
        StoreError::Limit => {
            ApiProblem::new(ProblemCode::InvalidState, "the project limit is reached")
                .with_reason("scheduler-project-limit", &[])
        }
        StoreError::PlanNotFound => ApiProblem::new(ProblemCode::NotFound, "plan not found")
            .with_reason("scheduler-plan-not-found", &[]),
        StoreError::PlanEmpty => {
            ApiProblem::new(ProblemCode::InvalidState, "there is no project to save")
                .with_reason("scheduler-plan-empty", &[])
        }
        StoreError::PlanLimit => ApiProblem::new(
            ProblemCode::InvalidState,
            "the limit of saved plans is reached",
        )
        .with_reason("scheduler-plan-limit", &[]),
        StoreError::Io(_) | StoreError::Decode(_) => {
            tracing::error!(%error, "scheduler store failure");
            ApiProblem::new(ProblemCode::Internal, "scheduler store failure")
        }
    }
}

fn problem(error: SchedulerError) -> ApiProblem {
    match error {
        SchedulerError::NoSite => ApiProblem::new(
            ProblemCode::InvalidState,
            "the active profile has no valid observing site",
        )
        .with_reason("scheduler-site-missing", &[]),
        SchedulerError::Unavailable(message) => ApiProblem::new(ProblemCode::Unavailable, message)
            .with_reason("scheduler-plan-unavailable", &[]),
        SchedulerError::Invalid(violations) => validation(violations),
        SchedulerError::ProjectNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("project {id} not found"))
                .with_reason("scheduler-project-not-found", &[("id", id.to_string())])
        }
        SchedulerError::ProjectActive(id) => ApiProblem::new(
            ProblemCode::InvalidState,
            format!("project {id} is being imaged"),
        )
        .with_reason("scheduler-project-active", &[]),
        SchedulerError::TargetNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("target {id} not found"))
                .with_reason("scheduler-target-not-found", &[("id", id.to_string())])
        }
        SchedulerError::FrameNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("frame {id} not found"))
                .with_reason("scheduler-frame-not-found", &[("id", id.to_string())])
        }
        SchedulerError::PlanNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, format!("plan {id} not found"))
                .with_reason("scheduler-plan-not-found", &[])
        }
        SchedulerError::NoDarkTime => ApiProblem::new(
            ProblemCode::InvalidState,
            "the coming night does not get dark for two hours",
        )
        .with_reason("scheduler-no-dark-time", &[]),
        SchedulerError::NoDecision => {
            ApiProblem::new(ProblemCode::NotFound, "no decision has been made yet")
                .with_reason("scheduler-no-decision", &[])
        }
        SchedulerError::Store(error) => store_problem(error),
    }
}

fn expected(condition: &IfMatch) -> Option<&str> {
    condition.0.as_deref().filter(|value| *value != "*")
}

fn tagged(stored: StoredProject, status: StatusCode) -> Response {
    let tag = IfMatch::etag_header(&stored.revision);
    let location = format!("{BASE_PATH}/scheduler/projects/{}", stored.project.id);
    let mut response = (status, Json(stored)).into_response();
    response.headers_mut().insert(header::ETAG, tag);
    if status == StatusCode::CREATED
        && let Ok(value) = HeaderValue::from_str(&location)
    {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

/// Night scheduler status: running, current target, pin and skipped targets.
#[utoipa::path(get, path = "/scheduler", operation_id = "getScheduler", tag = "scheduler",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Whether a visit runs, the visit, the last decision, the pin and tonight's skips", body = SchedulerStatus))
)]
async fn get_scheduler(State(core): State<CoreHandle>) -> Json<SchedulerStatus> {
    Json(core.scheduler().status())
}

/// List the scheduler projects (targets and exposure goals) by priority.
#[utoipa::path(get, path = "/scheduler/projects", operation_id = "listSchedulerProjects", tag = "scheduler",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Projects by rank, and the store files that could not be read", body = ProjectList))
)]
async fn list_projects(State(core): State<CoreHandle>) -> Json<ProjectList> {
    Json(core.scheduler().projects())
}

/// Create a scheduler project with targets, exposure goals and constraints.
#[utoipa::path(post, path = "/scheduler/projects", operation_id = "createSchedulerProject", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = Project,
    responses(
        (status = 201, description = "Project created at the end of the priority order", body = StoredProject,
            headers(("ETag" = String, description = "Project revision"), ("Location" = String, description = "Project URL"))),
        (status = 409, description = "Project limit reached (scheduler-project-limit)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid project, with JSON Pointers", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_project(
    State(core): State<CoreHandle>,
    Json(project): Json<Project>,
) -> ApiResult<Response> {
    let stored = core
        .scheduler()
        .create_project(project)
        .await
        .map_err(problem)?;
    Ok(tagged(stored, StatusCode::CREATED))
}

/// One scheduler project with its targets and goals.
#[utoipa::path(get, path = "/scheduler/projects/{id}", operation_id = "getSchedulerProject", tag = "scheduler",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, description = "The project", body = StoredProject,
            headers(("ETag" = String, description = "Project revision"))),
        (status = 404, description = "Unknown project (scheduler-project-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_project(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let stored = core.scheduler().project(id).map_err(problem)?;
    Ok(tagged(stored, StatusCode::OK))
}

/// Change a scheduler project.
#[utoipa::path(put, path = "/scheduler/projects/{id}", operation_id = "replaceSchedulerProject", tag = "scheduler",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Project ID"),
        ("If-Match" = Option<String>, Header, description = "Expected project revision")),
    request_body = Project,
    responses(
        (status = 200, description = "The replaced project; its rank stays", body = StoredProject,
            headers(("ETag" = String, description = "Project revision"))),
        (status = 404, description = "Unknown project (scheduler-project-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "The revision changed (scheduler-project-changed)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid project, with JSON Pointers", body = Problem, content_type = "application/problem+json")
    )
)]
async fn replace_project(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
    Json(project): Json<Project>,
) -> ApiResult<Response> {
    let stored = core
        .scheduler()
        .replace_project(id, expected(&condition), project)
        .await
        .map_err(problem)?;
    Ok(tagged(stored, StatusCode::OK))
}

/// Delete a scheduler project and its record of acquired frames.
#[utoipa::path(delete, path = "/scheduler/projects/{id}", operation_id = "deleteSchedulerProject", tag = "scheduler",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Project ID"),
        ("If-Match" = Option<String>, Header, description = "Expected project revision")),
    responses(
        (status = 204, description = "Project and ledger deleted"),
        (status = 404, description = "Unknown project (scheduler-project-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The project is being imaged (scheduler-project-active)", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "The revision changed (scheduler-project-changed)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_project(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    condition: IfMatch,
) -> ApiResult<StatusCode> {
    core.scheduler()
        .delete_project(id, expected(&condition))
        .await
        .map_err(problem)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set the priority order of the scheduler projects.
#[utoipa::path(put, path = "/scheduler/priorities", operation_id = "setSchedulerPriorities", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = PriorityRequest,
    responses(
        (status = 200, description = "The projects in their new order", body = ProjectList),
        (status = 422, description = "Not a permutation of the project ids (pointer /order, scheduler-order-invalid)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_priorities(
    State(core): State<CoreHandle>,
    Json(request): Json<PriorityRequest>,
) -> ApiResult<Json<ProjectList>> {
    core.scheduler()
        .set_order(&request.order)
        .await
        .map_err(problem)?;
    Ok(Json(core.scheduler().projects()))
}

/// List the saved night plans.
#[utoipa::path(get, path = "/scheduler/plans", operation_id = "listSchedulerPlans", tag = "scheduler",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "The saved night plans by name", body = [PlanSummary]))
)]
async fn list_plans(State(core): State<CoreHandle>) -> ApiResult<Json<Vec<PlanSummary>>> {
    core.scheduler().plans().await.map(Json).map_err(problem)
}

/// Save the current scheduler projects as a named night plan.
#[utoipa::path(post, path = "/scheduler/plans", operation_id = "saveSchedulerPlan", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = PlanRequest,
    responses(
        (status = 200, description = "The current projects are saved under this name; a plan with the same name is replaced", body = PlanSummary),
        (status = 409, description = "Nothing to save (scheduler-plan-empty) or too many plans (scheduler-plan-limit)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name is empty or too long", body = Problem, content_type = "application/problem+json")
    )
)]
async fn save_plan(
    State(core): State<CoreHandle>,
    Json(request): Json<PlanRequest>,
) -> ApiResult<Json<PlanSummary>> {
    core.scheduler()
        .save_plan(&request.name)
        .await
        .map(Json)
        .map_err(problem)
}

/// Create an example night plan with well-known targets for the coming night.
#[utoipa::path(post, path = "/scheduler/plans/example", operation_id = "saveSchedulerExamplePlan", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = PlanRequest,
    responses(
        (status = 200, description = "An example with four targets over the coming night, saved under this name and not loaded yet", body = PlanSummary),
        (status = 409, description = "No observing site (scheduler-site-missing), no two dark hours (scheduler-no-dark-time) or too many plans", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name is empty or too long", body = Problem, content_type = "application/problem+json")
    )
)]
async fn example_plan(
    State(core): State<CoreHandle>,
    Json(request): Json<PlanRequest>,
) -> ApiResult<Json<PlanSummary>> {
    core.scheduler()
        .example_plan(&request.name)
        .await
        .map(Json)
        .map_err(problem)
}

/// Load a saved night plan and switch off all other projects.
#[utoipa::path(post, path = "/scheduler/plans/{id}/load", operation_id = "loadSchedulerPlan", tag = "scheduler",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Plan ID")),
    responses(
        (status = 200, description = "The projects of the plan are back as saved, first in the order and with their progress; every other project is switched off, none is deleted", body = ProjectList),
        (status = 404, description = "Unknown plan (scheduler-plan-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Project limit reached (scheduler-project-limit)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn load_plan(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ProjectList>> {
    core.scheduler()
        .load_plan(id)
        .await
        .map(Json)
        .map_err(problem)
}

/// Delete a saved night plan; the projects stay.
#[utoipa::path(delete, path = "/scheduler/plans/{id}", operation_id = "deleteSchedulerPlan", tag = "scheduler",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Plan ID")),
    responses(
        (status = 204, description = "The saved plan is deleted; the projects stay"),
        (status = 404, description = "Unknown plan (scheduler-plan-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_plan(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    core.scheduler().delete_plan(id).await.map_err(problem)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Imaging progress of a project: acquired, accepted and missing frames per target.
#[utoipa::path(get, path = "/scheduler/projects/{id}/progress", operation_id = "getSchedulerProgress", tag = "scheduler",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, description = "Progress per target and goal", body = [TargetProgress]),
        (status = 404, description = "Unknown project (scheduler-project-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_progress(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<TargetProgress>>> {
    core.scheduler().progress(id).map(Json).map_err(problem)
}

/// List the frames recorded for a scheduler project.
#[utoipa::path(get, path = "/scheduler/projects/{id}/frames", operation_id = "listSchedulerFrames", tag = "scheduler",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Project ID"), FrameQuery),
    responses(
        (status = 200, description = "A page of frames in booking order", body = FramePage),
        (status = 404, description = "Unknown project (scheduler-project-not-found)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "limit, grade or cursor is invalid", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_frames(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Query(query): Query<FrameQuery>,
) -> ApiResult<Json<FramePage>> {
    core.scheduler()
        .frames(id, &query)
        .map(Json)
        .map_err(problem)
}

/// Accept or reject a frame of a scheduler project.
#[utoipa::path(patch, path = "/scheduler/projects/{id}/frames/{imageId}", operation_id = "gradeSchedulerFrame", tag = "scheduler",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Project ID"), ("imageId" = Uuid, Path, description = "Image ID of the frame")),
    request_body = GradePatch,
    responses(
        (status = 200, description = "The frame with its new, final grade", body = FrameEntry),
        (status = 404, description = "Unknown project or frame (scheduler-project-not-found, scheduler-frame-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn grade_frame(
    State(core): State<CoreHandle>,
    Path((id, image)): Path<(Uuid, Uuid)>,
    Json(patch): Json<GradePatch>,
) -> ApiResult<Json<FrameEntry>> {
    core.scheduler()
        .grade_frame(id, image, patch.grade)
        .await
        .map(Json)
        .map_err(problem)
}

/// Which target the scheduler chose last, and why.
#[utoipa::path(get, path = "/scheduler/decision", operation_id = "getSchedulerDecision", tag = "scheduler",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "The last decision with its rejection table and scores", body = Outcome),
        (status = 404, description = "No decision yet (scheduler-no-decision)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_decision(State(core): State<CoreHandle>) -> ApiResult<Json<Outcome>> {
    core.scheduler().decision().map(Json).map_err(problem)
}

/// Which target the scheduler would take now or at a given time, and why.
#[utoipa::path(post, path = "/scheduler/evaluate", operation_id = "evaluateScheduler", tag = "scheduler",
    security(("bearer" = ["read"])),
    request_body = EvaluateRequest,
    responses(
        (status = 200, description = "What the planner would decide at that time; nothing is recorded", body = Outcome),
        (status = 409, description = "No valid site (scheduler-site-missing)", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The plan cannot be calculated (scheduler-plan-unavailable)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn evaluate(
    State(core): State<CoreHandle>,
    Json(request): Json<EvaluateRequest>,
) -> ApiResult<Json<Outcome>> {
    core.scheduler()
        .evaluate(request.at)
        .await
        .map(Json)
        .map_err(problem)
}

/// Simulate the night to see the scheduler's timeline of targets.
#[utoipa::path(post, path = "/scheduler/preview", operation_id = "previewScheduler", tag = "scheduler",
    security(("bearer" = ["read"])),
    request_body = PreviewRequest,
    responses(
        (status = 200, description = "The simulated night; no store, engine or event changes", body = Preview),
        (status = 409, description = "No valid site (scheduler-site-missing)", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The plan cannot be calculated (scheduler-plan-unavailable)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn plan_preview(
    State(core): State<CoreHandle>,
    Json(request): Json<PreviewRequest>,
) -> ApiResult<Json<Preview>> {
    core.scheduler()
        .preview(request.at, request.until)
        .await
        .map(Json)
        .map_err(problem)
}

/// Force a target to be imaged next.
///
/// Ends the current scheduler visit so that the next target is chosen again.
#[utoipa::path(put, path = "/scheduler/pin", operation_id = "pinSchedulerTarget", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = TargetRequest,
    responses(
        (status = 200, description = "The target runs first the next time it is ready", body = SchedulerStatus),
        (status = 404, description = "Unknown target (scheduler-target-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn pin_target(
    State(core): State<CoreHandle>,
    Json(request): Json<TargetRequest>,
) -> ApiResult<Json<SchedulerStatus>> {
    core.scheduler()
        .pin(Some(request.target_id))
        .await
        .map_err(problem)?;
    Ok(Json(core.scheduler().status()))
}

/// Remove the forced next target.
///
/// Ends the current scheduler visit so that the next target is chosen again.
#[utoipa::path(delete, path = "/scheduler/pin", operation_id = "clearSchedulerPin", tag = "scheduler",
    security(("bearer" = ["control"])),
    responses((status = 200, description = "The pin is cleared", body = SchedulerStatus))
)]
async fn clear_pin(State(core): State<CoreHandle>) -> ApiResult<Json<SchedulerStatus>> {
    core.scheduler().pin(None).await.map_err(problem)?;
    Ok(Json(core.scheduler().status()))
}

/// Skip a target for the rest of tonight.
#[utoipa::path(post, path = "/scheduler/skip", operation_id = "skipSchedulerTarget", tag = "scheduler",
    security(("bearer" = ["control"])),
    request_body = TargetRequest,
    responses(
        (status = 200, description = "The target is skipped for the current night", body = SchedulerStatus),
        (status = 404, description = "Unknown target (scheduler-target-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn skip_target(
    State(core): State<CoreHandle>,
    Json(request): Json<TargetRequest>,
) -> ApiResult<Json<SchedulerStatus>> {
    core.scheduler()
        .skip(request.target_id)
        .await
        .map_err(problem)?;
    Ok(Json(core.scheduler().status()))
}

/// Build a sequence that runs the night scheduler, without loading or starting it.
#[utoipa::path(post, path = "/scheduler/build", operation_id = "buildSchedulerSequence", tag = "scheduler",
    security(("bearer" = ["read"])),
    request_body = BuildRequest,
    responses(
        (status = 200, description = "Unsaved native night sequence", body = SequenceDoc),
        (status = 422, description = "Invalid builder option", body = Problem, content_type = "application/problem+json")
    )
)]
async fn build_sequence(Json(request): Json<BuildRequest>) -> ApiResult<Json<SequenceDoc>> {
    ferrosky_sequencer::build::build_scheduler(&request.options, &request.scheduler)
        .map(Json)
        .map_err(|error| ApiProblem::validation_one(&error.pointer, error.message))
}
