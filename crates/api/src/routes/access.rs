// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The access password: first-time setup, sign-in and change.

use std::net::{IpAddr, SocketAddr};

use axum::Extension;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse as _, Response};
use ferrosky_app::{CoreHandle, tokens::AccessError};
use ferrosky_proto::{
    AccessLoginRequest, AccessPasswordRequest, AccessStatusDto, PairedClientDto, Problem,
    ProblemCode, Scope,
};
use utoipa::OpenApi;

use super::pairing::{PrivateJson, device_token_expiry, private_json};
use crate::ApiProblem;
use crate::auth::Principal;
use crate::extract::Json;
use crate::server::RouteTable;
use crate::{route, route_public};

/// Access password operations.
#[derive(OpenApi)]
#[openapi(paths(status, setup, login, set_password))]
pub struct Doc;

/// Register the access password operations.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route_public!(RouteTable::new(), GET "/system/access" => status);
    let table = route_public!(table, POST "/system/access/setup" => setup);
    let table = route_public!(table, POST "/system/access/login" => login);
    route!(table, PUT "/system/access/password" => set_password, Scope::Admin)
}

type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

fn address(peer: Peer) -> Option<IpAddr> {
    peer.map(|Extension(ConnectInfo(address))| address.ip().to_canonical())
}

/// Whether the request names this daemon the way a device in the same network does. A web page in
/// the internet can point its own name at a private address (DNS rebinding) and would otherwise
/// be able to do the setup from the browser of somebody at home.
fn local_name(uri: &Uri, headers: &HeaderMap) -> bool {
    let authority = uri
        .authority()
        .map(axum::http::uri::Authority::as_str)
        .or_else(|| headers.get(header::HOST)?.to_str().ok());
    let Some(authority) = authority.and_then(|a| a.parse::<axum::http::uri::Authority>().ok())
    else {
        return true;
    };
    let host = authority.host().trim_end_matches('.').to_ascii_lowercase();
    host.starts_with('[')
        || host.parse::<IpAddr>().is_ok()
        || !host.contains('.')
        || [
            ".local",
            ".localhost",
            ".lan",
            ".home",
            ".internal",
            ".home.arpa",
            ".fritz.box",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
}

fn problem(error: &AccessError) -> Response {
    let text = error.to_string();
    match error {
        AccessError::InvalidClientName => {
            ApiProblem::validation_one("/clientName", text).into_response()
        }
        AccessError::InvalidPassword => ApiProblem::validation_one("/password", text)
            .with_reason("access-password-rules", &[])
            .into_response(),
        AccessError::SetupClosed => ApiProblem::new(ProblemCode::Forbidden, text)
            .with_reason("access-setup-closed", &[])
            .into_response(),
        AccessError::NoPassword => ApiProblem::new(ProblemCode::InvalidState, text)
            .with_reason("access-no-password", &[])
            .into_response(),
        AccessError::WrongPassword => ApiProblem::new(ProblemCode::Forbidden, text)
            .with_reason("access-wrong-password", &[])
            .into_response(),
        AccessError::RateLimited { retry_after } => {
            let seconds = retry_after.as_secs().max(1);
            let mut response = ApiProblem::new(ProblemCode::TooManyRequests, text)
                .with_reason("access-rate-limited", &[("seconds", seconds.to_string())])
                .with("retryAfterS", seconds)
                .into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            response
        }
        AccessError::Store(source) => {
            tracing::error!(error = %source, "the access password could not be processed");
            ApiProblem::new(ProblemCode::Internal, "failed to update the token store")
                .into_response()
        }
    }
}

/// A read-only daemon hands out no new tokens.
fn writable(core: &CoreHandle) -> Result<(), Response> {
    if core.config().security.read_only {
        return Err(
            ApiProblem::new(ProblemCode::Forbidden, "the server is in read-only mode")
                .with_reason("auth-read-only", &[])
                .into_response(),
        );
    }
    Ok(())
}

/// Whether the access password is set, and whether this device may set it.
#[utoipa::path(get, path = "/system/access", operation_id = "getAccessStatus", tag = "system",
    security(()),
    responses((status = 200, description = "How this device gets in", body = AccessStatusDto))
)]
async fn status(
    State(core): State<CoreHandle>,
    peer: Peer,
    uri: Uri,
    headers: HeaderMap,
) -> Json<AccessStatusDto> {
    let mut status = core.tokens().access_status(address(peer));
    status.setup_open &= local_name(&uri, &headers) && !core.config().security.read_only;
    Json(status)
}

/// First-time setup: set the access password and sign this device in.
#[utoipa::path(post, path = "/system/access/setup", operation_id = "setUpAccess", tag = "system",
    security(()), request_body = AccessLoginRequest,
    responses(
        (status = 200, description = "The password is set; admin credential of this device", body = PairedClientDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The setup is over, or not open for this address", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid password or client name", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn setup(
    State(core): State<CoreHandle>,
    peer: Peer,
    uri: Uri,
    headers: HeaderMap,
    Json(request): Json<AccessLoginRequest>,
) -> Result<PrivateJson<PairedClientDto>, Response> {
    writable(&core)?;
    if !local_name(&uri, &headers) {
        return Err(problem(&AccessError::SetupClosed));
    }
    let client = core
        .tokens()
        .setup_password(&request, address(peer), device_token_expiry(&core))
        .await
        .map_err(|error| problem(&error))?;
    core.instances().share_password(&core).await;
    Ok(private_json(client))
}

/// Exchange the access password for an access token of this device.
#[utoipa::path(post, path = "/system/access/login", operation_id = "loginWithPassword", tag = "system",
    security(()), request_body = AccessLoginRequest,
    responses(
        (status = 200, description = "Admin credential of this device", body = PairedClientDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden or wrong password", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "No password is set", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid client name", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many failed attempts from this address", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds until the next attempt"))),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn login(
    State(core): State<CoreHandle>,
    peer: Peer,
    Json(request): Json<AccessLoginRequest>,
) -> Result<PrivateJson<PairedClientDto>, Response> {
    writable(&core)?;
    core.tokens()
        .login(&request, address(peer), device_token_expiry(&core))
        .await
        .map(private_json)
        .map_err(|error| problem(&error))
}

/// Set or replace the access password. Devices that are signed in stay signed in.
#[utoipa::path(put, path = "/system/access/password", operation_id = "setAccessPassword", tag = "system",
    security(("bearer" = ["admin"])), request_body = AccessPasswordRequest,
    responses(
        (status = 204, description = "The password is set"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid password", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_password(
    State(core): State<CoreHandle>,
    principal: Principal,
    Json(request): Json<AccessPasswordRequest>,
) -> Result<StatusCode, Response> {
    let tokens = core.tokens().clone();
    tokio::task::spawn_blocking(move || tokens.set_password(&request.password))
        .await
        .map_err(anyhow::Error::from)
        .map_err(AccessError::from)
        .flatten()
        .map_err(|error| problem(&error))?;
    tracing::info!(by = %principal.name, "access password changed");
    core.instances().share_password(&core).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_is_only_for_local_names() {
        for (host, local) in [
            ("192.168.1.20:7420", true),
            ("[fd00::1]:7420", true),
            ("astropi:7420", true),
            ("Ferrosky.local:7420", true),
            ("nuc.fritz.box", true),
            ("evil.example.com:7420", false),
            ("192.168.1.20.evil.com", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_static(host));
            assert_eq!(
                local_name(&Uri::from_static("/x"), &headers),
                local,
                "{host}"
            );
        }
    }
}
