// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One-time pairing code issuance, redemption and paired-token self-revocation, and the
//! inventory of access tokens.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Extension;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use ferrosky_app::{
    CoreHandle,
    tokens::{PairingError, PairingIdentity, TokenMeta},
};
use ferrosky_proto::{
    PairedClientDto, PairingCodeDto, PairingCodeRequest, PairingRedeemRequest, Problem,
    ProblemCode, Scope, TokenCreateRequest, TokenDto,
};
use utoipa::OpenApi;

use crate::auth::Principal;
use crate::extract::{Json, Path};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route, route_public};

/// Pairing operations.
#[derive(OpenApi)]
#[openapi(paths(
    issue_code,
    redeem_code,
    revoke_own_token,
    list_tokens,
    create_token,
    revoke_token
))]
pub struct Doc;

/// Register one-time pairing operations.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/system/pairing/code" => issue_code, Scope::Admin);
    let table = route!(table, DELETE "/system/pairing/token" => revoke_own_token, Scope::Read);
    let table = route!(table, GET "/system/tokens" => list_tokens, Scope::Admin);
    let table = route!(table, POST "/system/tokens" => create_token, Scope::Admin);
    let table = route!(table, DELETE "/system/tokens/{name}" => revoke_token, Scope::Admin);
    route_public!(table, POST "/system/pairing/redeem" => redeem_code)
}

pub(super) type PrivateJson<T> = ([(HeaderName, HeaderValue); 1], Json<T>);

pub(super) fn private_json<T>(value: T) -> PrivateJson<T> {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
}

fn pairing_error(error: PairingError) -> Response {
    match error {
        PairingError::InvalidClientName => {
            ApiProblem::validation_one("/clientName", error.to_string()).into_response()
        }
        PairingError::InvalidCode => ApiProblem::new(ProblemCode::Forbidden, error.to_string())
            .with_reason("pairing-code-invalid", &[])
            .into_response(),
        PairingError::RateLimited { retry_after } => {
            let seconds = retry_after.as_secs().max(1);
            let mut response = ApiProblem::new(ProblemCode::TooManyRequests, error.to_string())
                .with_reason("pairing-rate-limited", &[("seconds", seconds.to_string())])
                .with("retryAfterS", seconds)
                .into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            response
        }
        PairingError::Store(source) => {
            tracing::error!(error = %source, "failed to persist pairing credential");
            ApiProblem::new(ProblemCode::Internal, "failed to create pairing credential")
                .into_response()
        }
    }
}

/// SHA-256 of the first certificate of a PEM chain.
fn pem_fingerprint(pem: &str) -> Option<String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let start = pem.find(BEGIN)? + BEGIN.len();
    let length = pem[start..].find(END)?;
    let body: String = pem[start..start + length]
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    Some(ferrosky_proto::pairing::tls_fingerprint(&der))
}

/// How long the token of a device stays valid.
pub(super) fn device_token_expiry(core: &CoreHandle) -> Option<Duration> {
    core.config()
        .security
        .paired_token_expiry_days
        .filter(|days| *days > 0)
        .map(|days| Duration::from_hours(24 * u64::from(days)))
}

async fn identity(core: &CoreHandle) -> ApiResult<PairingIdentity> {
    let tls_fingerprint = match core.config().api.tls.as_ref() {
        Some(tls) => {
            let pem = tokio::fs::read_to_string(&tls.cert).await.map_err(|error| {
                tracing::error!(%error, cert = %tls.cert.display(), "reading the API certificate");
                ApiProblem::new(ProblemCode::Internal, "the TLS certificate is unreadable")
            })?;
            Some(pem_fingerprint(&pem).ok_or_else(|| {
                ApiProblem::new(ProblemCode::Internal, "the TLS certificate is invalid")
            })?)
        }
        None => None,
    };
    Ok(PairingIdentity {
        instance_id: core.instance().id,
        tls_fingerprint,
    })
}

/// Create a short pairing code (and link) to connect a new client app.
#[utoipa::path(post, path = "/system/pairing/code", operation_id = "issuePairingCode", tag = "system",
    security(("bearer" = ["admin"])), request_body = PairingCodeRequest,
    responses(
        (status = 200, description = "New single-use code for the next five minutes", body = PairingCodeDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to issue code", body = Problem, content_type = "application/problem+json")
    )
)]
async fn issue_code(
    State(core): State<CoreHandle>,
    _request: Json<PairingCodeRequest>,
) -> Result<PrivateJson<PairingCodeDto>, Response> {
    let identity = identity(&core)
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
    core.tokens()
        .issue_pairing_code(&identity)
        .map(private_json)
        .map_err(pairing_error)
}

/// Exchange a pairing code for an access token.
#[utoipa::path(post, path = "/system/pairing/redeem", operation_id = "redeemPairingCode", tag = "system",
    security(()), request_body = PairingRedeemRequest,
    responses(
        (status = 200, description = "New control credential", body = PairedClientDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden or invalid pairing code", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid client name", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many failed attempts from this address", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds until the next attempt"))),
        (status = 500, description = "Unable to persist credential", body = Problem, content_type = "application/problem+json")
    )
)]
async fn redeem_code(
    State(core): State<CoreHandle>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(request): Json<PairingRedeemRequest>,
) -> Result<PrivateJson<PairedClientDto>, Response> {
    if core.config().security.read_only {
        return Err(
            ApiProblem::new(ProblemCode::Forbidden, "the server is in read-only mode")
                .with_reason("auth-read-only", &[])
                .into_response(),
        );
    }
    let peer = peer.map(|Extension(ConnectInfo(address))| address.ip().to_canonical());
    let expires = device_token_expiry(&core);
    core.tokens()
        .redeem_pairing_code(&request, peer, expires)
        .await
        .map(private_json)
        .map_err(pairing_error)
}

/// Revoke the access token of the calling paired client (unpair).
#[utoipa::path(delete, path = "/system/pairing/token", operation_id = "revokePairedToken", tag = "system",
    security(("bearer" = ["read"])),
    responses(
        (status = 204, description = "The calling paired client's token is revoked"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The credential was not created by pairing", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn revoke_own_token(
    State(core): State<CoreHandle>,
    principal: Principal,
) -> ApiResult<StatusCode> {
    let tokens = core.tokens().clone();
    let name = principal.name.clone();
    let revoked = tokio::task::spawn_blocking(move || tokens.revoke_paired(&name))
        .await
        .map_err(|error| {
            tracing::error!(%error, "token revocation task failed");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        })?
        .map_err(|error| {
            tracing::error!(%error, "failed to revoke a paired token");
            ApiProblem::new(ProblemCode::Internal, "failed to revoke the token")
        })?;
    if revoked {
        tracing::info!(token = %principal.name, "paired client revoked its token");
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "only credentials created by pairing can revoke themselves",
        )
        .with_reason("pairing-revoke-not-paired", &[]))
    }
}

fn token_dto(meta: TokenMeta) -> TokenDto {
    TokenDto {
        name: meta.name,
        scope: meta.scope,
        prefix: meta.prefix,
        created_at: meta.created_at.into(),
        expires_at: meta.expires_at.map(Into::into),
    }
}

/// Run a token store write, which hashes and touches the disk, off the async workers.
pub(super) async fn store_write<T: Send + 'static>(
    write: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(write)
        .await
        .map_err(anyhow::Error::from)
        .flatten()
        .map_err(|error| {
            tracing::error!(%error, "updating the token store failed");
            ApiProblem::new(ProblemCode::Internal, "failed to update the token store")
        })
}

/// List the API access tokens.
#[utoipa::path(get, path = "/system/tokens", operation_id = "listTokens", tag = "system",
    security(("bearer" = ["admin"])),
    responses(
        (status = 200, description = "Every access token, without its secret", body = Vec<TokenDto>),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_tokens(State(core): State<CoreHandle>) -> Json<Vec<TokenDto>> {
    Json(core.tokens().list().into_iter().map(token_dto).collect())
}

/// Create an API access token with a scope and optional expiry.
#[utoipa::path(post, path = "/system/tokens", operation_id = "createToken", tag = "system",
    security(("bearer" = ["admin"])), request_body = TokenCreateRequest,
    responses(
        (status = 200, description = "New token; its secret is shown only here", body = PairedClientDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid name or expiry", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_token(
    State(core): State<CoreHandle>,
    principal: Principal,
    Json(request): Json<TokenCreateRequest>,
) -> ApiResult<PrivateJson<PairedClientDto>> {
    let name = request.name.trim().to_owned();
    if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
        return Err(ApiProblem::validation_one(
            "/name",
            "a token name has 1 to 64 printable characters",
        ));
    }
    if request
        .expires_in_days
        .is_some_and(|days| !(1..=3650).contains(&days))
    {
        return Err(ApiProblem::validation_one(
            "/expiresInDays",
            "must be between 1 and 3650",
        ));
    }
    if core.tokens().list().iter().any(|token| token.name == name) {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            format!("a token named {name} already exists"),
        )
        .with_reason("token-name-taken", &[("name", name)]));
    }
    let expires = request
        .expires_in_days
        .map(|days| Duration::from_hours(24 * u64::from(days)));
    let (tokens, scope, wanted) = (core.tokens().clone(), request.scope, name.clone());
    let token = store_write(move || tokens.create(&wanted, scope, expires)).await?;
    tracing::info!(token = %name, scope = scope.as_str(), by = %principal.name, "access token created");
    let expires_at = core
        .tokens()
        .list()
        .into_iter()
        .find(|meta| meta.name == name)
        .and_then(|meta| meta.expires_at)
        .map(Into::into);
    Ok(private_json(PairedClientDto {
        token,
        token_name: name,
        scope,
        expires_at,
    }))
}

/// Revoke an API access token.
#[utoipa::path(delete, path = "/system/tokens/{name}", operation_id = "revokeToken", tag = "system",
    security(("bearer" = ["admin"])), params(("name" = String, Path, description = "Token name")),
    responses(
        (status = 204, description = "The token no longer works"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No token has this name", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The only remaining admin token", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Unable to update the token store", body = Problem, content_type = "application/problem+json")
    )
)]
async fn revoke_token(
    State(core): State<CoreHandle>,
    principal: Principal,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    let now = jiff::Timestamp::now();
    let admins = |token: &TokenMeta| {
        token.scope == Scope::Admin && token.expires_at.is_none_or(|expires| expires > now)
    };
    let all = core.tokens().list();
    if all.iter().any(|token| token.name == name && admins(token))
        && !all.iter().any(|token| token.name != name && admins(token))
    {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "the only admin token cannot be revoked; create another one first",
        )
        .with_reason("token-last-admin", &[]));
    }
    let (tokens, wanted) = (core.tokens().clone(), name.clone());
    if !store_write(move || tokens.revoke(&wanted)).await? {
        return Err(
            ApiProblem::new(ProblemCode::NotFound, format!("no token is named {name}"))
                .with_reason("token-unknown", &[("name", name)]),
        );
    }
    tracing::info!(token = %name, by = %principal.name, "access token revoked");
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_fingerprint_uses_the_first_pem_certificate() {
        let der = b"not really a certificate";
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n{}\n-----END CERTIFICATE-----\n\
             -----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            &body[..8],
            &body[8..]
        );
        assert_eq!(
            pem_fingerprint(&pem).as_deref(),
            Some(ferrosky_proto::pairing::tls_fingerprint(der).as_str())
        );
        assert!(pem_fingerprint("no certificate").is_none());
    }
}
