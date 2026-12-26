// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Stored sequences, templates, targets, exposure-plan presets, the sequence builder and
//! offline NINA conversion.

use axum::Extension;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_nina_import::ReportEntry;
use ferrosky_proto::{Problem, ProblemCode, Scope};
use ferrosky_sequencer::{
    SequenceDoc,
    build::SequenceSpec,
    store::{Collection, Listing, StoreError, StoredEntry},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{SequenceApi, document_problem, expected, tagged};
use crate::extract::{IfMatch, Json, Path};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{BASE_PATH, RouteTable};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct EntryRequest {
    /// Display name of the stored item.
    name: String,
    /// Native sequence definition for documents and templates, target data, or an exposure
    /// plan `{rows}` for plan presets.
    data: Value,
}

/// Build a native sequence from targets, exposure plans and options. The result is not
/// loaded or saved.
#[utoipa::path(post, path = "/sequences/build", operation_id = "buildSequence", tag = "sequences",
    security(("bearer" = ["read"])),
    request_body = SequenceSpec,
    responses(
        (status = 200, description = "Built native sequence", body = SequenceDoc),
        (status = 422, description = "A spec field is out of range", body = Problem, content_type = "application/problem+json")
    ))]
async fn build_sequence(Json(spec): Json<SequenceSpec>) -> ApiResult<Json<SequenceDoc>> {
    ferrosky_sequencer::build::build(&spec)
        .map(Json)
        .map_err(|error| ApiProblem::validation_one(&error.pointer, error.message))
}

#[derive(Serialize, ToSchema)]
struct ImportResponse {
    /// Converted native sequence. Import does not load or save it.
    document: SequenceDoc,
    /// Per-item conversion results, including fields without a native equivalent.
    report: Vec<ReportEntry>,
}

/// Convert a N.I.N.A. sequence file, without loading or saving it.
#[utoipa::path(post, path = "/sequences/import/nina", operation_id = "importNinaSequence", tag = "sequences",
    security(("bearer" = ["control"])),
    request_body(content = Value, description = "NINA sequence file as JSON"),
    responses(
        (status = 200, description = "Converted document and conversion report", body = ImportResponse),
        (status = 422, description = "Invalid or oversized sequence", body = Problem, content_type = "application/problem+json")
    ))]
async fn import_nina(Json(source): Json<Value>) -> ApiResult<Json<ImportResponse>> {
    let result = tokio::task::spawn_blocking(move || ferrosky_nina_import::convert(&source))
        .await
        .map_err(internal)?
        .map_err(|error| ApiProblem::validation_one("", error.to_string()))?;
    let document: SequenceDoc = serde_json::from_value(result.document).map_err(internal)?;
    document
        .validate()
        .map_err(|error| document_problem(&error))?;
    Ok(Json(ImportResponse {
        document,
        report: result.report,
    }))
}

/// The document of a saved sequence or of a template, shipped ones included.
pub(super) async fn load_saved(api: &SequenceApi, id: Uuid) -> ApiResult<SequenceDoc> {
    let store = &api.0.store;
    let entry = match store.get(Collection::Sequences, id).await {
        Err(StoreError::NotFound(_)) => store.get(Collection::Templates, id).await,
        found => found,
    }
    .map_err(store_problem)?;
    serde_json::from_value(entry.data).map_err(internal)
}

pub(super) fn store_problem(error: StoreError) -> ApiProblem {
    match error {
        StoreError::NotFound(_) => ApiProblem::new(ProblemCode::NotFound, error.to_string())
            .with_reason("sequence-store-not-found", &[]),
        StoreError::Conflict { current_revision } => ApiProblem::new(
            ProblemCode::PreconditionFailed,
            "the sequence store entry has changed",
        )
        .with_reason("sequence-store-changed", &[])
        .with("currentEtag", current_revision),
        StoreError::ReadOnly(_) => ApiProblem::new(ProblemCode::InvalidState, error.to_string())
            .with_reason("sequence-store-read-only", &[]),
        StoreError::InvalidName => ApiProblem::validation_one("/name", error.to_string()),
        StoreError::InvalidData(_) | StoreError::Document(_) => {
            ApiProblem::validation_one("/data", error.to_string())
        }
        StoreError::Worker(_) | StoreError::Io(_) | StoreError::Json(_) => internal(error),
    }
}

fn internal(error: impl std::fmt::Display) -> ApiProblem {
    tracing::error!(%error, "sequence library operation failed");
    ApiProblem::new(ProblemCode::Internal, "sequence library operation failed")
}

/// Keep the library usable when one record file is damaged. The operator finds the
/// skipped files in the daemon log.
fn listed(listing: Listing) -> Json<Vec<StoredEntry>> {
    for skipped in &listing.unreadable {
        tracing::warn!(file = %skipped.file, error = %skipped.error, "skipped an unreadable sequence library record");
    }
    Json(listing.entries)
}

fn entry_response(entry: StoredEntry) -> Response {
    let revision = entry.revision.clone();
    tagged(Json(entry), &revision)
}

macro_rules! collection_routes {
    ($list:ident, $get:ident, $create:ident, $replace:ident, $remove:ident,
        $collection:expr, $base:literal, $member:literal,
        $list_summary:literal, $get_summary:literal, $create_summary:literal,
        $replace_summary:literal, $remove_summary:literal) => {
        #[utoipa::path(get, path = $base, tag = "sequences", summary = $list_summary,
            security(("bearer" = ["read"])),
            responses((status = 200, description = "Stored entries in name order", body = [StoredEntry])))]
        async fn $list(Extension(api): Extension<SequenceApi>) -> ApiResult<Json<Vec<StoredEntry>>> {
            api.0.store.list($collection).await.map(listed).map_err(store_problem)
        }

        #[utoipa::path(get, path = $member, tag = "sequences", summary = $get_summary,
            security(("bearer" = ["read"])),
            params(("id" = Uuid, Path, description = "Library entry ID")),
            responses(
                (status = 200, description = "Stored entry", body = StoredEntry,
                    headers(("ETag" = String, description = "Entry revision"))),
                (status = 404, description = "Entry not found", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $get(Extension(api): Extension<SequenceApi>, Path(id): Path<Uuid>) -> ApiResult<Response> {
            api.0.store.get($collection, id).await.map(entry_response).map_err(store_problem)
        }

        #[utoipa::path(post, path = $base, tag = "sequences", summary = $create_summary,
            security(("bearer" = ["control"])),
            request_body = EntryRequest,
            responses(
                (status = 201, description = "Entry created", body = StoredEntry,
                    headers(("ETag" = String, description = "Entry revision"),
                            ("Location" = String, description = "Entry URL"))),
                (status = 422, description = "Invalid entry", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $create(
            Extension(api): Extension<SequenceApi>,
            Json(request): Json<EntryRequest>,
        ) -> ApiResult<Response> {
            let entry = api.0.store.create($collection, request.name, request.data).await
                .map_err(store_problem)?;
            let url = format!("{BASE_PATH}{}/{}", $base, entry.id);
            let mut response = entry_response(entry);
            *response.status_mut() = StatusCode::CREATED;
            if let Ok(value) = HeaderValue::from_str(&url) {
                response.headers_mut().insert(header::LOCATION, value);
            }
            Ok(response)
        }

        #[utoipa::path(put, path = $member, tag = "sequences", summary = $replace_summary,
            security(("bearer" = ["control"])),
            params(
                ("id" = Uuid, Path, description = "Library entry ID"),
                ("If-Match" = Option<String>, Header, description = "Expected entry revision")
            ),
            request_body = EntryRequest,
            responses(
                (status = 200, description = "Replacement entry", body = StoredEntry,
                    headers(("ETag" = String, description = "Entry revision"))),
                (status = 404, description = "Entry not found", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Built-in entry is read-only", body = Problem, content_type = "application/problem+json"),
                (status = 412, description = "Entry revision changed", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $replace(
            Extension(api): Extension<SequenceApi>,
            Path(id): Path<Uuid>,
            condition: IfMatch,
            Json(request): Json<EntryRequest>,
        ) -> ApiResult<Response> {
            api.0.store.replace($collection, id, request.name, request.data, expected(&condition)).await
                .map(entry_response).map_err(store_problem)
        }

        #[utoipa::path(delete, path = $member, tag = "sequences", summary = $remove_summary,
            security(("bearer" = ["control"])),
            params(
                ("id" = Uuid, Path, description = "Library entry ID"),
                ("If-Match" = Option<String>, Header, description = "Expected entry revision")
            ),
            responses(
                (status = 204, description = "Entry deleted"),
                (status = 404, description = "Entry not found", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Built-in entry is read-only", body = Problem, content_type = "application/problem+json"),
                (status = 412, description = "Entry revision changed", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $remove(
            Extension(api): Extension<SequenceApi>,
            Path(id): Path<Uuid>,
            condition: IfMatch,
        ) -> ApiResult<StatusCode> {
            api.0.store.remove($collection, id, expected(&condition)).await.map_err(store_problem)?;
            Ok(StatusCode::NO_CONTENT)
        }
    };
}

collection_routes!(
    list_sequences,
    get_sequence,
    create_sequence,
    replace_sequence,
    delete_sequence,
    Collection::Sequences,
    "/sequences",
    "/sequences/{id}",
    "List the saved sequences.",
    "One saved sequence.",
    "Save a new sequence in the library.",
    "Change a saved sequence.",
    "Delete a saved sequence."
);
collection_routes!(
    list_templates,
    get_template,
    create_template,
    replace_template,
    delete_template,
    Collection::Templates,
    "/sequences/templates",
    "/sequences/templates/{id}",
    "List the sequence templates.",
    "One sequence template.",
    "Save a new sequence template.",
    "Change a sequence template.",
    "Delete a sequence template."
);
collection_routes!(
    list_sequence_plans,
    get_sequence_plan,
    create_sequence_plan,
    replace_sequence_plan,
    delete_sequence_plan,
    Collection::Plans,
    "/sequences/plans",
    "/sequences/plans/{id}",
    "List the saved sequence plans.",
    "One saved sequence plan.",
    "Save a new sequence plan.",
    "Change a saved sequence plan.",
    "Delete a saved sequence plan."
);
collection_routes!(
    list_sequence_targets,
    get_sequence_target,
    create_sequence_target,
    replace_sequence_target,
    delete_sequence_target,
    Collection::Targets,
    "/sequences/targets",
    "/sequences/targets/{id}",
    "List the targets saved in the sequence library.",
    "One target from the sequence library.",
    "Save a new target in the sequence library.",
    "Change a target in the sequence library.",
    "Delete a target from the sequence library."
);

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, POST "/sequences/import/nina" => import_nina, Scope::Control);
    let table = route!(table, POST "/sequences/build" => build_sequence, Scope::Read);
    let table = route!(table, GET "/sequences/plans" => list_sequence_plans, Scope::Read);
    let table = route!(table, POST "/sequences/plans" => create_sequence_plan, Scope::Control);
    let table = route!(table, GET "/sequences/plans/{id}" => get_sequence_plan, Scope::Read);
    let table = route!(table, PUT "/sequences/plans/{id}" => replace_sequence_plan, Scope::Control);
    let table =
        route!(table, DELETE "/sequences/plans/{id}" => delete_sequence_plan, Scope::Control);
    let table = route!(table, GET "/sequences" => list_sequences, Scope::Read);
    let table = route!(table, POST "/sequences" => create_sequence, Scope::Control);
    let table = route!(table, GET "/sequences/{id}" => get_sequence, Scope::Read);
    let table = route!(table, PUT "/sequences/{id}" => replace_sequence, Scope::Control);
    let table = route!(table, DELETE "/sequences/{id}" => delete_sequence, Scope::Control);
    let table = route!(table, GET "/sequences/templates" => list_templates, Scope::Read);
    let table = route!(table, POST "/sequences/templates" => create_template, Scope::Control);
    let table = route!(table, GET "/sequences/templates/{id}" => get_template, Scope::Read);
    let table = route!(table, PUT "/sequences/templates/{id}" => replace_template, Scope::Control);
    let table =
        route!(table, DELETE "/sequences/templates/{id}" => delete_template, Scope::Control);
    let table = route!(table, GET "/sequences/targets" => list_sequence_targets, Scope::Read);
    let table = route!(table, POST "/sequences/targets" => create_sequence_target, Scope::Control);
    let table = route!(table, GET "/sequences/targets/{id}" => get_sequence_target, Scope::Read);
    let table =
        route!(table, PUT "/sequences/targets/{id}" => replace_sequence_target, Scope::Control);
    route!(table, DELETE "/sequences/targets/{id}" => delete_sequence_target, Scope::Control)
}

#[derive(OpenApi)]
#[openapi(paths(
    import_nina,
    build_sequence,
    list_sequence_plans,
    get_sequence_plan,
    create_sequence_plan,
    replace_sequence_plan,
    delete_sequence_plan,
    list_sequences,
    get_sequence,
    create_sequence,
    replace_sequence,
    delete_sequence,
    list_templates,
    get_template,
    create_template,
    replace_template,
    delete_template,
    list_sequence_targets,
    get_sequence_target,
    create_sequence_target,
    replace_sequence_target,
    delete_sequence_target
))]
pub(super) struct Doc;
