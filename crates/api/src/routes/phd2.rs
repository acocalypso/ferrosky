// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PHD2 connection, equipment, and JSON-RPC access.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_proto::{
    Job, Phd2AlgoParamSetRequest, Phd2AlgoParamsDto, Phd2Axis, Phd2CalibrationDataDto,
    Phd2CalibrationQuery, Phd2CalibrationTarget, Phd2ConnectRequest, Phd2ConnectionDto,
    Phd2EquipmentDto, Phd2EquipmentRequest, Phd2ProfileSelectRequest, Phd2ProfilesDto,
    Phd2RpcRequest, Phd2RpcResponse, Phd2StarImageDto, Phd2StarImageQuery, Problem, Scope,
};

use super::guider::{job_value, star_image_size};
use crate::extract::{Json, Path, PreferWait, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};

/// Register the PHD2 routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/phd2/connection" => get_connection, Scope::Read);
    let table = route!(table, POST "/phd2/connection" => connect, Scope::Admin);
    let table = route!(table, DELETE "/phd2/connection" => disconnect, Scope::Admin);
    let table = route!(table, GET "/phd2/profiles" => get_profiles, Scope::Read);
    let table = route!(table, PUT "/phd2/profiles/selected" => set_profile, Scope::Control);
    let table = route!(table, GET "/phd2/equipment" => get_equipment, Scope::Read);
    let table = route!(table, PUT "/phd2/equipment" => set_equipment, Scope::Control);
    let table = route!(table, GET "/phd2/algo-params/{axis}" => get_algo_params, Scope::Read);
    let table = route!(table, PUT "/phd2/algo-params/{axis}" => set_algo_param, Scope::Control);
    let table = route!(table, GET "/phd2/calibration" => get_calibration, Scope::Read);
    let table = route!(table, GET "/phd2/star-image" => get_star_image, Scope::Read);
    route!(table, POST "/phd2/rpc" => call_rpc, Scope::Admin)
}

/// OpenAPI operations for the PHD2 routes.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        get_connection,
        connect,
        disconnect,
        get_profiles,
        set_profile,
        get_equipment,
        set_equipment,
        get_algo_params,
        set_algo_param,
        get_calibration,
        get_star_image,
        call_rpc
    ),
    components(schemas(Phd2CalibrationTarget))
)]
pub struct Doc;

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct Phd2DisconnectQuery {
    /// Also stop a PHD2 process launched by this daemon.
    shutdown: Option<bool>,
}

/// PHD2 connection status.
#[utoipa::path(get, path = "/phd2/connection", operation_id = "getPhd2Connection", tag = "phd2",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "PHD2 connection state", body = Phd2ConnectionDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_connection(State(core): State<CoreHandle>) -> ApiResult<Json<Phd2ConnectionDto>> {
    Ok(Json(core.guider().phd2_connection()?))
}

/// Connect to PHD2 for guiding, at a given host and port.
#[utoipa::path(post, path = "/phd2/connection", operation_id = "connectPhd2", tag = "phd2",
    security(("bearer" = ["admin"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = Phd2ConnectRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "PHD2 connection job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn connect(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<Phd2ConnectRequest>,
) -> ApiResult<Response> {
    if request
        .host
        .as_deref()
        .is_some_and(|host| host.trim().is_empty())
    {
        return Err(ApiProblem::validation_one("/host", "must not be empty"));
    }
    if request.port == Some(0) {
        return Err(ApiProblem::validation_one(
            "/port",
            "must be greater than zero",
        ));
    }
    if request
        .instance
        .is_some_and(|instance| !(1..=32).contains(&instance))
    {
        return Err(ApiProblem::validation_one("/instance", "must be in 1..=32"));
    }
    let job = core.guider_job("phd2.connect", move |guider, ct| async move {
        job_value(guider.phd2_connect(request, ct).await?)
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// Disconnect from PHD2, optionally shutting down a PHD2 that the daemon started.
#[utoipa::path(delete, path = "/phd2/connection", operation_id = "disconnectPhd2", tag = "phd2",
    security(("bearer" = ["admin"])),
    params(Phd2DisconnectQuery),
    responses(
        (status = 204, description = "PHD2 disconnected"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn disconnect(
    State(core): State<CoreHandle>,
    Query(query): Query<Phd2DisconnectQuery>,
) -> ApiResult<StatusCode> {
    core.guider()
        .phd2_disconnect(query.shutdown.unwrap_or_default())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List the PHD2 equipment profiles.
#[utoipa::path(get, path = "/phd2/profiles", operation_id = "getPhd2Profiles", tag = "phd2",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "PHD2 profiles", body = Phd2ProfilesDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_profiles(State(core): State<CoreHandle>) -> ApiResult<Json<Phd2ProfilesDto>> {
    Ok(Json(core.guider().phd2_profiles().await?))
}

/// Select the PHD2 equipment profile by id or name.
#[utoipa::path(put, path = "/phd2/profiles/selected", operation_id = "selectPhd2Profile", tag = "phd2",
    security(("bearer" = ["control"])),
    request_body = Phd2ProfileSelectRequest,
    responses(
        (status = 200, description = "Selected PHD2 profile and available profiles", body = Phd2ProfilesDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_profile(
    State(core): State<CoreHandle>,
    Json(request): Json<Phd2ProfileSelectRequest>,
) -> ApiResult<Json<Phd2ProfilesDto>> {
    match (request.id, request.name.as_deref()) {
        (Some(_), None) => {}
        (None, Some(name)) if !name.trim().is_empty() => {}
        _ => {
            return Err(ApiProblem::validation_one(
                "",
                "provide exactly one of id or a non-empty name",
            ));
        }
    }
    Ok(Json(core.guider().phd2_select_profile(request).await?))
}

/// Equipment that PHD2 currently uses.
#[utoipa::path(get, path = "/phd2/equipment", operation_id = "getPhd2Equipment", tag = "phd2",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "PHD2 equipment", body = Phd2EquipmentDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_equipment(State(core): State<CoreHandle>) -> ApiResult<Json<Phd2EquipmentDto>> {
    Ok(Json(core.guider().phd2_equipment().await?))
}

/// Connect or disconnect the equipment in PHD2.
#[utoipa::path(put, path = "/phd2/equipment", operation_id = "setPhd2Equipment", tag = "phd2",
    security(("bearer" = ["control"])),
    request_body = Phd2EquipmentRequest,
    responses(
        (status = 200, description = "Updated PHD2 equipment", body = Phd2EquipmentDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_equipment(
    State(core): State<CoreHandle>,
    Json(request): Json<Phd2EquipmentRequest>,
) -> ApiResult<Json<Phd2EquipmentDto>> {
    Ok(Json(
        core.guider()
            .phd2_set_equipment_connected(request.connected)
            .await?,
    ))
}

/// PHD2 guiding algorithm parameters of one mount axis.
#[utoipa::path(get, path = "/phd2/algo-params/{axis}", operation_id = "getPhd2AlgoParams", tag = "phd2",
    security(("bearer" = ["read"])),
    params(("axis" = Phd2Axis, Path, description = "Guide axis")),
    responses(
        (status = 200, description = "Algorithm parameters for the requested axis", body = Phd2AlgoParamsDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_algo_params(
    State(core): State<CoreHandle>,
    Path(axis): Path<Phd2Axis>,
) -> ApiResult<Json<Phd2AlgoParamsDto>> {
    Ok(Json(core.guider().phd2_algo_params(axis).await?))
}

/// Change a PHD2 guiding algorithm parameter.
#[utoipa::path(put, path = "/phd2/algo-params/{axis}", operation_id = "setPhd2AlgoParam", tag = "phd2",
    security(("bearer" = ["control"])),
    params(("axis" = Phd2Axis, Path, description = "Guide axis")),
    request_body = Phd2AlgoParamSetRequest,
    responses(
        (status = 200, description = "Updated algorithm parameters", body = Phd2AlgoParamsDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_algo_param(
    State(core): State<CoreHandle>,
    Path(axis): Path<Phd2Axis>,
    Json(request): Json<Phd2AlgoParamSetRequest>,
) -> ApiResult<Json<Phd2AlgoParamsDto>> {
    if request.name.trim().is_empty() {
        return Err(ApiProblem::validation_one("/name", "must not be empty"));
    }
    Ok(Json(
        core.guider()
            .phd2_set_algo_param(axis, request.name, request.value)
            .await?,
    ))
}

/// Calibration data from PHD2.
#[utoipa::path(get, path = "/phd2/calibration", operation_id = "getPhd2Calibration", tag = "phd2",
    security(("bearer" = ["read"])),
    params(Phd2CalibrationQuery),
    responses(
        (status = 200, description = "PHD2 calibration data", body = Phd2CalibrationDataDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_calibration(
    State(core): State<CoreHandle>,
    Query(query): Query<Phd2CalibrationQuery>,
) -> ApiResult<Json<Phd2CalibrationDataDto>> {
    Ok(Json(
        core.guider()
            .phd2_calibration(query.which.unwrap_or_default())
            .await?,
    ))
}

/// Image of the PHD2 guide star.
#[utoipa::path(get, path = "/phd2/star-image", operation_id = "getPhd2StarImage", tag = "phd2",
    security(("bearer" = ["read"])),
    params(Phd2StarImageQuery),
    responses(
        (status = 200, description = "PHD2 star image with base64 pixels", body = Phd2StarImageDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_star_image(
    State(core): State<CoreHandle>,
    Query(query): Query<Phd2StarImageQuery>,
) -> ApiResult<Json<Phd2StarImageDto>> {
    let size = star_image_size(query.size)?;
    Ok(Json(core.guider().phd2_star_image(size).await?))
}

/// Send a raw JSON-RPC call to PHD2, for functions without their own route.
#[utoipa::path(post, path = "/phd2/rpc", operation_id = "callPhd2Rpc", tag = "phd2",
    security(("bearer" = ["admin"])),
    request_body = Phd2RpcRequest,
    responses(
        (status = 200, description = "PHD2 JSON-RPC response", body = Phd2RpcResponse),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn call_rpc(
    State(core): State<CoreHandle>,
    Json(request): Json<Phd2RpcRequest>,
) -> ApiResult<Json<Phd2RpcResponse>> {
    if request.method.trim().is_empty() {
        return Err(ApiProblem::validation_one("/method", "must not be empty"));
    }
    if request
        .params
        .as_ref()
        .is_some_and(|params| !params.0.is_null() && !params.0.is_array() && !params.0.is_object())
    {
        return Err(ApiProblem::validation_one(
            "/params",
            "must be an array, object or null",
        ));
    }
    Ok(Json(core.guider().phd2_rpc(request).await?))
}
