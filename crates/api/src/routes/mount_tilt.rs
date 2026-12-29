// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The tilt of an alt-azimuth mount whose base is not level.

use axum::extract::State;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::core::{DEFAULT_TILT_POINTS, PlateSolveError, TiltOptions};
use ferrosky_proto::mount_tilt::{MountTiltRequest, MountTiltState, MountTiltUpdate};
use ferrosky_proto::{Job, Problem, ProblemCode, Scope};

use super::imaging::build_preview_request;
use super::mount::{mount, reject_parked};
use super::platesolve::problem;
use crate::extract::{Json, PreferWait};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};

/// Smallest range of azimuth that tells a lean from an offset.
const LEAST_SPAN_DEG: f64 = 40.0;

/// Measure how far the base of an alt-azimuth mount leans.
///
/// Moves the mount to several directions and takes an exposure in each.
#[utoipa::path(post, path = "/observatory/mount-tilt", operation_id = "measureMountTilt", tag = "observatory",
    security(("bearer" = ["control"])), request_body = MountTiltRequest,
    responses((status = 202, description = "Measuring job", body = Job),
              (status = 200, description = "Finished job with a MountTiltState on success", body = Job),
              (status = 409, description = "No mount, a parked or an equatorial one (`mount-tilt-equatorial`), or camera, mount or solver is busy", body = Problem, content_type = "application/problem+json"),
              (status = 422, description = "Number of fields or azimuth range outside the limits", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn measure(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<MountTiltRequest>,
) -> ApiResult<Response> {
    core.mount_writable()?;
    reject_parked(&mount(&core)?)?;
    let points = request.points.unwrap_or(DEFAULT_TILT_POINTS);
    if !(3..=8).contains(&points) {
        return Err(ApiProblem::validation_one("/points", "must be in [3, 8]"));
    }
    for (pointer, azimuth) in [
        ("/azimuthFromDeg", request.azimuth_from_deg),
        ("/azimuthToDeg", request.azimuth_to_deg),
    ] {
        if azimuth.is_some_and(|azimuth| !(0.0..=360.0).contains(&azimuth)) {
            return Err(ApiProblem::validation_one(pointer, "must be in [0, 360]"));
        }
    }
    if let (Some(from), Some(to)) = (request.azimuth_from_deg, request.azimuth_to_deg)
        && (to - from).abs() < 360.0
        && (to - from).rem_euclid(360.0) < LEAST_SPAN_DEG
    {
        return Err(ApiProblem::validation_one(
            "/azimuthToDeg",
            "the range must cover at least 40 degrees",
        )
        .with_reason(
            "mount-tilt-range",
            &[("min", format!("{LEAST_SPAN_DEG:.0}"))],
        ));
    }
    if !core.mount_tilt().applies {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "the tilt is only measured for an alt-azimuth mount",
        )
        .with_reason("mount-tilt-equatorial", &[]));
    }
    let options = TiltOptions {
        capture: build_preview_request(&core, request.capture)?,
        points,
        from_deg: request.azimuth_from_deg,
        to_deg: request.azimuth_to_deg,
        compensate: request.compensate.unwrap_or(true),
    };
    let job = core
        .mount_tilt_job(options)
        .map_err(|error: PlateSolveError| problem(error))?;
    Ok(job_response(&core, job, wait).await)
}

/// Measured tilt of the mount and what is done about it.
#[utoipa::path(get, path = "/devices/mount/tilt", operation_id = "getMountTilt", tag = "mount",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Tilt of the mount", body = MountTiltState)))]
async fn state(State(core): State<CoreHandle>) -> Json<MountTiltState> {
    Json(core.mount_tilt())
}

/// Correct gotos and tracking with the measured tilt, or stop doing so.
#[utoipa::path(put, path = "/devices/mount/tilt", operation_id = "setMountTilt", tag = "mount",
    security(("bearer" = ["control"])), request_body = MountTiltUpdate,
    responses((status = 200, description = "Tilt of the mount", body = MountTiltState),
              (status = 409, description = "No mount, or nothing is measured (`mount-tilt-unknown`)", body = Problem, content_type = "application/problem+json")))]
async fn update(
    State(core): State<CoreHandle>,
    Json(request): Json<MountTiltUpdate>,
) -> ApiResult<Json<MountTiltState>> {
    core.mount_writable()?;
    mount(&core)?;
    if !core.set_mount_tilt_compensation(request.compensate).await? && request.compensate {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "the tilt of the mount is not measured",
        )
        .with_reason("mount-tilt-unknown", &[]));
    }
    Ok(Json(core.mount_tilt()))
}

/// Forget the measured tilt.
#[utoipa::path(delete, path = "/devices/mount/tilt", operation_id = "clearMountTilt", tag = "mount",
    security(("bearer" = ["control"])),
    responses((status = 200, description = "Tilt of the mount", body = MountTiltState)))]
async fn clear(State(core): State<CoreHandle>) -> ApiResult<Json<MountTiltState>> {
    core.mount_writable()?;
    core.clear_mount_tilt().await?;
    Ok(Json(core.mount_tilt()))
}

pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table =
        route!(RouteTable::new(), POST "/observatory/mount-tilt" => measure, Scope::Control);
    let table = route!(table, GET "/devices/mount/tilt" => state, Scope::Read);
    let table = route!(table, PUT "/devices/mount/tilt" => update, Scope::Control);
    route!(table, DELETE "/devices/mount/tilt" => clear, Scope::Control)
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(measure, state, update, clear))]
pub(crate) struct Doc;
