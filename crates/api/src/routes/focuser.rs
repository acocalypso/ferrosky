// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Focuser moves, halt and temperature compensation.

use super::devices::not_connected;
use crate::extract::{Json, PreferWait};
use crate::map::devices::focuser_state;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::core::FocuserTarget;
use ferrosky_app::jobs::ResourceId;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::FocuserHandle;
use ferrosky_proto::{
    DeviceStateDto, FocuserCapabilitiesDto, FocuserMoveRequest, FocuserStateDto, FocuserStatusDto,
    Job, Problem, Scope, TemperatureCompensationRequest,
};

fn focuser(core: &CoreHandle) -> ApiResult<FocuserHandle> {
    core.equipment()
        .focuser()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::Focuser))
}

/// Move to an absolute position or by a signed offset.
#[utoipa::path(post, path = "/devices/focuser/move", operation_id = "moveFocuser", tag = "focuser",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = FocuserMoveRequest,
    responses(
        (status = 200, description = "Finished job when waiting (result.position)", body = Job),
        (status = 202, description = "Move accepted", body = Job),
        (status = 409, description = "Focuser disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid move request", body = Problem, content_type = "application/problem+json")
    ))]
async fn move_focuser(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<FocuserMoveRequest>,
) -> ApiResult<Response> {
    let target = move_target(&request)?;
    focuser(&core)?;
    let job = core.focuser_move_job(target)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn move_target(request: &FocuserMoveRequest) -> ApiResult<FocuserTarget> {
    let steps = |number, pointer| {
        i32::try_from(number)
            .map_err(|_| ApiProblem::validation_one(pointer, "outside the supported step range"))
    };
    match (request.position, request.delta) {
        (Some(position), None) if position >= 0 => {
            steps(position, "/position").map(FocuserTarget::Absolute)
        }
        (Some(_), None) => Err(ApiProblem::validation_one(
            "/position",
            "must be nonnegative",
        )),
        (None, Some(delta)) => steps(delta, "/delta").map(FocuserTarget::Relative),
        _ => Err(ApiProblem::validation_one(
            "",
            "provide exactly one of position and delta",
        )),
    }
}

/// Stop the focuser and cancel a move job.
#[utoipa::path(post, path = "/devices/focuser/halt", operation_id = "haltFocuser", tag = "focuser",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated focuser state", body = DeviceStateDto<FocuserCapabilitiesDto, FocuserStatusDto>),
        (status = 409, description = "Focuser is not connected", body = Problem, content_type = "application/problem+json")
    ))]
async fn halt(State(core): State<CoreHandle>) -> ApiResult<Json<FocuserStateDto>> {
    let handle = focuser(&core)?;
    if let Some(id) = core.jobs().holder(&ResourceId("focuser"))
        && core
            .jobs()
            .get(id)
            .is_some_and(|job| job.kind == "focuser.move")
    {
        let _ = core.jobs().cancel(id);
    }
    handle.halt().await?;
    Ok(Json(focuser_state(&core)))
}

/// Enable or disable driver temperature compensation.
#[utoipa::path(put, path = "/devices/focuser/temperature-compensation", operation_id = "setFocuserTemperatureCompensation", tag = "focuser",
    security(("bearer" = ["control"])),
    request_body = TemperatureCompensationRequest,
    responses(
        (status = 200, description = "Updated focuser state", body = DeviceStateDto<FocuserCapabilitiesDto, FocuserStatusDto>),
        (status = 409, description = "Focuser disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Temperature compensation is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn temperature_compensation(
    State(core): State<CoreHandle>,
    Json(request): Json<TemperatureCompensationRequest>,
) -> ApiResult<Json<FocuserStateDto>> {
    focuser(&core)?
        .set_temperature_compensation(request.enabled)
        .await?;
    Ok(Json(focuser_state(&core)))
}

/// Focuser routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table =
        route!(RouteTable::new(), POST "/devices/focuser/move" => move_focuser, Scope::Control);
    let table = route!(table, POST "/devices/focuser/halt" => halt, Scope::Control);
    route!(table, PUT "/devices/focuser/temperature-compensation" => temperature_compensation, Scope::Control)
}

/// OpenAPI operations for focuser routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(move_focuser, halt, temperature_compensation))]
pub struct Doc;
