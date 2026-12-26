// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Location and horizon of the active observing profile.

use axum::{extract::State, response::Response};
use ferrosky_app::CoreHandle;
use ferrosky_profile::{HorizonPoint, Profile, ProfileError, SiteSettings};
use ferrosky_proto::{Problem, Scope};
use utoipa::OpenApi;

use crate::extract::{IfMatch, Json};
use crate::map::profile::problem;
use crate::server::{RouteTable, with_etag};
use crate::{ApiResult, route};

/// Observing-site operations and their wire schemas.
#[derive(OpenApi)]
#[openapi(
    paths(get_site, put_site),
    components(schemas(SiteSettings, HorizonPoint))
)]
pub struct Doc;

/// Register the active site routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/site" => get_site, Scope::Read);
    route!(table, PUT "/site" => put_site, Scope::Admin)
}

fn site_response(profile: &Profile) -> Response {
    with_etag(
        profile.site_etag().trim_matches('"'),
        &profile.settings.site,
    )
}

/// Observing site: latitude, longitude, elevation and horizon.
#[utoipa::path(get, path = "/site",
    responses((status = 200, body = SiteSettings, headers(("ETag" = String)))),
    security(("bearer" = ["read"]))
)]
async fn get_site(State(core): State<CoreHandle>) -> Response {
    site_response(&core.profiles().active())
}

/// Set the observing site location and horizon.
///
/// The new site is also sent to a connected mount when the profile settings ask for it.
#[utoipa::path(put, path = "/site", request_body = SiteSettings,
    params(("If-Match" = Option<String>, Header)),
    responses((status = 200, body = SiteSettings, headers(("ETag" = String))),
        (status = 412, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn put_site(
    State(core): State<CoreHandle>,
    IfMatch(tag): IfMatch,
    Json(site): Json<SiteSettings>,
) -> ApiResult<Response> {
    let profile = core.replace_site(site, tag.as_deref()).map_err(|err| {
        let response = problem(&err);
        if matches!(err, ProfileError::PreconditionFailed) {
            return response.with("currentEtag", core.profiles().active().site_etag());
        }
        response
    })?;
    core.pass_on_site().await;
    Ok(site_response(&profile))
}
