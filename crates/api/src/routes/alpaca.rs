// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile-specific Alpaca server configuration.

use axum::extract::State;
use ferrosky_app::{CoreHandle, ProfileEvent};
use ferrosky_profile::{Profile, ProfileError};
use ferrosky_proto::{AlpacaHosts, Problem, ProblemCode, Scope};
use utoipa::OpenApi;

use crate::extract::Json;
use crate::map::profile::problem;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Alpaca host configuration operations.
#[derive(OpenApi)]
#[openapi(paths(get_hosts, put_hosts), components(schemas(AlpacaHosts)))]
pub struct Doc;

/// Register active profile Alpaca host routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/devices/alpaca/hosts" => get_hosts, Scope::Read);
    route!(table, PUT "/devices/alpaca/hosts" => put_hosts, Scope::Admin)
}

/// Manually configured Alpaca server addresses of the active equipment profile.
#[utoipa::path(get, path = "/devices/alpaca/hosts", operation_id = "getAlpacaHosts", tag = "devices",
    responses((status = 200, body = AlpacaHosts)),
    security(("bearer" = ["read"])),
)]
async fn get_hosts(State(core): State<CoreHandle>) -> Json<AlpacaHosts> {
    Json(hosts(&core.profiles().active()))
}

/// Set the Alpaca server addresses to search for devices in the active profile.
#[utoipa::path(put, path = "/devices/alpaca/hosts", operation_id = "setAlpacaHosts", tag = "devices",
    request_body = AlpacaHosts,
    responses(
        (status = 200, body = AlpacaHosts),
        (status = 409, description = "The active profile changed", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid host entries", body = Problem, content_type = "application/problem+json")
    ),
    security(("bearer" = ["admin"])),
)]
async fn put_hosts(
    State(core): State<CoreHandle>,
    Json(request): Json<AlpacaHosts>,
) -> ApiResult<Json<AlpacaHosts>> {
    if core.profiles().active().id != request.profile_id {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "the active equipment profile changed; reload its Alpaca servers",
        )
        .with_reason("alpaca-profile-changed", &[]));
    }
    let (profile, pointers) = core
        .profiles()
        .patch_settings(
            request.profile_id,
            &serde_json::json!({ "alpacaHosts": request.urls }),
            None,
        )
        .map_err(|mut error| {
            if let ProfileError::Validation(violations) = &mut error {
                for violation in violations {
                    if let Some(suffix) = violation.pointer.strip_prefix("/alpacaHosts") {
                        violation.pointer = format!("/urls{suffix}");
                    }
                }
            }
            problem(&error)
        })?;
    if !pointers.is_empty() {
        core.emit_profile(ProfileEvent::SettingsChanged {
            id: profile.id,
            pointers,
        });
    }
    Ok(Json(hosts(&profile)))
}

fn hosts(profile: &Profile) -> AlpacaHosts {
    AlpacaHosts {
        profile_id: profile.id,
        urls: profile.settings.alpaca_hosts.clone(),
    }
}
