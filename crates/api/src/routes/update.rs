// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! New versions of Ferrosky.

use axum::extract::State;
use axum::http::StatusCode;
use ferrosky_app::CoreHandle;
use ferrosky_app::updates::{Channel, UpdateError};
use ferrosky_proto::update::{
    UpdateChannel, UpdateInstallRequest, UpdateSettingsRequest, UpdateStateDto,
};
use ferrosky_proto::{Job, Problem, ProblemCode, Scope};
use utoipa::OpenApi;

use crate::extract::Json;
use crate::map::job_dto;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Update operations.
#[derive(OpenApi)]
#[openapi(paths(update_state, set_update_settings, check_update, install_update))]
pub struct Doc;

/// Register the routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/system/update" => update_state, Scope::Read);
    let table = route!(table, PUT "/system/update" => set_update_settings, Scope::Admin);
    let table = route!(table, POST "/system/update/check" => check_update, Scope::Control);
    route!(table, POST "/system/update/install" => install_update, Scope::Admin)
}

fn problem(error: &UpdateError) -> ApiProblem {
    let code = match error {
        UpdateError::NoSource | UpdateError::NoPackage | UpdateError::NotSupported => {
            ProblemCode::NotSupported
        }
        UpdateError::Busy(_) | UpdateError::NotOffered(_) => ProblemCode::InvalidState,
        UpdateError::Unreachable(_)
        | UpdateError::Missing(_)
        | UpdateError::Refused(_)
        | UpdateError::Changed(_) => ProblemCode::Unavailable,
        _ => ProblemCode::Internal,
    };
    ApiProblem::new(code, error.to_string()).with_reason(error.reason(), &[])
}

async fn state(core: CoreHandle) -> ApiResult<Json<UpdateStateDto>> {
    tokio::task::spawn_blocking(move || Json(core.updates().describe()))
        .await
        .map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))
}

/// The installed version, a newer one with its changes, and how the last update ended.
#[utoipa::path(get, path = "/system/update", responses((status = 200, body = UpdateStateDto)),
    security(("bearer" = ["read"]))
)]
async fn update_state(State(core): State<CoreHandle>) -> ApiResult<Json<UpdateStateDto>> {
    state(core).await
}

/// Switch the daily look for a new version and choose which releases are offered. A look only reads a file of the release page and
/// sends nothing about the computer or the equipment.
#[utoipa::path(put, path = "/system/update", request_body = UpdateSettingsRequest,
    responses((status = 200, body = UpdateStateDto)),
    security(("bearer" = ["admin"]))
)]
async fn set_update_settings(
    State(core): State<CoreHandle>,
    Json(request): Json<UpdateSettingsRequest>,
) -> ApiResult<Json<UpdateStateDto>> {
    core.updates()
        .set_daily(request.daily)
        .await
        .map_err(|error| problem(&error.into()))?;
    let channel = match request.channel {
        Some(UpdateChannel::Stable) => Some(Channel::Stable),
        Some(UpdateChannel::Beta) => Some(Channel::Beta),
        Some(UpdateChannel::Unknown) | None => None,
    };
    if let Some(channel) = channel
        && core
            .updates()
            .set_channel(channel)
            .await
            .map_err(|error| problem(&error.into()))?
    {
        // The choice is made even without internet; `checkError` tells how the look went.
        let _ = core.updates().check().await;
    }
    state(core).await
}

/// Look for a new version now.
#[utoipa::path(post, path = "/system/update/check",
    responses((status = 200, body = UpdateStateDto),
        (status = 501, body = Problem, content_type = "application/problem+json"),
        (status = 503, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn check_update(State(core): State<CoreHandle>) -> ApiResult<Json<UpdateStateDto>> {
    core.updates()
        .check()
        .await
        .map_err(|error| problem(&error))?;
    state(core).await
}

/// Download, check and install the version that the user has confirmed. Refused while the
/// equipment is working. The daemon restarts on the way and the job ends with it; afterwards
/// `last` of `GET /system/update` says how it went. If the new version does not start, the
/// previous one comes back with its settings.
#[utoipa::path(post, path = "/system/update/install", request_body = UpdateInstallRequest,
    responses((status = 202, body = Job),
        (status = 409, body = Problem, content_type = "application/problem+json"),
        (status = 501, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn install_update(
    State(core): State<CoreHandle>,
    Json(request): Json<UpdateInstallRequest>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let job = core
        .install_update(&request.version)
        .await
        .map_err(|error| problem(&error))?;
    Ok((StatusCode::ACCEPTED, Json(job_dto(&job))))
}
