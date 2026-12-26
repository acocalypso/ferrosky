// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue browsing, visibility and profile-scoped saved targets.

use std::time::Duration;

use axum::{extract::State, http::StatusCode};
use ferrosky_app::{CoreHandle, events::ProfileEvent};
use ferrosky_astrometry::ephem::{Body, CometElements, comet_position, position};
use ferrosky_astrometry::{Astrometry, CrossingDirection, IersCache, find_crossings, hour_angle};
use ferrosky_catalog::{CatalogObject, Cone, Distribution, Filters, PackManifest, SkyBox, Tonight};
use ferrosky_core::{
    coords::{Epoch, Equatorial, Horizontal, Site},
    units::Angle,
};
use ferrosky_profile::settings::{HorizonPoint, SiteSettings, TargetFavorite};
use ferrosky_proto::catalog::{
    AltitudeSample, CatalogObjectDto, CatalogPackDto, CatalogQuery, CatalogVisibility,
    PackDistribution, PointVisibilityQuery, TargetFavoriteRequest,
};
use ferrosky_proto::solar_system::EphemerisQuery;
use ferrosky_proto::{AnyJson, Coordinates, EpochDto, Problem, ProblemCode, Scope, Timestamp};
use jiff::SignedDuration;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::{Json, Path, Query};
use crate::map::profile;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

use super::night;
use super::solar_system::catalog_comet_elements;

/// Catalogue and favorite-target routes.
#[derive(OpenApi)]
#[openapi(
    paths(
        packs,
        search,
        query_catalog,
        object,
        visibility,
        point_visibility,
        export,
        targets,
        target,
        create_target,
        update_target,
        delete_target
    ),
    components(schemas(
        CatalogObjectDto,
        CatalogPackDto,
        PackDistribution,
        CatalogVisibility,
        AltitudeSample,
        TargetFavoriteRequest,
        TargetFavorite
    ))
)]
pub struct Doc;

/// Register the catalogue and favorite-target routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/catalog/packs" => packs, Scope::Read);
    let table = route!(table, GET "/catalog/search" => search, Scope::Read);
    let table = route!(table, GET "/catalog/query" => query_catalog, Scope::Read);
    let table = route!(table, GET "/catalog/objects/{id}" => object, Scope::Read);
    let table = route!(table, GET "/catalog/objects/{id}/visibility" => visibility, Scope::Read);
    let table = route!(table, GET "/sky/visibility" => point_visibility, Scope::Read);
    let table = route!(table, GET "/catalog/export/{layer}" => export, Scope::Read);
    let table = route!(table, GET "/targets" => targets, Scope::Read);
    let table = route!(table, GET "/targets/{id}" => target, Scope::Read);
    let table = route!(table, POST "/targets" => create_target, Scope::Control);
    let table = route!(table, PUT "/targets/{id}" => update_target, Scope::Control);
    route!(table, DELETE "/targets/{id}" => delete_target, Scope::Control)
}

fn missing_object() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "unknown catalogue object")
        .with_reason("catalog-object-unknown", &[])
}

fn missing_layer() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "unknown catalogue layer")
        .with_reason("catalog-layer-unknown", &[])
}

fn missing_target() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "unknown favorite target")
        .with_reason("favorite-target-unknown", &[])
}

fn read_error(error: &std::io::Error) -> ApiProblem {
    tracing::error!(%error, "catalogue data read failed");
    ApiProblem::new(ProblemCode::Internal, "could not read catalogue pack")
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| {
        ApiProblem::new(ProblemCode::Internal, "catalogue operation was interrupted")
    })?
}

fn pack_dto(pack: &PackManifest) -> CatalogPackDto {
    CatalogPackDto {
        id: pack.id.clone(),
        name: pack.name.clone(),
        license: pack.license.clone(),
        license_url: pack.license_url.clone(),
        source: pack.source.clone(),
        version: pack.version.clone(),
        attribution: pack.attribution.clone(),
        modifications: pack.modifications.clone(),
        distribution: match pack.distribution {
            Distribution::Bundled => PackDistribution::Bundled,
            Distribution::Optional => PackDistribution::Optional,
            Distribution::LocalBuildOnly => PackDistribution::LocalBuildOnly,
        },
        source_sha256: pack.source_sha256.clone(),
        local_only: pack.local_only,
        object_count: pack.object_count,
    }
}

fn object_dto(object: CatalogObject) -> CatalogObjectDto {
    let surface_brightness = object.surface_brightness();
    CatalogObjectDto {
        id: object.id,
        name: object.name,
        aliases: object.aliases,
        object_type: object.object_type,
        coordinates: object
            .ra_deg
            .zip(object.dec_deg)
            .map(|(ra_deg, dec_deg)| Coordinates {
                ra_deg,
                dec_deg,
                epoch: EpochDto::J2000,
            }),
        magnitude: object.magnitude,
        size_arcmin: object.size_arcmin,
        constellation: object.constellation,
        surface_brightness,
        details: AnyJson(object.details),
    }
}

fn filters(query: &CatalogQuery) -> ApiResult<Filters> {
    let cone = match (query.ra_deg, query.dec_deg, query.radius_deg) {
        (None, None, None) => None,
        (Some(ra_deg), Some(dec_deg), Some(radius_deg))
            if (0.0..360.0).contains(&ra_deg)
                && (-90.0..=90.0).contains(&dec_deg)
                && (0.0..=180.0).contains(&radius_deg) =>
        {
            Some(Cone {
                ra_deg,
                dec_deg,
                radius_deg,
            })
        }
        _ => {
            return Err(ApiProblem::validation_one(
                "/radiusDeg",
                "provide a valid cone center and radius",
            ));
        }
    };
    let sky_box = match (
        query.min_ra_deg,
        query.max_ra_deg,
        query.min_dec_deg,
        query.max_dec_deg,
    ) {
        (None, None, None, None) => None,
        (Some(min_ra_deg), Some(max_ra_deg), Some(min_dec_deg), Some(max_dec_deg))
            if (0.0..=360.0).contains(&min_ra_deg)
                && (0.0..=360.0).contains(&max_ra_deg)
                && (-90.0..=90.0).contains(&min_dec_deg)
                && (-90.0..=90.0).contains(&max_dec_deg)
                && min_dec_deg <= max_dec_deg =>
        {
            Some(SkyBox {
                min_ra_deg,
                max_ra_deg,
                min_dec_deg,
                max_dec_deg,
            })
        }
        _ => {
            return Err(ApiProblem::validation_one(
                "/minRaDeg",
                "provide valid rectangle boundaries",
            ));
        }
    };
    if query.max_magnitude.is_some_and(|value| !value.is_finite()) {
        return Err(ApiProblem::validation_one(
            "/maxMagnitude",
            "must be finite",
        ));
    }
    let size_valid = |size: f64| size >= 0.0 && size.is_finite();
    if !query.min_size_arcmin.is_none_or(size_valid)
        || !query.max_size_arcmin.is_none_or(size_valid)
        || query
            .min_size_arcmin
            .zip(query.max_size_arcmin)
            .is_some_and(|(min, max)| min > max)
    {
        return Err(ApiProblem::validation_one(
            "/minSizeArcmin",
            "invalid size range",
        ));
    }
    let surface = [query.min_surface_brightness, query.max_surface_brightness];
    if surface.iter().flatten().any(|value| !value.is_finite())
        || surface[0]
            .zip(surface[1])
            .is_some_and(|(min, max)| min > max)
    {
        return Err(ApiProblem::validation_one(
            "/minSurfaceBrightness",
            "invalid surface brightness range",
        ));
    }
    Ok(Filters {
        pack: query.pack.clone(),
        object_type: query.object_type.clone(),
        max_magnitude: query.max_magnitude,
        min_size_arcmin: query.min_size_arcmin,
        max_size_arcmin: query.max_size_arcmin,
        min_surface_brightness: query.min_surface_brightness,
        max_surface_brightness: query.max_surface_brightness,
        constellation: query.constellation.clone(),
        cone,
        sky_box,
        tonight: None,
    })
}

/// This moment for the `visibleNow` filter, or the darkest part of the coming (or running) night
/// for `visibleTonight`.
fn tonight(core: &CoreHandle, query: &CatalogQuery) -> ApiResult<Option<Tonight>> {
    let min_altitude_deg = query.min_altitude_deg.unwrap_or(30.0);
    if !(0.0..=90.0).contains(&min_altitude_deg) {
        return Err(ApiProblem::validation_one(
            "/minAltitudeDeg",
            "altitude must be in [0, 90] degrees",
        ));
    }
    let now = query.visible_now == Some(true);
    if !now && query.visible_tonight != Some(true) {
        return Ok(None);
    }
    let profile = core.profiles().active();
    let site = site_model(&profile.settings.site);
    let iers = core.iers().cloned();
    let at = core.clock().now();
    let [start, end] = if now {
        [at, at]
    } else {
        night::darkest_span(at, &site, iers.as_deref()).map_err(night::problem)?
    };
    let state = Astrometry::from_iers(start, iers.as_deref(), None).0;
    Ok(Some(Tonight {
        latitude_deg: site.latitude.deg(),
        sidereal_start_deg: state.local_sidereal_time(site.longitude).deg(),
        // The sky turns 360.9856 degrees in a day.
        sidereal_length_deg: end.duration_since(start).as_secs_f64() * 360.985_647 / 86_400.0,
        min_altitude_deg,
        horizon_deg: horizon_by_degree(&profile.settings.site),
    }))
}

/// Installed object catalog packs with their sources and licences.
#[utoipa::path(get, path = "/catalog/packs", responses((status = 200, body = [CatalogPackDto])),
    security(("bearer" = ["read"])))]
async fn packs(State(core): State<CoreHandle>) -> Json<Vec<CatalogPackDto>> {
    Json(core.catalog().packs().map(pack_dto).collect())
}

/// Search the object catalog by name or designation, with filters such as altitude tonight.
#[utoipa::path(get, path = "/catalog/search", params(CatalogQuery),
    responses((status = 200, body = [CatalogObjectDto]),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn search(
    State(core): State<CoreHandle>,
    Query(request): Query<CatalogQuery>,
) -> ApiResult<Json<Vec<CatalogObjectDto>>> {
    let mut filter = filters(&request)?;
    let limit = request.limit.unwrap_or(50).clamp(1, 500);
    let night = request.clone();
    let needle = request
        .q
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiProblem::validation_one("/q", "search text is required"))?;
    blocking(move || {
        filter.tonight = tonight(&core, &night)?;
        let result = core
            .catalog()
            .search(&needle, &filter, limit)
            .map_err(|error| read_error(&error))?;
        Ok(Json(result.into_iter().map(object_dto).collect()))
    })
    .await
}

/// Find deep sky objects by type, magnitude, size and visibility tonight, with or without a name.
#[utoipa::path(get, path = "/catalog/query", params(CatalogQuery),
    responses((status = 200, body = [CatalogObjectDto]),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn query_catalog(
    State(core): State<CoreHandle>,
    Query(request): Query<CatalogQuery>,
) -> ApiResult<Json<Vec<CatalogObjectDto>>> {
    let mut filter = filters(&request)?;
    let limit = request.limit.unwrap_or(50).clamp(1, 500);
    blocking(move || {
        filter.tonight = tonight(&core, &request)?;
        let result = match request.q {
            Some(needle) => core.catalog().search(&needle, &filter, limit),
            None => core.catalog().query(&filter, limit),
        }
        .map_err(|error| read_error(&error))?;
        Ok(Json(result.into_iter().map(object_dto).collect()))
    })
    .await
}

/// Details of one catalog object: coordinates, type, magnitude and size.
#[utoipa::path(get, path = "/catalog/objects/{id}", params(("id" = String, Path)),
    responses((status = 200, body = CatalogObjectDto),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn object(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<CatalogObjectDto>> {
    lookup(core, id).await.map(|item| Json(object_dto(item)))
}

pub(super) async fn lookup(core: CoreHandle, id: String) -> ApiResult<CatalogObject> {
    blocking(move || find(&core, &id)).await
}

fn find(core: &CoreHandle, id: &str) -> ApiResult<CatalogObject> {
    core.catalog()
        .object(id)
        .map_err(|error| read_error(&error))?
        .ok_or_else(missing_object)
}

/// Download all objects of one catalog pack as a single JSON layer.
#[utoipa::path(get, path = "/catalog/export/{layer}", params(("layer" = String, Path)),
    responses((status = 200, body = AnyJson),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn export(
    State(core): State<CoreHandle>,
    Path(layer): Path<String>,
) -> ApiResult<Json<AnyJson>> {
    blocking(move || {
        let manifest = core
            .catalog()
            .packs()
            .find(|pack| pack.id == layer)
            .ok_or_else(missing_layer)?;
        let objects = core
            .catalog()
            .export(&layer)
            .map_err(|error| read_error(&error))?
            .ok_or_else(missing_layer)?;
        Ok(Json(AnyJson(
            serde_json::json!({"meta":pack_dto(manifest), "objects":objects}),
        )))
    })
    .await
}

/// Altitude over the night and visibility of a catalog object from the observing site.
#[utoipa::path(get, path = "/catalog/objects/{id}/visibility",
    params(("id" = String, Path), ("at" = Option<Timestamp>, Query)),
    responses((status = 200, body = CatalogVisibility),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn visibility(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    Query(query): Query<EphemerisQuery>,
) -> ApiResult<Json<CatalogVisibility>> {
    blocking(move || {
        let item = find(&core, &id)?;
        let position = TargetPosition::from_object(&item)
            .ok_or_else(|| ApiProblem::validation_one("/id", "object has no coordinates"))?;
        site_forecast(&core, item.id, &position, query.at).map(Json)
    })
    .await
}

/// Visibility of any fixed position at the active site over the next 24 hours.
#[utoipa::path(get, path = "/sky/visibility", operation_id = "getPointVisibility",
    params(PointVisibilityQuery),
    responses((status = 200, body = CatalogVisibility),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn point_visibility(
    State(core): State<CoreHandle>,
    Query(query): Query<PointVisibilityQuery>,
) -> ApiResult<Json<CatalogVisibility>> {
    if !(0.0..360.0).contains(&query.ra_deg) {
        return Err(ApiProblem::validation_one(
            "/raDeg",
            "right ascension must be in [0, 360) degrees",
        ));
    }
    if !(-90.0..=90.0).contains(&query.dec_deg) {
        return Err(ApiProblem::validation_one(
            "/decDeg",
            "declination must be in [-90, 90] degrees",
        ));
    }
    let position = TargetPosition::Fixed(Equatorial {
        ra: Angle::from_deg(query.ra_deg),
        dec: Angle::from_deg(query.dec_deg),
        epoch: Epoch::J2000,
    });
    blocking(move || site_forecast(&core, String::new(), &position, query.at).map(Json)).await
}

/// The site of a profile for position calculations.
pub(super) fn site_model(settings: &SiteSettings) -> Site {
    Site {
        latitude: Angle::from_deg(settings.latitude_deg),
        longitude: Angle::from_deg(settings.longitude_deg),
        elevation_m: settings.elevation_m,
    }
}

fn sorted_horizon(settings: &SiteSettings) -> Vec<HorizonPoint> {
    let mut horizon = settings.horizon.clone();
    horizon.sort_unstable_by(|a, b| a.azimuth_deg.total_cmp(&b.azimuth_deg));
    horizon
}

/// The horizon of a site for every degree of azimuth; empty when the profile has none.
fn horizon_by_degree(settings: &SiteSettings) -> Vec<f64> {
    if settings.horizon.is_empty() {
        return Vec::new();
    }
    let points = sorted_horizon(settings);
    (0..360)
        .map(|azimuth| horizon_degrees(Angle::from_deg(f64::from(azimuth)), &points))
        .collect()
}

/// Horizon altitude of a site in a direction, in degrees.
pub(super) fn horizon_at(settings: &SiteSettings, azimuth: Angle) -> f64 {
    horizon_degrees(azimuth, &sorted_horizon(settings))
}

fn site_forecast(
    core: &CoreHandle,
    id: String,
    position: &TargetPosition,
    at: Option<Timestamp>,
) -> ApiResult<CatalogVisibility> {
    let at = at.unwrap_or_else(|| core.clock().now().into());
    let profile = core.profiles().active();
    let settings = &profile.settings.site;
    let iers = core.iers().cloned();
    forecast(
        id,
        position,
        at,
        &site_model(settings),
        &sorted_horizon(settings),
        iers.as_deref(),
    )
}

enum TargetPosition {
    Fixed(Equatorial),
    Comet(CometElements),
}

impl TargetPosition {
    fn from_object(item: &CatalogObject) -> Option<Self> {
        if let Some(elements) = catalog_comet_elements(&item.details) {
            return Some(Self::Comet(elements));
        }
        item.ra_deg.zip(item.dec_deg).map(|(ra, dec)| {
            Self::Fixed(Equatorial {
                ra: Angle::from_deg(ra),
                dec: Angle::from_deg(dec),
                epoch: Epoch::J2000,
            })
        })
    }

    fn at(&self, time: jiff::Timestamp, site: &Site) -> Option<Equatorial> {
        match self {
            Self::Fixed(coordinates) => Some(*coordinates),
            Self::Comet(elements) => {
                comet_position(elements, time, Some(site)).map(|comet| comet.equatorial)
            }
        }
    }
}

/// Interpolate an azimuth-sorted site horizon profile, wrapping at north.
pub(super) fn horizon_degrees(azimuth: Angle, points: &[HorizonPoint]) -> f64 {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    if points.len() == 1 {
        return first.altitude_deg;
    }
    let az = azimuth.wrap_0_360().deg();
    let right = points.partition_point(|point| point.azimuth_deg <= az);
    let (before, after, span, offset) = if right == 0 || right == points.len() {
        (
            last,
            first,
            first.azimuth_deg + 360.0 - last.azimuth_deg,
            (az - last.azimuth_deg).rem_euclid(360.0),
        )
    } else {
        let before = &points[right - 1];
        let after = &points[right];
        (
            before,
            after,
            after.azimuth_deg - before.azimuth_deg,
            az - before.azimuth_deg,
        )
    };
    before.altitude_deg + offset / span * (after.altitude_deg - before.altitude_deg)
}

fn forecast(
    id: String,
    position_model: &TargetPosition,
    at: Timestamp,
    site: &Site,
    horizon: &[HorizonPoint],
    iers: Option<&IersCache>,
) -> ApiResult<CatalogVisibility> {
    let end =
        at.0.checked_add(SignedDuration::from_hours(24))
            .map_err(|_| ApiProblem::validation_one("/at", "outside the forecast range"))?;
    let orientation = |time| Astrometry::from_iers(time, iers, None).0;
    let horizontal = |time| -> Option<Horizontal> {
        Some(orientation(time).to_horizontal(position_model.at(time, site)?, site))
    };
    let unavailable = || {
        ApiProblem::new(
            ProblemCode::Unavailable,
            "visibility could not be calculated",
        )
        .with_reason("visibility-unavailable", &[])
    };
    let mut curve = Vec::with_capacity(49);
    for half_hour in 0..=48 {
        let time =
            at.0.checked_add(SignedDuration::from_mins(half_hour * 30))
                .map_err(|_| unavailable())?;
        let pos = horizontal(time).ok_or_else(unavailable)?;
        curve.push(AltitudeSample {
            at: time.into(),
            altitude_deg: pos.alt.deg(),
            azimuth_deg: pos.az.deg(),
            horizon_deg: horizon_degrees(pos.az, horizon),
        });
    }
    let step = Duration::from_secs(600);
    let changes = find_crossings(at.0, end, step, |time| {
        let pos = horizontal(time)?;
        Some(pos.alt - Angle::from_deg(horizon_degrees(pos.az, horizon)))
    })
    .map_err(|_| unavailable())?;
    let transits = find_crossings(at.0, end, step, |time| {
        let state = orientation(time);
        let coordinates = state.transform(position_model.at(time, site)?, Epoch::JNow);
        let ha = hour_angle(coordinates.ra, state.local_sidereal_time(site.longitude));
        Some(Angle::from_rad(ha.rad().sin()))
    })
    .map_err(|_| unavailable())?;
    let first = |direction| {
        changes
            .iter()
            .find(|event| event.direction == direction)
            .map(|event| event.at.into())
    };
    let moon_separation_deg = position(Body::Moon, at.0, Some(site))
        .zip(position_model.at(at.0, site))
        .map(|(moon, target)| separation_deg(moon.equatorial, target));
    Ok(CatalogVisibility {
        id,
        at,
        end: end.into(),
        rise: first(CrossingDirection::Rising),
        set: first(CrossingDirection::Falling),
        transit: transits
            .into_iter()
            .find(|event| event.direction == CrossingDirection::Rising)
            .map(|event| event.at.into()),
        moon_separation_deg,
        curve,
    })
}

fn separation_deg(a: Equatorial, b: Equatorial) -> f64 {
    let half_angle = ((a.dec.rad() - b.dec.rad()) * 0.5).sin().powi(2)
        + a.dec.rad().cos() * b.dec.rad().cos() * ((a.ra.rad() - b.ra.rad()) * 0.5).sin().powi(2);
    (2.0 * half_angle.clamp(0.0, 1.0).sqrt().asin()).to_degrees()
}

/// Saved favorite targets of the active profile.
#[utoipa::path(get, path = "/targets", responses((status = 200, body = [TargetFavorite])),
    security(("bearer" = ["read"])))]
async fn targets(State(core): State<CoreHandle>) -> Json<Vec<TargetFavorite>> {
    Json(core.profiles().active().settings.target_favorites.clone())
}

/// One saved favorite target with its coordinates.
#[utoipa::path(get, path = "/targets/{id}", params(("id" = Uuid, Path)),
    responses((status = 200, body = TargetFavorite),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"])))]
async fn target(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<TargetFavorite>> {
    core.profiles()
        .active()
        .settings
        .target_favorites
        .iter()
        .find(|item| item.id == id)
        .cloned()
        .map(Json)
        .ok_or_else(missing_target)
}

pub(super) fn favorite(id: Uuid, request: TargetFavoriteRequest) -> TargetFavorite {
    TargetFavorite {
        id,
        name: request.name,
        ra_deg: request.ra_deg,
        dec_deg: request.dec_deg,
        rotation_deg: request.rotation_deg,
        notes: request.notes,
        catalog_object_id: request.catalog_object_id,
    }
}

pub(super) fn favorites_changed(core: &CoreHandle, id: Uuid) {
    core.emit_profile(ProfileEvent::SettingsChanged {
        id,
        pointers: vec!["/targetFavorites".into()],
    });
}

/// Save a new favorite target (name and coordinates) in the active profile.
#[utoipa::path(post, path = "/targets", request_body = TargetFavoriteRequest,
    responses((status = 201, body = TargetFavorite),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"])))]
async fn create_target(
    State(core): State<CoreHandle>,
    Json(request): Json<TargetFavoriteRequest>,
) -> ApiResult<(StatusCode, Json<TargetFavorite>)> {
    let id = core.profiles().active().id;
    let item = favorite(Uuid::now_v7(), request);
    core.profiles()
        .update_settings(id, |settings| settings.target_favorites.push(item.clone()))
        .map_err(|error| profile::problem(&error))?;
    favorites_changed(&core, id);
    Ok((StatusCode::CREATED, Json(item)))
}

/// Change a saved favorite target.
#[utoipa::path(put, path = "/targets/{id}", params(("id" = Uuid, Path)), request_body = TargetFavoriteRequest,
    responses((status = 200, body = TargetFavorite),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"])))]
async fn update_target(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Json(request): Json<TargetFavoriteRequest>,
) -> ApiResult<Json<TargetFavorite>> {
    let profile_id = core.profiles().active().id;
    let item = favorite(id, request);
    let mut found = false;
    let mut changed = false;
    core.profiles()
        .update_settings(profile_id, |settings| {
            if let Some(existing) = settings
                .target_favorites
                .iter_mut()
                .find(|existing| existing.id == id)
            {
                found = true;
                changed = *existing != item;
                *existing = item.clone();
            }
        })
        .map_err(|error| profile::problem(&error))?;
    if !found {
        return Err(missing_target());
    }
    if changed {
        favorites_changed(&core, profile_id);
    }
    Ok(Json(item))
}

/// Delete a saved favorite target.
#[utoipa::path(delete, path = "/targets/{id}", params(("id" = Uuid, Path)),
    responses((status = 204), (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"])))]
async fn delete_target(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let profile_id = core.profiles().active().id;
    let mut removed = false;
    core.profiles()
        .update_settings(profile_id, |settings| {
            let count = settings.target_favorites.len();
            settings.target_favorites.retain(|item| item.id != id);
            removed = settings.target_favorites.len() < count;
        })
        .map_err(|error| profile::problem(&error))?;
    if !removed {
        return Err(missing_target());
    }
    favorites_changed(&core, profile_id);
    Ok(StatusCode::NO_CONTENT)
}
