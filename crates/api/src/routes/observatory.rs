// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observatory-wide operations (`/observatory/open`, `/observatory/stop`, `/observatory/secure`,
//! API.md section 20).
//!
//! Stop and secure start a job that claims every device resource and cancels what holds one, so a request
//! that arrives meanwhile for a device gets `409` with `blockingJobId`.

use axum::extract::State;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::core::{OpenOptions, SecureOptions};
use ferrosky_proto::{
    Job, ObservatoryResult, ObservatoryStep, ObservatoryStepStatus, OpenObservatoryRequest,
    Problem, Scope, SecureObservatoryRequest,
};
use utoipa::OpenApi;

use crate::extract::{OptJson, PreferWait};
use crate::server::{RouteTable, job_response};
use crate::{ApiResult, route};

/// Observatory safety operations.
#[derive(OpenApi)]
#[openapi(
    paths(open, stop_all, secure),
    components(schemas(
        OpenObservatoryRequest,
        SecureObservatoryRequest,
        ObservatoryResult,
        ObservatoryStep,
        ObservatoryStepStatus
    ))
)]
pub struct Doc;

/// Register the observatory safety routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/observatory/open" => open, Scope::Control);
    let table = route!(table, POST "/observatory/stop" => stop_all, Scope::Control);
    route!(table, POST "/observatory/secure" => secure, Scope::Control)
}

/// Open the observatory for a night: check the safety monitor, open the dome, unpark the mount, start
/// tracking, let the dome follow, open the flat cover and optionally cool the camera.
///
/// The counterpart to securing. The job ends at the first step that fails, and it does not take a
/// device from a running job. Devices that are not connected are skipped.
#[utoipa::path(post, path = "/observatory/open", operation_id = "openObservatory", tag = "observatory",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = Option<OpenObservatoryRequest>,
    responses(
        (status = 202, description = "Open job accepted; its result is an ObservatoryResult", body = Job),
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 409, description = "A sequence runs, the mount, dome or flat panel is busy, or the daemon is shutting down", body = Problem, content_type = "application/problem+json")
    ))]
async fn open(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    OptJson(request): OptJson<OpenObservatoryRequest>,
) -> ApiResult<Response> {
    let request = request.unwrap_or_default();
    let job = core.open_job(OpenOptions {
        follow_dome: request.follow_dome.unwrap_or(true),
        cool_camera: request.cool_camera.unwrap_or(false),
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// Emergency stop: the sequence, every job, the exposures and all motion.
#[utoipa::path(post, path = "/observatory/stop", operation_id = "stopObservatory", tag = "observatory",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 202, description = "Stop job accepted; its result is an ObservatoryResult", body = Job),
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 409, description = "The daemon is shutting down", body = Problem, content_type = "application/problem+json")
    ))]
async fn stop_all(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = core.stop_all_job()?;
    Ok(job_response(&core, job, wait).await)
}

/// Secure the observatory: stop everything, stop guiding, park the mount, close and park the
/// dome, close the flat cover and optionally warm the camera.
#[utoipa::path(post, path = "/observatory/secure", operation_id = "secureObservatory", tag = "observatory",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = Option<SecureObservatoryRequest>,
    responses(
        (status = 202, description = "Secure job accepted, or the one that is already running; its result is an ObservatoryResult", body = Job),
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 409, description = "The daemon is shutting down", body = Problem, content_type = "application/problem+json")
    ))]
async fn secure(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    OptJson(request): OptJson<SecureObservatoryRequest>,
) -> ApiResult<Response> {
    let options = SecureOptions {
        warm_camera: request.and_then(|r| r.warm_camera).unwrap_or(false),
    };
    let job = core.secure_job(options)?;
    Ok(job_response(&core, job, wait).await)
}
