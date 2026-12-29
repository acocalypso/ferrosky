// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live stacking (`/livestack/*`, API.md section 21).

use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ferrosky_app::livestack::{LivestackError, preview_options};
use ferrosky_app::{CoreHandle, LivestackJobError};
use ferrosky_image::stretch::StretchParams;
use ferrosky_livestack::PreviewOptions;
use ferrosky_proto::{
    LivestackCompositeQuery, LivestackMasterKind, LivestackMasterList, LivestackMasterRequest,
    LivestackPreviewQuery, LivestackSaveRequest, LivestackSaved, LivestackSession,
    LivestackSessionCreate, LivestackSessionList, LivestackStack, Problem, ProblemCode, Scope,
};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::{Json, OptJson, Path, PreferWait, Query};
use crate::routes::images::{BinaryBody, PIXELS_CONTENT_TYPE};
use crate::server::{BASE_PATH, RouteTable, created, job_response};
use crate::{ApiProblem, ApiResult, route};

/// Live-stack operations.
#[derive(OpenApi)]
#[openapi(
    paths(
        list_sessions,
        create_session,
        get_session,
        delete_session,
        start_session,
        stop_session,
        get_stack,
        get_preview,
        get_pixels,
        save_stack,
        get_composite,
        list_masters,
        set_master,
        delete_master
    ),
    components(schemas(
        LivestackSession,
        LivestackSessionList,
        LivestackSessionCreate,
        LivestackStack,
        LivestackSaveRequest,
        LivestackSaved,
        LivestackMasterRequest,
        LivestackMasterList,
        LivestackMasterKind,
    ))
)]
pub struct Doc;

/// Register the live-stack routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = route!(RouteTable::new(), GET "/livestack/sessions" => list_sessions, Scope::Read);
    let t = route!(t, POST "/livestack/sessions" => create_session, Scope::Control);
    let t = route!(t, GET "/livestack/sessions/{id}" => get_session, Scope::Read);
    let t = route!(t, DELETE "/livestack/sessions/{id}" => delete_session, Scope::Control);
    let t = route!(t, POST "/livestack/sessions/{id}/start" => start_session, Scope::Control);
    let t = route!(t, POST "/livestack/sessions/{id}/stop" => stop_session, Scope::Control);
    let t = route!(t, GET "/livestack/sessions/{id}/stack" => get_stack, Scope::Read);
    let t = route!(t, GET "/livestack/sessions/{id}/stack/preview" => get_preview, Scope::Read);
    let t = route!(t, GET "/livestack/sessions/{id}/stack/pixels" => get_pixels, Scope::Read);
    let t = route!(t, POST "/livestack/sessions/{id}/stack/save" => save_stack, Scope::Control);
    let t = route!(t, GET "/livestack/composite" => get_composite, Scope::Read);
    let t = route!(t, GET "/livestack/sessions/{id}/masters" => list_masters, Scope::Read);
    let t = route!(t, PUT "/livestack/sessions/{id}/masters/{kind}" => set_master, Scope::Control);
    route!(t, DELETE "/livestack/sessions/{id}/masters/{kind}" => delete_master, Scope::Control)
}

fn problem(error: &LivestackError) -> ApiProblem {
    let message = error.to_string();
    match error {
        LivestackError::NotFound(id) => ApiProblem::new(ProblemCode::NotFound, message)
            .with_reason("livestack-no-session", &[("id", id.to_string())]),
        LivestackError::NoStack(id) => ApiProblem::new(ProblemCode::InvalidState, message)
            .with_reason("livestack-no-session", &[("id", id.to_string())]),
        LivestackError::MemoryBudget {
            needed,
            available,
            budget,
        } => ApiProblem::new(ProblemCode::InvalidState, message).with_reason(
            "livestack-memory-budget",
            &[
                ("needed", format_mib(*needed)),
                ("available", format_mib(*available)),
                ("budget", format_mib(*budget)),
            ],
        ),
        LivestackError::Invalid(detail) => ApiProblem::validation_one("/", detail.clone())
            .with_reason("livestack-invalid", &[("detail", detail.clone())]),
        LivestackError::State(detail) => ApiProblem::new(ProblemCode::InvalidState, message)
            .with_reason("livestack-session-state", &[("detail", detail.clone())]),
        LivestackError::ImageNotFound(id) => ApiProblem::new(ProblemCode::ImageNotFound, message)
            .with_reason("livestack-image-not-found", &[("id", id.to_string())]),
        LivestackError::Mismatch(detail) => ApiProblem::new(ProblemCode::InvalidArgument, message)
            .with_reason("livestack-master-mismatch", &[("detail", detail.clone())]),
        LivestackError::Io(detail) => {
            tracing::error!(%detail, "live stack failure");
            ApiProblem::new(
                ProblemCode::Internal,
                "the live stack could not be processed",
            )
            .with_reason("livestack-io", &[])
        }
    }
}

fn format_mib(bytes: u64) -> String {
    format!("{} MiB", bytes.div_ceil(1024 * 1024))
}

fn job_problem(error: LivestackJobError) -> ApiProblem {
    match error {
        LivestackJobError::Livestack(error) => problem(&error),
        LivestackJobError::Job(error) => ApiProblem::from(&error),
    }
}

/// Run a blocking service call off the tokio workers.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, LivestackError> + Send + 'static,
) -> ApiResult<T> {
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => result.map_err(|error| problem(&error)),
        Err(error) => {
            tracing::error!(%error, "live-stack task failed");
            Err(ApiProblem::new(
                ProblemCode::Internal,
                "the live stack could not be processed",
            )
            .with_reason("livestack-io", &[]))
        }
    }
}

fn stretch(
    mode: Option<&str>,
    target_median: Option<f64>,
    shadow_clip_mad: Option<f64>,
    linked: Option<bool>,
    defaults: StretchParams,
) -> ApiResult<Option<StretchParams>> {
    match mode.unwrap_or("auto") {
        "none" => Ok(None),
        "auto" => {
            if let Some(median) = target_median
                && !(median > 0.0 && median < 1.0)
            {
                return Err(ApiProblem::validation_one(
                    "/targetMedian",
                    "must be between 0 and 1",
                ));
            }
            Ok(Some(StretchParams {
                target_median: target_median.unwrap_or(defaults.target_median),
                shadow_clip_mad: shadow_clip_mad.unwrap_or(defaults.shadow_clip_mad),
                linked: linked.unwrap_or(defaults.linked),
            }))
        }
        _ => Err(ApiProblem::validation_one(
            "/stretch",
            "must be auto or none",
        )),
    }
}

fn format_is_png(format: Option<&str>) -> ApiResult<bool> {
    match format.unwrap_or("jpeg") {
        "jpeg" | "jpg" => Ok(false),
        "png" => Ok(true),
        _ => Err(ApiProblem::validation_one("/format", "must be jpeg or png")),
    }
}

fn header_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == "*" || t == etag)
        })
}

/// List live stacking sessions.
#[utoipa::path(get, path = "/livestack/sessions", operation_id = "listLivestackSessions", tag = "livestack",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Live-stack sessions, newest first, with the memory budget and the frames dropped by the queue of 2", body = LivestackSessionList))
)]
async fn list_sessions(State(core): State<CoreHandle>) -> Json<LivestackSessionList> {
    Json(core.livestack().list())
}

/// Create a live stacking (EAA) session that stacks new images as they arrive.
#[utoipa::path(post, path = "/livestack/sessions", operation_id = "createLivestackSession", tag = "livestack",
    security(("bearer" = ["control"])),
    request_body = LivestackSessionCreate,
    responses(
        (status = 201, description = "Session started; it stacks saved light frames of its target and filter", body = LivestackSession),
        (status = 409, description = "`livestack-memory-budget`: the stack would exceed the memory budget", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid binning, kappa or hfrFactor", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_session(
    State(core): State<CoreHandle>,
    OptJson(request): OptJson<LivestackSessionCreate>,
) -> ApiResult<Response> {
    let session = core
        .livestack()
        .create(&request.unwrap_or_default())
        .map_err(|error| problem(&error))?;
    Ok(created(
        &format!("{BASE_PATH}/livestack/sessions/{}", session.id),
        &session,
    ))
}

/// Status of one live stacking session.
#[utoipa::path(get, path = "/livestack/sessions/{id}", operation_id = "getLivestackSession", tag = "livestack",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200, description = "The session", body = LivestackSession),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<LivestackSession>> {
    core.livestack().get(id).map(Json).map_err(|e| problem(&e))
}

/// Delete a live stacking session.
#[utoipa::path(delete, path = "/livestack/sessions/{id}", operation_id = "deleteLivestackSession", tag = "livestack",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 204, description = "The session was stopped and removed; its memory is free"),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let service = core.livestack().clone();
    blocking(move || service.delete(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Restart a stopped live stacking session with an empty stack.
#[utoipa::path(post, path = "/livestack/sessions/{id}/start", operation_id = "startLivestackSession", tag = "livestack",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200, description = "A stopped or failed session runs again with an empty stack", body = LivestackSession),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-session-state` (it runs) or `livestack-memory-budget`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<LivestackSession>> {
    core.livestack()
        .restart(id)
        .map(Json)
        .map_err(|e| problem(&e))
}

/// Stop a live stacking session.
#[utoipa::path(post, path = "/livestack/sessions/{id}/stop", operation_id = "stopLivestackSession", tag = "livestack",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200, description = "The session stopped; its stack and masters are freed. Save the stack first", body = LivestackSession),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn stop_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<LivestackSession>> {
    let service = core.livestack().clone();
    blocking(move || service.stop(id)).await.map(Json)
}

/// Information about the current stacked image: frame count and size.
#[utoipa::path(get, path = "/livestack/sessions/{id}/stack", operation_id = "getLivestackStack", tag = "livestack",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200, description = "Size, frame counts, median and noise of the stack", body = LivestackStack),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-no-session`: no frame is stacked yet, or the session was stopped", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_stack(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<LivestackStack>> {
    let service = core.livestack().clone();
    blocking(move || service.stack_info(id)).await.map(Json)
}

/// Stretched preview picture of the live stacked image.
#[utoipa::path(get, path = "/livestack/sessions/{id}/stack/preview", operation_id = "getLivestackPreview", tag = "livestack",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Session id"),
        LivestackPreviewQuery,
        ("If-None-Match" = Option<String>, Header, description = "ETag of a cached copy")
    ),
    responses(
        (status = 200, description = "Stretched preview of the stack; ETag = session, frame count and parameters", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-no-session`: no stack yet or stopped", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid parameter", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_preview(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Query(q): Query<LivestackPreviewQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let png = format_is_png(q.format.as_deref())?;
    let stretch = stretch(
        q.stretch.as_deref(),
        q.target_median,
        q.shadow_clip_mad,
        q.linked,
        core.imaging()
            .default_preview_params()
            .stretch
            .unwrap_or_default(),
    )?;
    let options = preview_options(q.width, png, q.quality, stretch);
    let service = core.livestack().clone();
    let session = service.get(id).map_err(|e| problem(&e))?;
    let etag = format!(
        "\"ls-{id}-{}-{}-{:x}\"",
        session.frames,
        session.rejected_frames,
        fingerprint(&options)
    );
    if etag_matches(&headers, &etag) && session.frames > 0 {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        response
            .headers_mut()
            .insert(header::ETAG, header_value(&etag));
        return Ok(response);
    }
    let bytes = blocking(move || service.preview(id, &options)).await?;
    let mut response = bytes.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if png { "image/png" } else { "image/jpeg" }),
    );
    h.insert(header::ETAG, header_value(&etag));
    Ok(response)
}

fn fingerprint(options: &PreviewOptions) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{options:?}").hash(&mut hasher);
    hasher.finish()
}

/// Raw pixel data of the live stacked image.
#[utoipa::path(get, path = "/livestack/sessions/{id}/stack/pixels", operation_id = "getLivestackPixels", tag = "livestack",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200,
            description = "The stack as little-endian u16 samples, rows top to bottom, channels interleaved (width x height x channels x 2 bytes), rounded and clamped to 0..65535 in ADU of the input frames.",
            body = BinaryBody, content_type = "application/vnd.ferrosky.pixels",
            headers(
                ("X-Width" = u32, description = "Width in pixels"),
                ("X-Height" = u32, description = "Height in pixels"),
                ("X-Channels" = u8, description = "1 (mono) or 3 (RGB)"),
                ("X-Frames" = u32, description = "Frames in the stack")
            )),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-no-session`: no stack yet or stopped", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_pixels(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let service = core.livestack().clone();
    let (snap, body) = blocking(move || {
        let snap = service.snapshot(id)?;
        let mut body = Vec::with_capacity(snap.pixels.len() * 2);
        for sample in &snap.pixels {
            body.extend_from_slice(&sample.to_le_bytes());
        }
        Ok((snap, body))
    })
    .await?;
    let mut response = body.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(PIXELS_CONTENT_TYPE),
    );
    for (name, value) in [
        ("x-width", snap.width.to_string()),
        ("x-height", snap.height.to_string()),
        ("x-channels", snap.channels.to_string()),
        ("x-frames", snap.frames.to_string()),
    ] {
        h.insert(HeaderName::from_static(name), header_value(&value));
    }
    Ok(response)
}

/// Save the live stacked image to a file.
#[utoipa::path(post, path = "/livestack/sessions/{id}/stack/save", operation_id = "saveLivestackStack", tag = "livestack",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session id"), ("Prefer" = Option<String>, Header, description = "wait=N")),
    request_body(content = LivestackSaveRequest, description = "Optional file name"),
    responses(
        (status = 202, description = "Job `livestack.save`: writes the stack as FITS (`NCOMBINE`, `STACKCNT`) under `livestack/` in the images directory and registers the image(s); the job result is a `LivestackSaved`", body = ferrosky_proto::Job),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-no-session`: no stack yet or stopped", body = Problem, content_type = "application/problem+json")
    )
)]
async fn save_stack(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    wait: PreferWait,
    OptJson(request): OptJson<LivestackSaveRequest>,
) -> ApiResult<Response> {
    let name = request.and_then(|r| r.name);
    let job = core.livestack_save_job(id, name).map_err(job_problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// Color composite of up to three live stacks, for example from mono camera filters.
#[utoipa::path(get, path = "/livestack/composite", operation_id = "getLivestackComposite", tag = "livestack",
    security(("bearer" = ["read"])),
    params(LivestackCompositeQuery),
    responses(
        (status = 200, description = "RGB PNG of up to three mono stacks of one size (a missing colour is black); every channel is stretched on its own", body = BinaryBody, content_type = "image/png"),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`livestack-no-session`: a named session holds no stack", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No session named, colour stacks or stacks of different sizes", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_composite(
    State(core): State<CoreHandle>,
    Query(q): Query<LivestackCompositeQuery>,
) -> ApiResult<Response> {
    let stretch = stretch(
        q.stretch.as_deref(),
        q.target_median,
        q.shadow_clip_mad,
        Some(false),
        StretchParams::default(),
    )?;
    let options = preview_options(q.width, true, None, stretch);
    let service = core.livestack().clone();
    let (red, green, blue) = (q.red, q.green, q.blue);
    let bytes = blocking(move || service.composite(red, green, blue, &options)).await?;
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    Ok(response)
}

/// Calibration masters (dark, flat, bias) of a live stacking session.
#[utoipa::path(get, path = "/livestack/sessions/{id}/masters", operation_id = "listLivestackMasters", tag = "livestack",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Session id")),
    responses(
        (status = 200, description = "The masters the session calibrates with", body = LivestackMasterList),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_masters(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<LivestackMasterList>> {
    core.livestack()
        .masters(id)
        .map(Json)
        .map_err(|e| problem(&e))
}

/// Build a calibration master from images and use it in a live stacking session.
#[utoipa::path(put, path = "/livestack/sessions/{id}/masters/{kind}", operation_id = "setLivestackMaster", tag = "livestack",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Session id"),
        ("kind" = LivestackMasterKind, Path, description = "bias, dark or flat"),
        ("Prefer" = Option<String>, Header, description = "wait=N")
    ),
    request_body = LivestackMasterRequest,
    responses(
        (status = 202, description = "Job `livestack.master`: averages the saved images into the master (a dark contains the bias; a flat has the bias removed). The job result is a `LivestackMasterInfo`", body = ferrosky_proto::Job),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No images, more than 64, or a bad kind", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_master(
    State(core): State<CoreHandle>,
    Path((id, kind)): Path<(Uuid, LivestackMasterKind)>,
    wait: PreferWait,
    Json(request): Json<LivestackMasterRequest>,
) -> ApiResult<Response> {
    if request.image_ids.is_empty() || request.image_ids.len() > 64 {
        return Err(ApiProblem::validation_one(
            "/imageIds",
            "give 1 to 64 images",
        ));
    }
    let job = core
        .livestack_master_job(id, kind, request.image_ids)
        .map_err(job_problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// Remove a calibration master from a live stacking session.
#[utoipa::path(delete, path = "/livestack/sessions/{id}/masters/{kind}", operation_id = "deleteLivestackMaster", tag = "livestack",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Session id"),
        ("kind" = LivestackMasterKind, Path, description = "bias, dark or flat")
    ),
    responses(
        (status = 204, description = "The master was removed (also when the session had none)"),
        (status = 404, description = "`livestack-no-session`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_master(
    State(core): State<CoreHandle>,
    Path((id, kind)): Path<(Uuid, LivestackMasterKind)>,
) -> ApiResult<StatusCode> {
    core.livestack()
        .clear_master(id, kind)
        .map_err(|e| problem(&e))?;
    Ok(StatusCode::NO_CONTENT)
}
