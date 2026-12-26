// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Time providers and selecting a target for a sequence container.

use axum::response::Response;
use axum::{Extension, extract::State as CoreState};
use ferrosky_app::CoreHandle;
use ferrosky_proto::{Coordinates, EpochDto, Problem, ProblemCode, Scope, SlewRequest};
use ferrosky_sequencer::editor::{Edit, NodePatch};
use ferrosky_sequencer::registry::SOLAR_TIME_PROVIDERS;
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{EditResult, SequenceApi, document_problem, missing_node};
use crate::extract::{IfMatch, Json};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::{catalog, mount};
use crate::server::RouteTable;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TimeProvider {
    /// Stable provider identifier.
    id: &'static str,
    /// Display name.
    name: &'static str,
    /// IANA time zone name when available.
    time_zone: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TargetRequest {
    /// Deep-sky target container to update.
    node_id: Uuid,
    /// Explicit equatorial coordinates.
    target: Option<Coordinates>,
    /// Source favorite from the active profile.
    favorite_id: Option<Uuid>,
    /// Source object from the loaded celestial catalogue.
    catalog_object_id: Option<String>,
    /// Optional display label, overriding the source label.
    name: Option<String>,
}

/// Time sources for sequence waits, such as local time, sunset or twilight.
#[utoipa::path(get, path = "/sequencer/time-providers", operation_id = "listSequenceTimeProviders", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Available clock providers", body = [TimeProvider])))]
async fn time_providers(CoreState(core): CoreState<CoreHandle>) -> Json<Vec<TimeProvider>> {
    let mut providers = vec![
        TimeProvider {
            id: "local",
            name: "Daemon local time",
            time_zone: core.clock().zone().iana_name().map(str::to_owned),
        },
        TimeProvider {
            id: "utc",
            name: "Coordinated Universal Time",
            time_zone: Some("UTC".into()),
        },
    ];
    providers.extend(SOLAR_TIME_PROVIDERS.map(|(id, name)| TimeProvider {
        id,
        name,
        time_zone: None,
    }));
    Json(providers)
}

/// Set the target (object and coordinates) of a target container in the sequence.
#[utoipa::path(put, path = "/sequencer/target", operation_id = "setSequenceTarget", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(("If-Match" = Option<String>, Header, description = "Expected active definition revision")),
    request_body = TargetRequest,
    responses(
        (status = 200, description = "Edited target and new revision", body = EditResult,
            headers(("ETag" = String, description = "Definition revision"))),
        (status = 404, description = "Node or target source not found", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "Revision changed", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid target", body = Problem, content_type = "application/problem+json")
    ))]
async fn set_target(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
    condition: IfMatch,
    Json(request): Json<TargetRequest>,
) -> ApiResult<Response> {
    let node_id = request.node_id;
    let name = request.name.clone();
    let (target, fallback_name) = resolve_target(core, request).await?;
    mount::build_slew_target(&SlewRequest {
        target: Some(target.clone()),
        alt_az: None,
        guard: None,
    })?;
    let name = name.or(fallback_name);
    if let Some(name) = &name
        && (name.trim().is_empty()
            || name.chars().count() > 200
            || name.chars().any(char::is_control))
    {
        return Err(ApiProblem::validation_one(
            "/name",
            "provide a target name of 1–200 characters without control characters",
        ));
    }

    let tree = api.0.runner.tree();
    let revision = tree.revision().map_err(|error| document_problem(&error))?;
    condition.check(&revision)?;
    let node = tree
        .root
        .find(node_id)
        .ok_or_else(|| missing_node(node_id))?;
    if node.kind != "container.deepSkyObject" {
        return Err(ApiProblem::validation_one(
            "/nodeId",
            "select a deep-sky target container",
        ));
    }
    let mut params = Map::new();
    params.insert("target".into(), json!(target));
    if let Some(name) = name {
        params.insert("name".into(), json!(name));
    }
    let patch = NodePatch {
        params: Some(params),
        ..NodePatch::default()
    };
    api.edit(&IfMatch(Some(revision)), Edit::Patch(node_id, patch))
}

async fn resolve_target(
    core: CoreHandle,
    request: TargetRequest,
) -> ApiResult<(Coordinates, Option<String>)> {
    match (
        request.target,
        request.favorite_id,
        request.catalog_object_id,
    ) {
        (Some(target), None, None) => Ok((target, None)),
        (None, Some(id), None) => {
            let profile = core.profiles().active();
            let favorite = profile
                .settings
                .target_favorites
                .iter()
                .find(|item| item.id == id)
                .ok_or_else(|| {
                    ApiProblem::new(ProblemCode::NotFound, "unknown favorite target")
                        .with_reason("favorite-target-unknown", &[])
                })?;
            Ok((
                coordinates(favorite.ra_deg, favorite.dec_deg),
                Some(favorite.name.clone()),
            ))
        }
        (None, None, Some(id)) => {
            let object = catalog::lookup(core, id).await?;
            let (ra, dec) = object.ra_deg.zip(object.dec_deg).ok_or_else(|| {
                ApiProblem::validation_one(
                    "/catalogObjectId",
                    "catalogue object has no fixed equatorial coordinates",
                )
            })?;
            Ok((coordinates(ra, dec), Some(object.name)))
        }
        _ => Err(ApiProblem::validation_one(
            "",
            "provide exactly one of target, favoriteId, or catalogObjectId",
        )),
    }
}

fn coordinates(ra_deg: f64, dec_deg: f64) -> Coordinates {
    Coordinates {
        ra_deg,
        dec_deg,
        epoch: EpochDto::J2000,
    }
}

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/sequencer/time-providers" => time_providers, Scope::Read);
    route!(table, PUT "/sequencer/target" => set_target, Scope::Control)
}

#[derive(OpenApi)]
#[openapi(paths(time_providers, set_target))]
pub(super) struct Doc;
