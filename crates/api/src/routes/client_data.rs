// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-instance application data, partitioned by client identifier.

use axum::{extract::State, http::StatusCode, response::Response};
use ferrosky_app::{CoreHandle, client_data::ClientDataError};
use ferrosky_proto::{AnyJson, Problem, ProblemCode, Scope};
use serde_json::Value;
use utoipa::OpenApi;

use crate::extract::{IfMatch, Json, Path};
use crate::server::{RouteTable, with_etag};
use crate::{ApiProblem, ApiResult, route};

/// Application data operations.
#[derive(OpenApi)]
#[openapi(paths(get_client_data, put_client_data, delete_client_data))]
pub struct Doc;

/// Register the client data routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/client-data/{clientId}/{key}" => get_client_data, Scope::Read);
    let table =
        route!(table, PUT "/client-data/{clientId}/{key}" => put_client_data, Scope::Control);
    route!(table, DELETE "/client-data/{clientId}/{key}" => delete_client_data, Scope::Control)
}

fn problem(err: &ClientDataError) -> ApiProblem {
    match err {
        ClientDataError::InvalidClientId | ClientDataError::InvalidKey => {
            ApiProblem::new(ProblemCode::InvalidArgument, err.to_string())
                .with_reason("client-data-key-invalid", &[])
        }
        ClientDataError::NotFound => ApiProblem::new(ProblemCode::NotFound, err.to_string())
            .with_reason("client-data-not-found", &[]),
        ClientDataError::PreconditionFailed { current } => {
            ApiProblem::new(ProblemCode::PreconditionFailed, err.to_string())
                .with_reason("etag-mismatch", &[])
                .with("currentEtag", current.map(|tag| format!("\"{tag}\"")))
        }
        ClientDataError::ValueTooLarge | ClientDataError::ClientQuota => {
            ApiProblem::validation_one("", err.to_string())
        }
        ClientDataError::Io(_)
        | ClientDataError::Json(_)
        | ClientDataError::Worker(_)
        | ClientDataError::InvalidFileSize => {
            tracing::error!(error = %err, "client data store failed");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        }
    }
}

/// Read a setting that a client app stored on the server.
#[utoipa::path(get, path = "/client-data/{clientId}/{key}",
    params(("clientId" = String, Path), ("key" = String, Path)),
    responses((status = 200, body = AnyJson, headers(("ETag" = String))),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_client_data(
    State(core): State<CoreHandle>,
    Path((client, key)): Path<(String, String)>,
) -> ApiResult<Response> {
    let entry = core
        .client_data()
        .get(&client, &key)
        .await
        .map_err(|err| problem(&err))?;
    Ok(with_etag(&entry.etag.to_string(), &entry.value))
}

/// Store a client app setting or UI state on the server.
#[utoipa::path(put, path = "/client-data/{clientId}/{key}", request_body = AnyJson,
    params(("clientId" = String, Path), ("key" = String, Path), ("If-Match" = Option<String>, Header)),
    responses((status = 200, body = AnyJson, headers(("ETag" = String))),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 412, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn put_client_data(
    State(core): State<CoreHandle>,
    Path((client, key)): Path<(String, String)>,
    IfMatch(tag): IfMatch,
    Json(value): Json<Value>,
) -> ApiResult<Response> {
    let entry = core
        .client_data()
        .put(&client, &key, value, tag)
        .await
        .map_err(|err| problem(&err))?;
    Ok(with_etag(&entry.etag.to_string(), &entry.value))
}

/// Delete a setting that a client app stored on the server.
#[utoipa::path(delete, path = "/client-data/{clientId}/{key}",
    params(("clientId" = String, Path), ("key" = String, Path), ("If-Match" = Option<String>, Header)),
    responses((status = 204),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 412, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn delete_client_data(
    State(core): State<CoreHandle>,
    Path((client, key)): Path<(String, String)>,
    IfMatch(tag): IfMatch,
) -> ApiResult<StatusCode> {
    core.client_data()
        .delete(&client, &key, tag)
        .await
        .map_err(|err| problem(&err))?;
    Ok(StatusCode::NO_CONTENT)
}
