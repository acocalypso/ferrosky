// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI driver catalogue, server lifecycle, and cached device properties.

use std::time::Duration;

use axum::extract::State;
use ferrosky_app::{CoreHandle, core::IndiServerAction, jobs::JobOutcome};
use ferrosky_proto::{
    IndiDriverDto, IndiMemberDto, IndiScalarDto, IndiServerConfigDto, IndiServerDto,
    IndiServerMode, IndiVectorDto, Page, Problem, ProblemCode, Scope,
};

use crate::extract::{Json, Query};
use crate::map::failed_problem;
use crate::problem::{ApiProblem, ApiResult};
use crate::server::RouteTable;

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct IndiPropertyQuery {
    /// Restrict the snapshot to this exact INDI device identifier.
    device: Option<String>,
}

/// Register INDI catalogue, lifecycle and property routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table =
        crate::route!(RouteTable::new(), GET "/indi/properties" => list_properties, Scope::Read);
    let table = crate::route!(table, GET "/indi/drivers" => list_drivers, Scope::Read);
    let table = crate::route!(table, GET "/indi/server" => get_server, Scope::Read);
    let table = crate::route!(table, PUT "/indi/server" => put_server, Scope::Admin);
    let table = crate::route!(table, POST "/indi/server/start" => start_server, Scope::Control);
    let table = crate::route!(table, POST "/indi/server/stop" => stop_server, Scope::Control);
    crate::route!(table, POST "/indi/server/restart" => restart_server, Scope::Control)
}

/// OpenAPI contract for INDI operations.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_properties,
        list_drivers,
        get_server,
        put_server,
        start_server,
        stop_server,
        restart_server
    ),
    components(schemas(
        IndiVectorDto,
        IndiMemberDto,
        IndiScalarDto,
        IndiDriverDto,
        IndiServerConfigDto,
        IndiServerMode,
        IndiServerDto
    ))
)]
pub struct Doc;

/// Properties of INDI devices and their current values.
#[utoipa::path(get, path = "/indi/properties", operation_id = "listIndiProperties", tag = "devices",
    security(("bearer" = ["read"])), params(IndiPropertyQuery),
    responses(
        (status = 200, description = "Cached INDI vectors and member metadata", body = Page<IndiVectorDto>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient scope", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_properties(
    State(core): State<CoreHandle>,
    Query(query): Query<IndiPropertyQuery>,
) -> ApiResult<Json<Page<IndiVectorDto>>> {
    Ok(Json(Page::all(
        core.indi_properties(query.device.as_deref()).await?,
    )))
}

/// List the INDI drivers that can be selected.
#[utoipa::path(get, path = "/indi/drivers", operation_id = "listIndiDrivers", tag = "devices",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Local INDI driver entries grouped by family and manufacturer", body = Page<IndiDriverDto>),
        (status = 500, description = "Catalogue could not be read", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_drivers(State(core): State<CoreHandle>) -> ApiResult<Json<Page<IndiDriverDto>>> {
    Ok(Json(Page::all(core.indi_drivers().await?)))
}

/// INDI server settings and connection status.
#[utoipa::path(get, path = "/indi/server", operation_id = "getIndiServer", tag = "devices",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Saved and active INDI endpoints", body = IndiServerDto))
)]
async fn get_server(State(core): State<CoreHandle>) -> Json<IndiServerDto> {
    Json(core.indi_server().await)
}

/// Save the INDI server address and driver selection in the active profile.
#[utoipa::path(put, path = "/indi/server", operation_id = "configureIndiServer", tag = "devices",
    security(("bearer" = ["admin"])), request_body = IndiServerConfigDto,
    responses(
        (status = 200, description = "Server preferences saved in the active profile", body = IndiServerDto),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn put_server(
    State(core): State<CoreHandle>,
    Json(settings): Json<IndiServerConfigDto>,
) -> ApiResult<Json<IndiServerDto>> {
    core.configure_indi_server(settings)
        .await
        .map(Json)
        .map_err(|error| crate::map::profile::problem(&error))
}

/// Open the INDI server connection with the saved settings.
#[utoipa::path(post, path = "/indi/server/start", operation_id = "startIndiServer", tag = "devices",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Control session opened", body = IndiServerDto),
        (status = 400, description = "Invalid or missing configuration", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Equipment busy or server unavailable", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Managed mode unavailable on this platform", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Managed server startup failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Server transition is still running", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start_server(State(core): State<CoreHandle>) -> ApiResult<Json<IndiServerDto>> {
    transition(&core, IndiServerAction::Start).await
}

/// Stop the INDI server connection and disconnect the INDI devices.
#[utoipa::path(post, path = "/indi/server/stop", operation_id = "stopIndiServer", tag = "devices",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Session closed", body = IndiServerDto),
        (status = 409, description = "Equipment busy or session lost", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Server transition timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn stop_server(State(core): State<CoreHandle>) -> ApiResult<Json<IndiServerDto>> {
    transition(&core, IndiServerAction::Stop).await
}

/// Restart the INDI server connection to apply saved settings.
#[utoipa::path(post, path = "/indi/server/restart", operation_id = "restartIndiServer", tag = "devices",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Control session re-opened using saved settings", body = IndiServerDto),
        (status = 400, description = "Invalid or missing configuration", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Equipment busy or server unavailable", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Managed mode unavailable on this platform", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Managed server startup failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Server transition timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn restart_server(State(core): State<CoreHandle>) -> ApiResult<Json<IndiServerDto>> {
    transition(&core, IndiServerAction::Restart).await
}

async fn transition(core: &CoreHandle, action: IndiServerAction) -> ApiResult<Json<IndiServerDto>> {
    let job = core.indi_server_job(action)?;
    let done = core.jobs().wait(job.id, Duration::from_secs(60)).await;
    match done.and_then(|job| job.outcome) {
        Some(JobOutcome::Succeeded(_)) => Ok(Json(core.indi_server().await)),
        Some(JobOutcome::Failed {
            kind,
            message,
            extra,
        }) => Err(ApiProblem(failed_problem(kind, &message, &extra))),
        Some(JobOutcome::Cancelled) => Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "INDI operation cancelled",
        )
        .with_reason("indi-operation-cancelled", &[])),
        None => Err(
            ApiProblem::new(ProblemCode::Timeout, "INDI operation is still running")
                .with_reason("indi-operation-running", &[])
                .with("jobId", job.id),
        ),
    }
}
