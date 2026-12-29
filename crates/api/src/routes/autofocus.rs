// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Autofocus runs, durable reports and image analysis.

use super::{images::BinaryBody, imaging};
use crate::extract::{Json, Path, PreferWait, Query};
use crate::server::{RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};
use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use ferrosky_app::{
    CoreHandle,
    core::{AutofocusJobError, AutofocusReportError},
    jobs::{JobOutcome, JobSnapshot, JobSpec, ResourceId},
};
use ferrosky_autofocus::{
    analysis::{StarMetrics, star_metrics},
    mask,
    run::{Region, RunReport, RunRequest, StepStar},
};
use ferrosky_core::error::ErrorKind;
use ferrosky_proto::{
    CaptureCamera, CaptureRequest, FrameTypeDto, Job, Page, Problem, ProblemCode, Scope,
    SubframeDto,
};
use serde::Deserialize;
use std::str::FromStr;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

pub(super) fn start(core: &CoreHandle, request: RunRequest) -> ApiResult<JobSnapshot> {
    let profile = core.profiles().active();
    let camera = &profile.settings.camera;
    let current = core
        .equipment()
        .filter_wheel()
        .and_then(|wheel| wheel.state().status);
    let filter = profile
        .settings
        .filters
        .iter()
        .find(|filter| {
            request.filter.as_deref().map_or_else(
                || current.as_ref().and_then(|state| state.slot) == Some(filter.slot),
                |name| {
                    Uuid::from_str(name).ok() == Some(filter.id)
                        || name.eq_ignore_ascii_case(&filter.name)
                        || name
                            .strip_prefix("slot:")
                            .and_then(|slot| u16::from_str(slot).ok())
                            == Some(filter.slot)
                },
            )
        })
        .and_then(|filter| filter.autofocus.as_ref());
    let subframe = request.subframe.map(|r| SubframeDto {
        x_px: r.x_px,
        y_px: r.y_px,
        width_px: r.width_px,
        height_px: r.height_px,
    });
    let capture = imaging::build_request(
        core,
        &CaptureRequest {
            camera: CaptureCamera::Camera,
            type_: FrameTypeDto::Snapshot,
            count: 1,
            save: false,
            exposure_s: request
                .exposure_s
                .or_else(|| filter.and_then(|f| f.exposure_s))
                .unwrap_or(1.0),
            binning: request
                .binning
                .or_else(|| filter.and_then(|f| f.binning))
                .or(Some(u32::from(camera.binning))),
            gain: request
                .gain
                .or_else(|| filter.and_then(|f| f.gain))
                .or(camera.gain),
            offset: request
                .offset
                .or_else(|| filter.and_then(|f| f.offset))
                .or(camera.offset),
            readout_mode: None,
            subframe,
            filter: request.filter,
            target_name: None,
        },
    )?;
    core.autofocus_job(
        capture,
        request.initial_position,
        request
            .options
            .unwrap_or_else(|| profile.settings.autofocus.clone()),
    )
    .map_err(|error| match error {
        AutofocusJobError::Job(error) => error.into(),
        AutofocusJobError::Options(error) => {
            ApiProblem::validation_one(&format!("/options/{}", error.field), error.message)
        }
        AutofocusJobError::NotConnected(_) => {
            ApiProblem::new(ProblemCode::NotConnected, error.to_string())
                .with_reason("autofocus-device-missing", &[])
        }
        AutofocusJobError::FocuserBusy => {
            ApiProblem::new(ProblemCode::InvalidState, error.to_string())
                .with_reason("autofocus-focuser-busy", &[])
        }
        AutofocusJobError::WrongCamera => ApiProblem::validation_one("/camera", error.to_string())
            .with_reason("autofocus-wrong-camera", &[]),
    })
}

/// Start an autofocus run that moves the focuser and takes images to find best focus.
#[utoipa::path(post, path = "/autofocus/runs", operation_id = "startAutofocus", tag = "autofocus", security(("bearer" = ["control"])),
    request_body = RunRequest, responses((status = 202, body = Job), (status = 200, body = Job),
    (status = 409, body = Problem), (status = 422, body = Problem)))]
async fn run(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<RunRequest>,
) -> ApiResult<Response> {
    Ok(job_response(&core, start(&core, request)?, wait).await)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ReportQuery {
    before: Option<Uuid>,
    limit: Option<usize>,
}

fn report_error(error: &AutofocusReportError) -> ApiProblem {
    match error {
        AutofocusReportError::NotFound(_) => {
            ApiProblem::new(ProblemCode::NotFound, error.to_string())
                .with_reason("autofocus-report-not-found", &[])
        }
        _ => ApiProblem::new(ProblemCode::Internal, error.to_string()),
    }
}

/// History of autofocus runs with their focus curves, newest first.
#[utoipa::path(get, path = "/autofocus/reports", operation_id = "listAutofocusReports", tag = "autofocus",
    security(("bearer" = ["read"])), params(ReportQuery), responses((status = 200, body = Page<RunReport>)))]
async fn list(
    State(core): State<CoreHandle>,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Page<RunReport>>> {
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let mut items = core
        .autofocus_reports(query.before, limit + 1)
        .await
        .map_err(|error| report_error(&error))?;
    let next_cursor = if items.len() > limit {
        items.truncate(limit);
        items.last().map(|report| report.id.to_string())
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}

/// The result of the most recent autofocus run.
#[utoipa::path(get, path = "/autofocus/reports/latest", operation_id = "getLatestAutofocusReport", tag = "autofocus",
    security(("bearer" = ["read"])), responses((status = 200, body = RunReport), (status = 404, body = Problem)))]
async fn latest(State(core): State<CoreHandle>) -> ApiResult<Json<RunReport>> {
    core.autofocus_reports(None, 1)
        .await
        .map_err(|error| report_error(&error))?
        .into_iter()
        .next()
        .map(Json)
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::NotFound, "no autofocus reports")
                .with_reason("autofocus-no-reports", &[])
        })
}

/// One autofocus run report by id, with its focus curve and result.
#[utoipa::path(get, path = "/autofocus/reports/{id}", operation_id = "getAutofocusReport", tag = "autofocus",
    security(("bearer" = ["read"])), params(("id" = Uuid, Path)), responses((status = 200, body = RunReport), (status = 404, body = Problem)))]
async fn get(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Json<RunReport>> {
    core.autofocus_report(id)
        .await
        .map(Json)
        .map_err(|error| report_error(&error))
}

fn preview_unavailable() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "the step preview is not available")
        .with_reason("autofocus-preview-unavailable", &[])
}

/// A preview of one measured step. The daemon keeps previews of the current and the previous
/// run only, so an older step answers 404 and the client shows its numbers alone.
#[utoipa::path(get, path = "/autofocus/runs/{id}/steps/{index}/preview", operation_id = "getAutofocusStepPreview", tag = "autofocus",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Autofocus job id"),
        ("index" = u16, Path, description = "Zero-based step index"),
        ("If-None-Match" = Option<String>, Header, description = "ETag of a cached copy")),
    responses(
        (status = 200, description = "JPEG with a long edge of at most 512 px. Headers X-Width, X-Height and X-Scale (preview pixels per sensor pixel)", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 404, description = "Evicted, disabled or unknown step (reason autofocus-preview-unavailable)", body = Problem, content_type = "application/problem+json")))]
async fn step_preview(
    State(core): State<CoreHandle>,
    Path((id, index)): Path<(Uuid, u16)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let preview = core
        .autofocus_step_preview(id, index)
        .ok_or_else(preview_unavailable)?;
    let etag = HeaderValue::from_str(&format!("\"af-{id}-{index}\""))
        .map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))?;
    let cache = HeaderValue::from_static("private, max-age=86400, immutable");
    if headers.get(header::IF_NONE_MATCH) == Some(&etag) {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::CACHE_CONTROL, cache)],
        )
            .into_response());
    }
    let number = |value: String| {
        HeaderValue::from_str(&value)
            .map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))
    };
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, cache),
            (
                header::HeaderName::from_static("x-width"),
                number(preview.info.width.to_string())?,
            ),
            (
                header::HeaderName::from_static("x-height"),
                number(preview.info.height.to_string())?,
            ),
            (
                header::HeaderName::from_static("x-scale"),
                number(preview.info.scale.to_string())?,
            ),
        ],
        preview.jpeg,
    )
        .into_response())
}

/// The brightest stars detected in one step, in preview coordinates. Available while the
/// preview is.
#[utoipa::path(get, path = "/autofocus/runs/{id}/steps/{index}/stars", operation_id = "getAutofocusStepStars", tag = "autofocus",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Autofocus job id"),
        ("index" = u16, Path, description = "Zero-based step index")),
    responses((status = 200, body = Page<StepStar>), (status = 404, body = Problem)))]
async fn step_stars(
    State(core): State<CoreHandle>,
    Path((id, index)): Path<(Uuid, u16)>,
) -> ApiResult<Json<Page<StepStar>>> {
    core.autofocus_step_preview(id, index)
        .map(|preview| Json(Page::all(preview.stars)))
        .ok_or_else(preview_unavailable)
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AnalysisRequest {
    image_id: Uuid,
    region: Option<Region>,
}

async fn submit_analysis(
    core: &CoreHandle,
    request: AnalysisRequest,
    wait: PreferWait,
    bahtinov: bool,
) -> ApiResult<Response> {
    let engine = core.clone();
    let kind = if bahtinov {
        "analysis.bahtinov"
    } else {
        "analysis.star-metrics"
    };
    let job = core.jobs().spawn(
        JobSpec {
            kind,
            resources: vec![ResourceId("analysis")],
            preempt: false,
        },
        move |ctx| async move {
            if ctx.token.is_cancelled() {
                return JobOutcome::Cancelled;
            }
            let outcome = async {
                let image = engine
                    .imaging()
                    .frame(request.image_id)
                    .await
                    .map_err(|error| error.to_string())?;
                tokio::task::spawn_blocking(move || {
                    if bahtinov {
                        let result = mask::analyze(&image.frame, request.region)
                            .map_err(|error| error.to_string())?;
                        serde_json::to_value(result).map_err(|error| error.to_string())
                    } else {
                        let result: StarMetrics =
                            star_metrics(&image.frame).map_err(|error| error.to_string())?;
                        serde_json::to_value(result).map_err(|error| error.to_string())
                    }
                })
                .await
                .map_err(|error| error.to_string())?
            }
            .await;
            if ctx.token.is_cancelled() {
                return JobOutcome::Cancelled;
            }
            match outcome {
                Ok(value) => JobOutcome::Succeeded(value),
                Err(message) => JobOutcome::Failed {
                    kind: ErrorKind::InvalidArgument,
                    message,
                    extra: serde_json::Map::new(),
                },
            }
        },
    )?;
    Ok(job_response(core, job, wait).await)
}

/// Measure the focus error from a Bahtinov mask diffraction pattern in an image.
#[utoipa::path(post, path = "/analysis/bahtinov", operation_id = "analyzeBahtinov", tag = "autofocus",
    security(("bearer" = ["control"])), request_body = AnalysisRequest,
    responses((status = 202, body = Job), (status = 200, body = Job)))]
async fn bahtinov(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<AnalysisRequest>,
) -> ApiResult<Response> {
    submit_analysis(&core, request, wait, true).await
}

/// Measure star size (HFR, FWHM) and star count in a captured image.
#[utoipa::path(post, path = "/analysis/star-metrics", operation_id = "analyzeStarMetrics", tag = "autofocus",
    security(("bearer" = ["control"])), request_body = AnalysisRequest,
    responses((status = 202, body = Job), (status = 200, body = Job)))]
async fn stars(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<AnalysisRequest>,
) -> ApiResult<Response> {
    if request.region.is_some() {
        return Err(ApiProblem::validation_one(
            "/region",
            "star metrics measure the entire frame",
        ));
    }
    submit_analysis(&core, request, wait, false).await
}

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/autofocus/runs" => run, Scope::Control);
    let table = route!(table, GET "/autofocus/reports" => list, Scope::Read);
    let table = route!(table, GET "/autofocus/reports/latest" => latest, Scope::Read);
    let table = route!(table, GET "/autofocus/reports/{id}" => get, Scope::Read);
    let table = route!(table, GET "/autofocus/runs/{id}/steps/{index}/preview" => step_preview, Scope::Read);
    let table =
        route!(table, GET "/autofocus/runs/{id}/steps/{index}/stars" => step_stars, Scope::Read);
    let table = route!(table, POST "/analysis/bahtinov" => bahtinov, Scope::Control);
    route!(table, POST "/analysis/star-metrics" => stars, Scope::Control)
}

#[derive(OpenApi)]
#[openapi(
    paths(run, list, latest, get, step_preview, step_stars, bahtinov, stars),
    components(schemas(mask::MaskResult, StarMetrics))
)]
pub(super) struct Doc;

#[cfg(test)]
mod tests;
