// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat runs and trained exposures (API.md §9.6).
//!
//! A run is a `flats.run` job of the shared flats engine (`ferrosky_app::flats`), the same one
//! the sequencer's flat instructions use.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ferrosky_app::{
    CoreHandle,
    flats::{
        COVER_PROMPT_TIMEOUT_S, CoverPolicy, DEFAULT_COVER_PROMPT_TIMEOUT, FlatRunPlan,
        MAX_ENTRIES, PlannedEntry, RUN_KIND, check_entry,
    },
    jobs::{JobSnapshot, ResourceId},
};
use ferrosky_imaging::CaptureRequest;
use ferrosky_proto::{
    CaptureCamera, CaptureRequest as CaptureInput, FlatEntryRequest, FlatRunRequest, FrameTypeDto,
    Job, Page, Problem, ProblemCode, Scope, TrainedExposureDto, TrainedExposuresCleared,
};
use utoipa::OpenApi;
use uuid::Uuid;

use super::imaging;
use crate::extract::{Json, Path, PreferWait};
use crate::map::job_dto;
use crate::server::{RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};

/// Validate an entry's camera settings and build the capture template the engine adjusts.
///
/// The exposure is a placeholder within the camera's range: the engine sets every exposure.
/// `trainedDark` entries keep the filter only as the lookup key and never move the wheel.
pub(crate) fn capture_template(
    core: &CoreHandle,
    entry: &FlatEntryRequest,
    save: bool,
) -> ApiResult<CaptureRequest> {
    let exposure_s = core
        .equipment()
        .camera()
        .and_then(|camera| camera.state().capabilities)
        .map_or(1.0, |caps| caps.exposure_min_s.max(0.0));
    imaging::build_request(
        core,
        &CaptureInput {
            camera: CaptureCamera::Camera,
            exposure_s,
            type_: FrameTypeDto::Flat,
            binning: entry.binning,
            gain: entry.gain,
            offset: entry.offset,
            readout_mode: entry.readout_mode,
            subframe: None,
            filter: if entry.mode.is_dark() {
                None
            } else {
                entry.filter.clone()
            },
            save,
            target_name: None,
            count: 1,
        },
    )
}

/// Move validation pointers of an entry problem below `/entries/{index}`.
fn under_entry(mut problem: ApiProblem, index: usize) -> ApiProblem {
    if let Some(serde_json::Value::Array(errors)) = problem.0.extensions.get_mut("errors") {
        for error in errors {
            if let Some(serde_json::Value::String(pointer)) = error.get_mut("pointer") {
                *pointer = format!("/entries/{index}{pointer}");
            }
        }
    }
    problem
}

fn plan(core: &CoreHandle, request: FlatRunRequest) -> ApiResult<FlatRunPlan> {
    if request.entries.is_empty() || request.entries.len() > MAX_ENTRIES {
        return Err(ApiProblem::validation_one(
            "/entries",
            format!("a flat run needs 1 to {MAX_ENTRIES} entries"),
        ));
    }
    let timeout = match request.cover_prompt_timeout_s {
        None => DEFAULT_COVER_PROMPT_TIMEOUT,
        Some(seconds) if COVER_PROMPT_TIMEOUT_S.contains(&seconds) => {
            Duration::from_secs_f64(seconds)
        }
        Some(_) => {
            return Err(ApiProblem::validation_one(
                "/coverPromptTimeoutS",
                format!(
                    "coverPromptTimeoutS must be between {} and {}",
                    COVER_PROMPT_TIMEOUT_S.start(),
                    COVER_PROMPT_TIMEOUT_S.end()
                ),
            ));
        }
    };
    for (index, entry) in request.entries.iter().enumerate() {
        check_entry(entry).map_err(|problem| {
            ApiProblem::validation_one(
                &format!("/entries/{index}{}", problem.pointer),
                problem.message,
            )
        })?;
    }
    let mut entries = Vec::with_capacity(request.entries.len());
    for (index, entry) in request.entries.into_iter().enumerate() {
        let capture = capture_template(core, &entry, request.save)
            .map_err(|problem| under_entry(problem, index))?;
        entries.push(PlannedEntry {
            request: entry,
            capture,
        });
    }
    Ok(FlatRunPlan {
        entries,
        keep_panel_closed: request.keep_panel_closed,
        cover: CoverPolicy::Prompt { timeout },
        stop_on_failure: request.stop_on_failure,
        dither: request.dither,
    })
}

/// Start a flat run.
#[utoipa::path(post, path = "/flats/runs", operation_id = "startFlatRun", tag = "flats",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "`wait=N` (N <= 60): answer 200 with the final job when it finishes in time")),
    request_body = FlatRunRequest,
    responses(
        (status = 202, description = "Run accepted; `progress.detail` is a FlatRunStatus", body = Job),
        (status = 200, description = "Finished run (Prefer: wait); result is a FlatRunStatus with imageIds", body = Job),
        (status = 409, description = "Camera not connected, a device is busy or a sequence is running", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid entries", body = Problem, content_type = "application/problem+json")
    ))]
async fn start_run(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<FlatRunRequest>,
) -> ApiResult<Response> {
    if let Some(id) = core.jobs().holder(&ResourceId("sequencer")) {
        return Err(
            ApiProblem::new(ProblemCode::SequenceRunning, "a sequence is running")
                .with_reason("sequence-running", &[])
                .with("blockingJobId", id),
        );
    }
    let plan = plan(&core, request)?;
    let job = core.flat_run_job(RUN_KIND, plan)?;
    Ok(job_response(&core, job, wait).await)
}

fn run_snapshot(core: &CoreHandle, raw: &str) -> ApiResult<JobSnapshot> {
    let not_found = || {
        ApiProblem::new(ProblemCode::NotFound, format!("flat run {raw} not found"))
            .with_reason("flat-run-not-found", &[("id", raw.to_string())])
    };
    let id = Uuid::parse_str(raw).map_err(|_| not_found())?;
    core.jobs()
        .get(id)
        .filter(|job| job.kind == RUN_KIND)
        .ok_or_else(not_found)
}

/// List flat runs kept in the job history, newest first.
#[utoipa::path(get, path = "/flats/runs", operation_id = "listFlatRuns", tag = "flats",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Runs as jobs", body = Page<Job>)))]
async fn list_runs(State(core): State<CoreHandle>) -> Json<Page<Job>> {
    let mut runs = core.jobs().list(None, Some(RUN_KIND));
    runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    Json(Page {
        items: runs.iter().map(job_dto).collect(),
        next_cursor: None,
    })
}

/// Read one flat run; honours `Prefer: wait=N`.
#[utoipa::path(get, path = "/flats/runs/{id}", operation_id = "getFlatRun", tag = "flats",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path), ("Prefer" = Option<String>, Header)),
    responses((status = 200, body = Job),
              (status = 404, body = Problem, content_type = "application/problem+json")))]
async fn get_run(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let mut snapshot = run_snapshot(&core, &raw)?;
    if let Some(duration) = wait.0
        && !snapshot.state.is_finished()
    {
        snapshot = core
            .jobs()
            .wait(snapshot.id, duration)
            .await
            .unwrap_or(snapshot);
    }
    let mut response = Json(job_dto(&snapshot)).into_response();
    if let Some(value) = wait.applied_header() {
        response.headers_mut().insert("preference-applied", value);
    }
    Ok(response)
}

/// Cancel a flat run. The light is switched off; the cover stays as it is.
#[utoipa::path(delete, path = "/flats/runs/{id}", operation_id = "cancelFlatRun", tag = "flats",
    security(("bearer" = ["control"])), params(("id" = Uuid, Path)),
    responses((status = 202, body = Job), (status = 200, description = "Already finished", body = Job),
              (status = 404, body = Problem, content_type = "application/problem+json")))]
async fn cancel_run(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
) -> ApiResult<Response> {
    let snapshot = run_snapshot(&core, &raw)?;
    let snapshot = core.jobs().cancel(snapshot.id).unwrap_or(snapshot);
    let status = if snapshot.state.is_finished() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(job_dto(&snapshot))).into_response())
}

fn store_problem(error: String) -> ApiProblem {
    ApiProblem::new(ProblemCode::Internal, error)
}

/// List trained flat exposures, newest first.
#[utoipa::path(get, path = "/flats/trained-exposures", operation_id = "listTrainedFlatExposures", tag = "flats",
    security(("bearer" = ["read"])),
    responses((status = 200, body = Page<TrainedExposureDto>)))]
async fn list_trained(State(core): State<CoreHandle>) -> ApiResult<Json<Page<TrainedExposureDto>>> {
    let items = core.flat_trained_exposures().await.map_err(store_problem)?;
    Ok(Json(Page {
        items,
        next_cursor: None,
    }))
}

/// Delete every trained flat exposure.
#[utoipa::path(delete, path = "/flats/trained-exposures", operation_id = "clearTrainedFlatExposures", tag = "flats",
    security(("bearer" = ["control"])),
    responses((status = 200, body = TrainedExposuresCleared)))]
async fn clear_trained(State(core): State<CoreHandle>) -> ApiResult<Json<TrainedExposuresCleared>> {
    let deleted = core
        .clear_flat_trained_exposures()
        .await
        .map_err(store_problem)?;
    Ok(Json(TrainedExposuresCleared { deleted }))
}

/// Delete one trained flat exposure.
#[utoipa::path(delete, path = "/flats/trained-exposures/{id}", operation_id = "deleteTrainedFlatExposure", tag = "flats",
    security(("bearer" = ["control"])), params(("id" = String, Path)),
    responses((status = 204, description = "Deleted"),
              (status = 404, body = Problem, content_type = "application/problem+json")))]
async fn delete_trained(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if core
        .delete_flat_trained_exposure(id.clone())
        .await
        .map_err(store_problem)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiProblem::new(
            ProblemCode::NotFound,
            format!("trained flat exposure {id} not found"),
        )
        .with_reason("flat-exposure-not-found", &[("id", id.clone())]))
    }
}

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/flats/runs" => start_run, Scope::Control);
    let table = route!(table, GET "/flats/runs" => list_runs, Scope::Read);
    let table = route!(table, GET "/flats/runs/{id}" => get_run, Scope::Read);
    let table = route!(table, DELETE "/flats/runs/{id}" => cancel_run, Scope::Control);
    let table = route!(table, GET "/flats/trained-exposures" => list_trained, Scope::Read);
    let table = route!(table, DELETE "/flats/trained-exposures" => clear_trained, Scope::Control);
    route!(table, DELETE "/flats/trained-exposures/{id}" => delete_trained, Scope::Control)
}

#[derive(OpenApi)]
#[openapi(
    paths(
        start_run,
        list_runs,
        get_run,
        cancel_run,
        list_trained,
        clear_trained,
        delete_trained
    ),
    components(schemas(
        FlatRunRequest,
        FlatEntryRequest,
        ferrosky_proto::FlatMode,
        ferrosky_proto::FlatRunStatus,
        ferrosky_proto::FlatEntryStatus,
        ferrosky_proto::FlatRunPhase,
        ferrosky_proto::FlatItemState,
        TrainedExposureDto,
        TrainedExposuresCleared
    ))
)]
pub(super) struct Doc;
