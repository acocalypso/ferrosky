// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Apparent ephemerides for the active observing site.

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_astrometry::ephem::{Body, CometElements, catalog, comet_position, position};
use ferrosky_core::{coords::Site, units::Angle};
use ferrosky_proto::solar_system::{
    CometElementsDto, CometEphemerisRequest, CometPositionDto, CometPositionsDto, CometQuery,
    EphemerisQuery, SolarSystemBodiesDto, SolarSystemBodyDto, SolarSystemBodyKind,
};
use ferrosky_proto::{Problem, ProblemCode, Scope, Timestamp};
use serde_json::Value;
use utoipa::OpenApi;

use crate::extract::{Json, Query};
use crate::map::devices::coordinates;
use crate::problem::ApiProblem;
use crate::server::RouteTable;
use crate::{ApiResult, route};

const MAX_ORBITS: usize = 2048;

/// Bundled comets returned when `limit` is omitted (the whole table).
const DEFAULT_COMETS: usize = catalog::OBJECT_COUNT;

/// Solar-system ephemeris routes and their wire schemas.
#[derive(OpenApi)]
#[openapi(
    paths(bodies, catalog_comets, calculate_comets),
    components(schemas(
        SolarSystemBodiesDto,
        SolarSystemBodyDto,
        SolarSystemBodyKind,
        CometEphemerisRequest,
        CometElementsDto,
        CometPositionsDto,
        CometPositionDto
    ))
)]
pub struct Doc;

/// Register solar-system ephemeris routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/solar-system/bodies" => bodies, Scope::Read);
    let table = route!(table, GET "/solar-system/comets" => catalog_comets, Scope::Read);
    route!(table, POST "/solar-system/comets" => calculate_comets, Scope::Read)
}

/// Positions and visibility of comets from the installed catalog.
#[utoipa::path(get, path = "/solar-system/comets", params(CometQuery),
    responses((status = 200, body = CometPositionsDto),
        (status = 400, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn catalog_comets(
    State(core): State<CoreHandle>,
    Query(query): Query<CometQuery>,
) -> ApiResult<Json<CometPositionsDto>> {
    let site = observing_site(&core);
    let at = query.at.unwrap_or_else(|| core.clock().now().into());
    let limit = query
        .limit
        .unwrap_or(DEFAULT_COMETS)
        .clamp(1, DEFAULT_COMETS);
    tokio::task::spawn_blocking(move || {
        let comets = catalog::comet_positions(
            at.0,
            Some(&site),
            query.q.as_deref().unwrap_or_default(),
            query.max_magnitude,
            limit,
        )
        .into_iter()
        .map(|(record, result)| CometPositionDto {
            id: record.id.clone(),
            name: Some(record.name.clone()),
            coordinates: coordinates(&result.equatorial),
            distance_au: result.distance_au,
            heliocentric_distance_au: result.heliocentric_distance_au,
            magnitude: result.magnitude,
        })
        .collect();
        Ok(Json(CometPositionsDto { at, comets }))
    })
    .await
    .map_err(|error| join_error(&error))?
}

pub(super) fn catalog_comet_elements(record: &Value) -> Option<CometElements> {
    let get = |name: &str| record.get(name).and_then(Value::as_f64);
    Some(CometElements {
        perihelion_tt: get("perihelionTt")?,
        q_au: get("qAu")?,
        eccentricity: get("eccentricity")?,
        argument_perihelion: Angle::from_deg(get("argumentPerihelionDeg")?),
        ascending_node: Angle::from_deg(get("ascendingNodeDeg")?),
        inclination: Angle::from_deg(get("inclinationDeg")?),
        absolute_magnitude: get("absoluteMagnitude"),
        slope: get("slope"),
    })
}

fn observing_site(core: &CoreHandle) -> Site {
    let profile = core.profiles().active();
    let site = &profile.settings.site;
    Site {
        latitude: Angle::from_deg(site.latitude_deg),
        longitude: Angle::from_deg(site.longitude_deg),
        elevation_m: site.elevation_m,
    }
}

fn join_error(error: &tokio::task::JoinError) -> ApiProblem {
    tracing::error!(%error, "ephemeris calculation failed");
    ApiProblem::new(ProblemCode::Internal, "internal error")
}

/// Positions and visibility of the Sun, Moon and planets.
#[utoipa::path(get, path = "/solar-system/bodies",
    params(("at" = Option<Timestamp>, Query)),
    responses((status = 200, body = SolarSystemBodiesDto),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn bodies(
    State(core): State<CoreHandle>,
    Query(query): Query<EphemerisQuery>,
) -> ApiResult<Json<SolarSystemBodiesDto>> {
    let at = query.at.unwrap_or_else(|| core.clock().now().into());
    let site = observing_site(&core);
    tokio::task::spawn_blocking(move || {
        let bodies = Body::ALL
            .into_iter()
            .map(|body| body_dto(body, at, &site))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                ApiProblem::validation_one("/at", "outside the supported ephemeris range")
            })?;
        Ok(Json(SolarSystemBodiesDto { at, bodies }))
    })
    .await
    .map_err(|error| join_error(&error))?
}

fn body_dto(body: Body, at: Timestamp, site: &Site) -> Option<SolarSystemBodyDto> {
    use SolarSystemBodyKind::{DwarfPlanet, NaturalSatellite, Planet, Star};
    let (kind, parent) = match body {
        Body::Sun => (Star, None),
        Body::Moon => (NaturalSatellite, Some("Earth")),
        Body::Io | Body::Europa | Body::Ganymede | Body::Callisto => {
            (NaturalSatellite, Some("Jupiter"))
        }
        Body::Pluto => (DwarfPlanet, None),
        _ => (Planet, None),
    };
    let name = body.name();
    let id = if parent == Some("Jupiter") {
        format!("solar-system:jupiter:{}", name.to_ascii_lowercase())
    } else {
        format!("solar-system:{}", name.to_ascii_lowercase())
    };
    let result = position(body, at.0, Some(site))?;
    Some(SolarSystemBodyDto {
        id,
        name: name.to_owned(),
        kind,
        parent_body: parent.map(str::to_owned),
        coordinates: coordinates(&result.equatorial),
        distance_au: result.distance_au,
        magnitude: result.magnitude,
        phase_fraction: result.phase_fraction,
    })
}

/// Compute comet positions from orbital elements that you provide.
#[utoipa::path(post, path = "/solar-system/comets",
    request_body = CometEphemerisRequest,
    responses((status = 200, body = CometPositionsDto),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn calculate_comets(
    State(core): State<CoreHandle>,
    Json(request): Json<CometEphemerisRequest>,
) -> ApiResult<Json<CometPositionsDto>> {
    if request.orbits.len() > MAX_ORBITS {
        return Err(ApiProblem::validation_one(
            "/orbits",
            format!("at most {MAX_ORBITS} orbits per request"),
        ));
    }
    let at = request.at.unwrap_or_else(|| core.clock().now().into());
    let site = observing_site(&core);
    tokio::task::spawn_blocking(move || {
        let comets = request
            .orbits
            .into_iter()
            .enumerate()
            .map(|(index, orbit)| {
                comet_dto(orbit, at, &site).ok_or_else(|| {
                    ApiProblem::validation_one(
                        &format!("/orbits/{index}"),
                        "invalid or unpropagatable comet elements",
                    )
                })
            })
            .collect::<ApiResult<Vec<_>>>()?;
        Ok(Json(CometPositionsDto { at, comets }))
    })
    .await
    .map_err(|error| join_error(&error))?
}

fn comet_dto(orbit: CometElementsDto, at: Timestamp, site: &Site) -> Option<CometPositionDto> {
    if orbit.id.trim().is_empty() {
        return None;
    }
    let elements = CometElements {
        perihelion_tt: orbit.perihelion_tt,
        q_au: orbit.q_au,
        eccentricity: orbit.eccentricity,
        argument_perihelion: Angle::from_deg(orbit.argument_perihelion_deg),
        ascending_node: Angle::from_deg(orbit.ascending_node_deg),
        inclination: Angle::from_deg(orbit.inclination_deg),
        absolute_magnitude: orbit.absolute_magnitude,
        slope: orbit.slope,
    };
    render_comet(orbit.id, None, &elements, at, site)
}

fn render_comet(
    id: String,
    name: Option<String>,
    elements: &CometElements,
    at: Timestamp,
    site: &Site,
) -> Option<CometPositionDto> {
    let result = comet_position(elements, at.0, Some(site))?;
    Some(CometPositionDto {
        id,
        name,
        coordinates: coordinates(&result.equatorial),
        distance_au: result.distance_au,
        heliocentric_distance_au: result.heliocentric_distance_au,
        magnitude: result.magnitude,
    })
}
