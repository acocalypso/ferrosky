// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Job lifecycle routes.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_proto::{Job, JobListQuery, Page, PageQuery, Problem, ProblemCode, Scope};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::{Json, Path, PreferWait, Query};
use crate::map::{job_dto, job_state_kind};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Job operations.
#[derive(OpenApi)]
#[openapi(paths(list_jobs, get_job, cancel_job))]
pub struct Doc;

/// Register the job routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/jobs" => list_jobs, Scope::Read);
    let table = route!(table, GET "/jobs/{id}" => get_job, Scope::Read);
    route!(table, DELETE "/jobs/{id}" => cancel_job, Scope::Control)
}

/// List background jobs (running and finished long operations).
#[utoipa::path(get, path = "/jobs",
    params(("state" = Option<ferrosky_proto::JobState>, Query), ("kind" = Option<String>, Query),
           ("cursor" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    responses((status = 200, body = Page<Job>), (status = 400, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn list_jobs(
    State(core): State<CoreHandle>,
    Query(q): Query<JobListQuery>,
) -> ApiResult<Json<Page<Job>>> {
    let limit = PageQuery {
        limit: q.limit,
        cursor: None,
    }
    .effective_limit() as usize;
    let jobs = core.jobs().list(None, None);
    let start = q.cursor.as_deref().map_or(Ok(0), |raw| {
        let id = Uuid::parse_str(raw).ok();
        jobs.iter()
            .position(|job| Some(job.id) == id)
            .map(|index| index + 1)
            .ok_or_else(|| {
                ApiProblem::new(ProblemCode::BadRequest, "invalid or expired job cursor")
                    .with_reason("cursor-invalid", &[])
            })
    })?;
    let state = q.state.map(job_state_kind);
    let mut matching = jobs
        .into_iter()
        .skip(start)
        .filter(|job| state.is_none_or(|state| job.state == state))
        .filter(|job| q.kind.as_ref().is_none_or(|kind| job.kind == kind));
    let items: Vec<_> = matching
        .by_ref()
        .take(limit)
        .map(|job| job_dto(&job))
        .collect();
    let next_cursor = matching
        .next()
        .and_then(|_| items.last())
        .map(|job| job.id.to_string());
    Ok(Json(Page { items, next_cursor }))
}

fn job_id(raw: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| not_found(raw))
}

fn not_found(id: impl std::fmt::Display) -> ApiProblem {
    ApiProblem::new(ProblemCode::JobNotFound, format!("job {id} not found"))
        .with_reason("job-not-found", &[("id", id.to_string())])
}

/// Status, progress and result of a job, optionally waiting for it to finish.
#[utoipa::path(get, path = "/jobs/{id}",
    params(("id" = Uuid, Path), ("Prefer" = Option<String>, Header)),
    responses((status = 200, body = Job, headers(("Preference-Applied" = String))),
              (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_job(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let id = job_id(&raw)?;
    let snapshot = match wait.0 {
        Some(duration) => core.jobs().wait(id, duration).await,
        None => core.jobs().get(id),
    }
    .ok_or_else(|| not_found(id))?;
    let mut response = Json(job_dto(&snapshot)).into_response();
    if let Some(value) = wait.applied_header() {
        response.headers_mut().insert("preference-applied", value);
    }
    Ok(response)
}

/// Cancel a running job (long operation such as an exposure, slew or download).
#[utoipa::path(delete, path = "/jobs/{id}", params(("id" = Uuid, Path)),
    responses((status = 200, body = Job), (status = 202, body = Job),
              (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn cancel_job(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
) -> ApiResult<Response> {
    let id = job_id(&raw)?;
    let snapshot = core.jobs().cancel(id).ok_or_else(|| not_found(id))?;
    let status = if snapshot.state.is_finished() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(job_dto(&snapshot))).into_response())
}
