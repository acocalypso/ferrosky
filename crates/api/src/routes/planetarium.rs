// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium clients (`/planetarium/target`, `/planetarium/site`, API.md section 19).

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_app::planetarium::PlanetariumFailure;
use ferrosky_proto::{
    PlanetariumQuery, PlanetariumSiteDto, PlanetariumSource, PlanetariumTargetDto, Problem,
    ProblemCode, Scope,
};
use utoipa::OpenApi;

use crate::extract::{Json, Query};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Planetarium operations.
#[derive(OpenApi)]
#[openapi(
    paths(get_target, get_site),
    components(schemas(PlanetariumSource, PlanetariumTargetDto, PlanetariumSiteDto))
)]
pub struct Doc;

/// Register the planetarium routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = route!(RouteTable::new(), GET "/planetarium/target" => get_target, Scope::Read);
    route!(t, GET "/planetarium/site" => get_site, Scope::Read)
}

fn problem(error: &PlanetariumFailure) -> ApiProblem {
    let owned = error.reason_args();
    let args: Vec<(&str, String)> = owned
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    let message = error.to_string();
    match error {
        PlanetariumFailure::NotConfigured => ApiProblem::new(ProblemCode::InvalidState, message)
            .with_reason("planetarium-not-configured", &args),
        PlanetariumFailure::NoSelection => ApiProblem::new(ProblemCode::InvalidState, message)
            .with_reason("planetarium-no-selection", &args),
        PlanetariumFailure::Unreachable { .. } => {
            ApiProblem::new(ProblemCode::DriverError, message)
                .with_reason("planetarium-unreachable", &args)
        }
        PlanetariumFailure::BadAnswer(_) => ApiProblem::new(ProblemCode::DriverError, message)
            .with_reason("planetarium-bad-answer", &args),
        PlanetariumFailure::Timeout { .. } => {
            ApiProblem::new(ProblemCode::Timeout, message).with_reason("planetarium-timeout", &args)
        }
        PlanetariumFailure::Catalog(_) => ApiProblem::new(ProblemCode::Internal, message)
            .with_reason("planetarium-catalog-failed", &args),
    }
}

/// Read the selected object from a planetarium program such as Stellarium.
#[utoipa::path(get, path = "/planetarium/target", operation_id = "getPlanetariumTarget", tag = "planetarium",
    security(("bearer" = ["read"])),
    params(PlanetariumQuery),
    responses(
        (status = 200, description = "The selected object (or the chart centre) of the planetarium in J2000, its rotation where the program has one, and the catalogue object within 1 arcminute", body = PlanetariumTargetDto),
        (status = 409, description = "`planetarium-not-configured` (no `source` and no preferred program) or `planetarium-no-selection`", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "`planetarium-unreachable` or `planetarium-bad-answer`", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "`planetarium-timeout` (5 s)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_target(
    State(core): State<CoreHandle>,
    Query(query): Query<PlanetariumQuery>,
) -> ApiResult<Json<PlanetariumTargetDto>> {
    core.planetarium_target(query.source)
        .await
        .map(Json)
        .map_err(|error| problem(&error))
}

/// Read the observing site location from a planetarium program such as Stellarium.
#[utoipa::path(get, path = "/planetarium/site", operation_id = "getPlanetariumSite", tag = "planetarium",
    security(("bearer" = ["read"])),
    params(PlanetariumQuery),
    responses(
        (status = 200, description = "The observing site configured in the planetarium", body = PlanetariumSiteDto),
        (status = 409, description = "`planetarium-not-configured`", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "`planetarium-unreachable` or `planetarium-bad-answer`", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "`planetarium-timeout` (5 s)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_site(
    State(core): State<CoreHandle>,
    Query(query): Query<PlanetariumQuery>,
) -> ApiResult<Json<PlanetariumSiteDto>> {
    core.planetarium_site(query.source)
        .await
        .map(Json)
        .map_err(|error| problem(&error))
}
