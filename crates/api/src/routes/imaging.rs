// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Imaging routes (API.md section 10.6): imaging state and captures.

use crate::extract::{Json, Path, PreferWait, Query};
use crate::map::images::{image_type, imaging_state};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::camera::connected_camera;
use crate::routes::images::{BinaryBody, rendered_response};
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{CameraCaps, RangeCaps, SubFrame};
use ferrosky_imaging::{CameraSlot, CaptureRequest as DomainCapture};
use ferrosky_proto::{
    CaptureCamera, CaptureRequest, FrameTypeDto, ImagingStateDto, Job, LiveViewRequest, Problem,
    ProblemCode, Scope, SubframeDto, Uuid, ValidationErrorItem,
};
use serde::Deserialize;
use std::time::Duration;

/// Most frames one capture job may request.
pub const MAX_COUNT: u32 = 10_000;
/// Longest accepted exposure when the camera reports no limit, seconds.
pub(super) const MAX_EXPOSURE_S: f64 = 86_400.0;

/// Query of `POST /imaging/captures`.
#[derive(Debug, Default, Deserialize)]
pub struct CaptureQuery {
    /// Cancel the job holding the camera first.
    pub preempt: Option<bool>,
}

/// Current imaging state.
#[utoipa::path(get, path = "/imaging", operation_id = "getImaging", tag = "imaging",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Imaging state", body = ImagingStateDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_imaging(State(core): State<CoreHandle>) -> Json<ImagingStateDto> {
    let s = core.imaging().state().borrow().clone();
    Json(imaging_state(&s))
}

fn err(pointer: &str, message: &str) -> ValidationErrorItem {
    ValidationErrorItem {
        pointer: pointer.to_owned(),
        message: message.to_owned(),
    }
}

fn validate_setting(
    value: Option<i32>,
    caps: &RangeCaps,
    pointer: &str,
    errors: &mut Vec<ValidationErrorItem>,
) {
    if let Some(value) = value {
        if !caps.can_set {
            errors.push(err(pointer, "setting is not supported by the camera"));
        } else if !(caps.min..=caps.max).contains(&value) {
            errors.push(err(
                pointer,
                &format!("must be in {}..={}", caps.min, caps.max),
            ));
        }
    }
}

fn subframe(
    request: &SubframeDto,
    caps: &CameraCaps,
    binning: u8,
    errors: &mut Vec<ValidationErrorItem>,
) -> SubFrame {
    let binning = u32::from(binning.max(1));
    if !caps.can_subframe {
        errors.push(err(
            "/subframe",
            "subframes are not supported by the camera",
        ));
    } else if request.width_px == 0
        || request.height_px == 0
        || request
            .x_px
            .checked_add(request.width_px)
            .is_none_or(|end| end > caps.width / binning)
        || request
            .y_px
            .checked_add(request.height_px)
            .is_none_or(|end| end > caps.height / binning)
    {
        errors.push(err(
            "/subframe",
            "subframe must fit inside the binned sensor",
        ));
    }
    SubFrame {
        x: request.x_px,
        y: request.y_px,
        width: request.width_px,
        height: request.height_px,
    }
}

/// Validate a capture request and map it to the imaging service.
pub(super) fn build_request(core: &CoreHandle, req: &CaptureRequest) -> ApiResult<DomainCapture> {
    let (kind, slot) = match req.camera {
        CaptureCamera::Camera => (DeviceKind::Camera, CameraSlot::Camera),
        CaptureCamera::GuideCamera => (DeviceKind::GuideCamera, CameraSlot::GuideCamera),
    };
    let state = connected_camera(core, kind)?.state();
    let caps = state.capabilities.ok_or_else(|| {
        ApiProblem::new(ProblemCode::NotConnected, "camera has disconnected")
            .with_reason("camera-disconnected", &[])
    })?;
    let mut errs = Vec::new();
    if !req.exposure_s.is_finite() || req.exposure_s < 0.0 {
        errs.push(err("/exposureS", "exposureS must be a non-negative number"));
    } else {
        let min = caps.exposure_min_s;
        let max = if caps.exposure_max_s > 0.0 {
            caps.exposure_max_s.min(MAX_EXPOSURE_S)
        } else {
            MAX_EXPOSURE_S
        };
        if req.exposure_s > max {
            errs.push(err(
                "/exposureS",
                &format!("exposureS must be at most {max}"),
            ));
        } else if req.exposure_s < min {
            errs.push(err(
                "/exposureS",
                &format!("exposureS must be at least {min}"),
            ));
        }
    }
    if req.count == 0 || req.count > MAX_COUNT {
        errs.push(err("/count", &format!("count must be in 1..={MAX_COUNT}")));
    }
    let binning = req.binning.and_then(|binning| {
        let supported = u8::try_from(binning)
            .ok()
            .filter(|&bin| bin > 0 && caps.binning_modes.contains(&bin));
        if supported.is_none() {
            errs.push(err("/binning", "binning is not supported by the camera"));
        }
        supported
    });
    let readout_mode = req.readout_mode.and_then(|mode| {
        let supported = u32::try_from(mode).ok().filter(|index| {
            usize::try_from(*index).is_ok_and(|index| index < caps.readout_modes.len())
        });
        if supported.is_none() {
            errs.push(err("/readoutMode", "unknown readout mode"));
        }
        supported
    });
    validate_setting(req.gain, &caps.gain, "/gain", &mut errs);
    validate_setting(req.offset, &caps.offset, "/offset", &mut errs);
    let subframe = req.subframe.as_ref().map(|request| {
        let bin = binning
            .or_else(|| state.status.as_ref().map(|status| status.binning))
            .unwrap_or(1);
        subframe(request, &caps, bin, &mut errs)
    });
    let filter = req.filter.as_deref().map(str::trim);
    if filter.is_some_and(str::is_empty) {
        errs.push(err("/filter", "filter must not be empty"));
    }
    if !errs.is_empty() {
        return Err(ApiProblem::validation(errs));
    }
    if filter.is_some()
        && !core
            .equipment()
            .filter_wheel()
            .is_some_and(|f| f.is_connected())
    {
        return Err(ApiProblem::new(
            ProblemCode::NotConnected,
            "a filter was requested but the filter wheel is not connected",
        )
        .with_reason("capture-filter-wheel-missing", &[]));
    }
    let mut out = DomainCapture::new(
        Duration::from_secs_f64(req.exposure_s),
        image_type(req.type_),
    );
    out.camera = slot;
    out.binning = binning;
    out.gain = req.gain;
    out.offset = req.offset;
    out.readout_mode = readout_mode;
    out.subframe = subframe;
    out.filter = filter.map(str::to_owned);
    out.save = req.save;
    out.target_name = req.target_name.clone().filter(|s| !s.trim().is_empty());
    Ok(out)
}

/// Start a capture job (`count` frames).
#[utoipa::path(post, path = "/imaging/captures", operation_id = "startCapture", tag = "imaging",
    security(("bearer" = ["control"])),
    params(
        ("preempt" = Option<bool>, Query, description = "Cancel the job holding the camera first"),
        ("Prefer" = Option<String>, Header, description = "`wait=N` (N <= 60): answer 200 with the final job when it finishes in time")
    ),
    request_body = CaptureRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait); result {imageId} or {imageIds}", body = Job),
        (status = 202, description = "Job accepted; Location points at the job", body = Job),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Camera not connected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn post_capture(
    State(core): State<CoreHandle>,
    Query(q): Query<CaptureQuery>,
    wait: PreferWait,
    Json(req): Json<CaptureRequest>,
) -> ApiResult<Response> {
    let domain = build_request(&core, &req)?;
    let snap = core.capture_job(domain, req.count, q.preempt.unwrap_or(false))?;
    Ok(job_response(&core, snap, wait).await)
}

/// Start live view on one camera.
#[utoipa::path(post, path = "/imaging/live-view", operation_id = "startLiveView", tag = "imaging",
    security(("bearer" = ["control"])),
    request_body = LiveViewRequest,
    responses(
        (status = 202, description = "Live-view job accepted", body = Job),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Camera unavailable or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid exposure or camera parameters", body = Problem, content_type = "application/problem+json")
    ))]
async fn post_live_view(
    State(core): State<CoreHandle>,
    Json(req): Json<LiveViewRequest>,
) -> ApiResult<Response> {
    let domain = build_preview_request(&core, req)?;
    let job = core.live_view_job(domain)?;
    Ok(job_response(&core, job, PreferWait(None)).await)
}

pub(crate) fn build_preview_request(
    core: &CoreHandle,
    req: LiveViewRequest,
) -> ApiResult<DomainCapture> {
    let capture = CaptureRequest {
        camera: req.camera,
        exposure_s: req.exposure_s,
        type_: FrameTypeDto::Snapshot,
        binning: req.binning,
        gain: None,
        offset: None,
        readout_mode: None,
        subframe: req.subframe,
        filter: None,
        save: false,
        target_name: None,
        count: 1,
    };
    build_request(core, &capture)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LivePreviewQuery {
    frame_id: Option<Uuid>,
}

/// Fetch a live-view JPEG.
#[utoipa::path(get, path = "/imaging/live-view/{id}", operation_id = "getLiveViewFrame", tag = "imaging",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Live-view job id"),
        ("frameId" = Option<Uuid>, Query, description = "Require the preview id from a liveView.frame event")),
    responses(
        (status = 200, description = "Current preview", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 404, description = "Frame unavailable or superseded", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_live_view(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Query(query): Query<LivePreviewQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let preview = core
        .imaging()
        .live_preview(id, query.frame_id)
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::ImageNotFound, "live preview unavailable")
                .with_reason("live-preview-unavailable", &[])
        })?;
    let mut response = rendered_response(&preview, &headers);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}

/// Imaging routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = RouteTable::new();
    let t = route!(t, GET "/imaging" => get_imaging, Scope::Read);
    let t = route!(t, POST "/imaging/captures" => post_capture, Scope::Control);
    let t = route!(t, POST "/imaging/live-view" => post_live_view, Scope::Control);
    route!(t, GET "/imaging/live-view/{id}" => get_live_view, Scope::Read)
}

/// OpenAPI paths of this module.
#[derive(utoipa::OpenApi)]
#[openapi(paths(get_imaging, post_capture, post_live_view, get_live_view))]
pub struct Doc;
