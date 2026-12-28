// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bearer-token authentication, scopes, `allow_from`, CORS.
//!
//! Layer order (outermost first): [`crate::problem::request_context`], compression,
//! [`cors_layer`], [`auth_layer`]. CORS sits outside auth so preflights never need a token.

use crate::problem::{ApiProblem, ApiResult};
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use ferrosky_proto::ProblemCode;
pub use ferrosky_proto::Scope;
/// How the caller authenticated (request extension next to [`Principal`]).
pub use ferrosky_proto::platform::PrincipalKindDto as PrincipalKind;
use futures::future::BoxFuture;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::task::{Context, Poll};
use tower::{Layer, Service};
use tower_http::cors::{AllowOrigin, CorsLayer};

/// Identity attached to every authenticated request (request extension). The layer also sets
/// a [`PrincipalKind`] extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    /// Granted scope.
    pub scope: Scope,
    /// Token name, or `loopback`.
    pub name: String,
}

impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = ApiProblem;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Principal>().cloned().ok_or_else(|| {
            ApiProblem::new(
                ProblemCode::Internal,
                "authentication layer is not installed",
            )
        })
    }
}

pub use ferrosky_proto::auth::{PluginGrant, TokenInfo, TokenVerifier};

/// Request extension next to [`Principal`] when the caller is a plugin with its ephemeral token
/// (P1, T166). Handlers use it to refuse other plugins' resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCaller(pub PluginGrant);

/// Request extension of a caller with a token: whether that token still grants access. A connection
/// that stays open asks again, because a token can be revoked or expire meanwhile.
#[derive(Clone)]
pub struct Access {
    verifier: Arc<dyn TokenVerifier>,
    token: Arc<str>,
}

impl Access {
    /// Check the token again.
    pub async fn still_granted(&self) -> bool {
        let access = self.clone();
        tokio::task::spawn_blocking(move || {
            access.verifier.verify_plugin(&access.token).is_some()
                || access.verifier.verify(&access.token).is_some()
        })
        .await
        .unwrap_or(false)
    }
}

/// Checks the ephemeral plugin tokens first, then the token store. Plugin tokens never reach the
/// store, so they are never hashed, persisted or listed.
pub struct PluginAwareVerifier {
    plugins: Arc<dyn TokenVerifier>,
    tokens: Arc<dyn TokenVerifier>,
}

impl PluginAwareVerifier {
    /// Combine the plugin token registry with the token store.
    #[must_use]
    pub fn new(plugins: Arc<dyn TokenVerifier>, tokens: Arc<dyn TokenVerifier>) -> Self {
        Self { plugins, tokens }
    }
}

impl TokenVerifier for PluginAwareVerifier {
    fn verify(&self, token: &str) -> Option<TokenInfo> {
        self.tokens.verify(token)
    }

    fn verify_plugin(&self, token: &str) -> Option<(TokenInfo, PluginGrant)> {
        self.plugins
            .verify_plugin(token)
            .or_else(|| self.tokens.verify_plugin(token))
    }
}

/// The device kinds (`permissions.devices` wire names) a plugin needs for a request, from the
/// method and the path relative to `/api/v1`. All of them must be granted.
///
/// - `/devices/<kind>/...`, `/guider/...` and `/phd2/...`: that kind, for reads too;
/// - changing requests that move or expose devices indirectly: captures, autofocus, flats, polar
///   alignment, solve-and-capture, centring, the sequencer and connecting the profile equipment.
///   `POST /observatory/stop` needs nothing, because it only makes things safe.
#[must_use]
pub fn device_permissions_of(method: &Method, rel: &str) -> &'static [&'static str] {
    // `/devices/{kind}` decodes its segment, so the check must decode it as well.
    let path = percent_encoding::percent_decode_str(rel).decode_utf8_lossy();
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["devices", kind, ..] => {
            return match *kind {
                "camera" => &["camera"],
                "guide-camera" | "guider" => &["guider"],
                "mount" => &["mount"],
                "focuser" => &["focuser"],
                "filter-wheel" => &["filterWheel"],
                "rotator" => &["rotator"],
                "dome" => &["dome"],
                "flat-device" => &["flatPanel"],
                "safety-monitor" => &["safety"],
                "switch" => &["switch"],
                "weather" => &["weather"],
                _ => &[],
            };
        }
        ["guider" | "phd2", ..] => return &["guider"],
        _ => {}
    }
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return &[];
    }
    match parts.as_slice() {
        ["imaging" | "flats", ..] | ["platesolve", "solve", "capture"] => &["camera"],
        ["autofocus", ..] => &["camera", "focuser"],
        ["observatory", "open" | "secure"] => &["mount"],
        ["observatory", "center-and-rotate"] => &["camera", "mount", "rotator"],
        ["observatory", "stop"] => &[],
        ["polar-alignment" | "sequencer" | "observatory", ..]
        | ["profiles", "active", "equipment", ..] => &["camera", "mount"],
        _ => &[],
    }
}

/// Where a plugin token may go: not outside `/api/v1` (MCP, web files), among the plugin routes
/// only its own `/plugins/{id}` subtree, never to a prompt's answer (a plugin could approve its
/// own permissions), and on device routes only for granted device kinds.
fn plugin_route_check(grant: &PluginGrant, method: &Method, path: &str) -> ApiResult<()> {
    let denied = |detail: String| {
        ApiProblem::new(ProblemCode::Forbidden, detail).with_reason(
            "plugin-permission-denied",
            &[("plugin", grant.plugin.clone())],
        )
    };
    let Some(rel) = path.strip_prefix(crate::server::BASE_PATH) else {
        return Err(denied(format!(
            "plugin {} may only call the REST API",
            grant.plugin
        )));
    };
    if rel == "/plugins" || rel.starts_with("/plugins/") {
        let own = rel
            .strip_prefix("/plugins/")
            .and_then(|r| r.strip_prefix(grant.plugin.as_str()))
            .is_some_and(|r| r.is_empty() || r.starts_with('/'));
        if !own {
            return Err(denied(format!(
                "plugin {} may only call its own /plugins/{} routes",
                grant.plugin, grant.plugin
            )));
        }
    }
    if rel.starts_with("/prompts/") {
        return Err(denied(format!(
            "plugin {} may not answer prompts; the user does",
            grant.plugin
        )));
    }
    if let Some(kind) = device_permissions_of(method, rel)
        .iter()
        .find(|kind| !grant.devices.iter().any(|d| d == *kind))
    {
        return Err(denied(format!(
            "plugin {} has no permission for the device kind {kind}",
            grant.plugin
        )));
    }
    Ok(())
}

/// Authentication policy.
#[derive(Clone, Debug, Default)]
pub struct AuthConfig {
    /// Requests from loopback need no token (they get `admin`).
    pub trust_loopback: bool,
    /// When non-empty, non-loopback peers outside these networks get 403.
    pub allow_from: Vec<ipnet::IpNet>,
    /// Cap every principal to `read` and reject non-safe methods.
    pub read_only: bool,
    /// Browser origins besides the daemon's own whose loopback requests need no token
    /// (`[api.cors] allowedOrigins`).
    pub trusted_origins: Vec<String>,
}

/// This machine's names, for the checks of `Host` and `Origin`.
pub(crate) fn own_hostnames() -> &'static [String] {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<String> = ["COMPUTERNAME", "HOSTNAME"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .collect();
        if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
            names.push(text.trim().to_owned());
        }
        names.retain(|n| !n.is_empty());
        names.sort_unstable();
        names.dedup();
        names
    })
}

/// True when `authority` (`host[:port]`) names this machine: a loopback address, `localhost` or
/// its own host name. A web page can point any other name at 127.0.0.1 (DNS rebinding).
fn is_local_authority(authority: &str, own: &[String]) -> bool {
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split_once(']').map_or(rest, |(host, _)| host)
    } else {
        authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host)
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        return ip.is_loopback() || ip.is_unspecified();
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || own.iter().any(|name| {
            let name = name.to_ascii_lowercase();
            host == name || host.strip_suffix(".local") == Some(name.as_str())
        })
}

/// Whether a loopback request may go without a token. Every web page the user opens on this
/// machine also reaches the daemon from loopback, so the request must be addressed to this machine
/// and, when a browser names the page (`Origin`), come from the daemon's own page or a trusted one.
/// The MCP endpoint checks the origin itself, with its own list.
fn is_local_request(cfg: &AuthConfig, req: &Request, path: &str, own: &[String]) -> bool {
    let headers = req.headers();
    let authority = match (req.uri().authority(), headers.get(header::HOST)) {
        (Some(authority), _) => Some(authority.as_str()),
        (None, Some(host)) => match host.to_str() {
            Ok(host) => Some(host),
            Err(_) => return false,
        },
        (None, None) => None,
    };
    if authority.is_some_and(|a| !is_local_authority(a, own)) {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    if !path.starts_with(crate::server::BASE_PATH) {
        return true;
    }
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let same = origin
        .split_once("://")
        .is_some_and(|(_, page)| authority.is_some_and(|a| a.eq_ignore_ascii_case(page)));
    same || cfg
        .trusted_origins
        .iter()
        .any(|o| o.trim_end_matches('/').eq_ignore_ascii_case(origin))
}

/// Paths (relative to `/api/v1`) that never need a token.
const PUBLIC: &[&str] = &[
    "/system/health",
    "/system/access",
    "/system/access/setup",
    "/system/access/login",
    "/system/pairing/redeem",
    "/docs",
    "/openapi.json",
    "/asyncapi.json",
];

/// Tower layer produced by [`auth_layer`].
#[derive(Clone)]
pub struct AuthLayer {
    cfg: Arc<AuthConfig>,
    verifier: Arc<dyn TokenVerifier>,
}

/// Build the authentication layer. Puts a [`Principal`] in the request extensions.
#[must_use]
pub fn auth_layer(cfg: AuthConfig, verifier: Arc<dyn TokenVerifier>) -> AuthLayer {
    AuthLayer {
        cfg: Arc::new(cfg),
        verifier,
    }
}

impl<S> Layer<S> for AuthLayer {
    type Service = AuthService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        AuthService {
            inner,
            cfg: self.cfg.clone(),
            verifier: self.verifier.clone(),
        }
    }
}

/// Service created by [`AuthLayer`].
#[derive(Clone)]
pub struct AuthService<S> {
    inner: S,
    cfg: Arc<AuthConfig>,
    verifier: Arc<dyn TokenVerifier>,
}

fn peer_ip(req: &Request) -> Option<IpAddr> {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_canonical())
}

fn bearer_token(req: &Request) -> Option<String> {
    req.headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            let (scheme, tok) = v.split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then(|| tok.trim().to_owned())
        })
}

fn query_token(req: &Request) -> Option<String> {
    req.uri()
        .query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix("access_token="))
        .map(str::to_owned)
}

/// Requests that never need a token: the web root, [`PUBLIC`] paths and the docs assets.
fn is_public(req: &Request, rel: &str) -> bool {
    req.extensions().get::<crate::server::web::Root>().is_some()
        || PUBLIC.contains(&rel)
        || (rel.starts_with("/docs-assets/")
            && crate::docs::REFERENCE_ASSETS
                .iter()
                .any(|(path, _, _)| *path == rel))
}

/// The authenticated caller: principal, how it authenticated, for plugins the grant, and with a
/// token the way to check it again.
type Decision = (
    Principal,
    PrincipalKind,
    Option<PluginCaller>,
    Option<Access>,
);

fn decide(
    cfg: Arc<AuthConfig>,
    verifier: Arc<dyn TokenVerifier>,
    req: &Request,
) -> impl std::future::Future<Output = ApiResult<Option<Decision>>> + use<> {
    let ip = peer_ip(req);
    let loopback = ip.is_some_and(|i| i.is_loopback());
    // The API router is nested, which cuts the prefix off the request's own URI.
    let path = req
        .extensions()
        .get::<axum::extract::OriginalUri>()
        .map_or_else(|| req.uri().path(), |uri| uri.path());
    let rel = path.strip_prefix("/api/v1").unwrap_or(path);

    let allowed = loopback
        || cfg.allow_from.is_empty()
        || ip.is_some_and(|i| cfg.allow_from.iter().any(|n| n.contains(&i)));
    let read_method = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let public = is_public(req, rel);
    let trusted =
        loopback && cfg.trust_loopback && is_local_request(&cfg, req, path, own_hostnames());
    let bearer = bearer_token(req).or_else(|| (rel == "/ws").then(|| query_token(req)).flatten());

    let path = path.to_owned();
    let method = req.method().clone();
    async move {
        if !allowed {
            return Err(
                ApiProblem::new(ProblemCode::Forbidden, "client address is not allowed")
                    .with_reason("auth-address-not-allowed", &[]),
            );
        }
        let mut plugin = None;
        let access = bearer.as_deref().map(|token| Access {
            verifier: verifier.clone(),
            token: token.into(),
        });
        let (mut principal, kind) = if let Some((info, grant)) = bearer
            .as_deref()
            .and_then(|tok| verifier.verify_plugin(tok))
        {
            plugin_route_check(&grant, &method, &path)?;
            plugin = Some(PluginCaller(grant));
            (
                Principal {
                    scope: info.scope,
                    name: info.name,
                },
                PrincipalKind::Token,
            )
        } else if let Some(tok) = bearer {
            let info = tokio::task::spawn_blocking(move || verifier.verify(&tok))
                .await
                .map_err(|err| {
                    tracing::error!(error = %err, "token verifier task failed");
                    ApiProblem::new(ProblemCode::Internal, "internal error")
                })?;
            match info {
                Some(info) => (
                    Principal {
                        scope: info.scope,
                        name: info.name,
                    },
                    PrincipalKind::Token,
                ),
                None if public => return Ok(None),
                None => {
                    return Err(ApiProblem::new(
                        ProblemCode::Unauthenticated,
                        "invalid or expired token",
                    )
                    .with_reason("auth-token-invalid", &[]));
                }
            }
        } else if trusted {
            (
                Principal {
                    scope: Scope::Admin,
                    name: "loopback".to_owned(),
                },
                PrincipalKind::Loopback,
            )
        } else if public {
            return Ok(None);
        } else {
            return Err(ApiProblem::new(
                ProblemCode::Unauthenticated,
                "a bearer token is required",
            )
            .with_reason("auth-token-required", &[]));
        };

        if cfg.read_only {
            principal.scope = Scope::Read;
            if !read_method {
                return Err(ApiProblem::new(
                    ProblemCode::Forbidden,
                    "the server is in read-only mode",
                )
                .with_reason("auth-read-only", &[])
                .with("requiredScope", Scope::Control));
            }
        }
        Ok(Some((principal, kind, plugin, access)))
    }
}

impl<S> Service<Request<Body>> for AuthService<S>
where
    S: Service<Request<Body>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Response, Infallible>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<Body>) -> Self::Future {
        let decision = decide(self.cfg.clone(), self.verifier.clone(), &req);
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        Box::pin(async move {
            match decision.await {
                Err(p) => Ok(p.into_response()),
                Ok(principal) => {
                    if let Some((principal, kind, plugin, access)) = principal {
                        req.extensions_mut().insert(principal);
                        req.extensions_mut().insert(kind);
                        if let Some(plugin) = plugin {
                            req.extensions_mut().insert(plugin);
                        }
                        if let Some(access) = access {
                            req.extensions_mut().insert(access);
                        }
                    }
                    inner.call(req).await
                }
            }
        })
    }
}

/// Scope check used by route tables: `require(Scope::Control)(&principal)?`.
pub fn require(scope: Scope) -> impl Fn(&Principal) -> ApiResult<()> {
    move |p: &Principal| {
        if p.scope.grants(scope) {
            Ok(())
        } else {
            Err(ApiProblem::new(
                ProblemCode::Forbidden,
                format!("scope `{}` is required", scope.as_str()),
            )
            .with_reason(
                "auth-scope-required",
                &[("scope", scope.as_str().to_owned())],
            )
            .with("requiredScope", scope))
        }
    }
}

async fn enforce(State(scope): State<Scope>, req: Request, next: Next) -> Response {
    match req.extensions().get::<Principal>() {
        Some(p) => match require(scope)(p) {
            Ok(()) => next.run(req).await,
            Err(e) => e.into_response(),
        },
        None => ApiProblem::new(ProblemCode::Unauthenticated, "authentication required")
            .with_reason("auth-required", &[])
            .into_response(),
    }
}

/// Guard a method router with a scope (applies only to its own handlers).
pub fn scoped<S: Clone + Send + Sync + 'static>(
    method_router: MethodRouter<S>,
    scope: Scope,
) -> MethodRouter<S> {
    method_router.route_layer(axum::middleware::from_fn_with_state(scope, enforce))
}

/// CORS layer for the configured origins; `None` (CORS off) when the list is empty or invalid.
#[must_use]
#[allow(clippy::single_match_else)]
pub fn cors_layer(allowed_origins: &[String]) -> Option<CorsLayer> {
    let origins: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|o| match HeaderValue::from_str(o.trim_end_matches('/')) {
            Ok(v) => Some(v),
            Err(_) => {
                tracing::warn!(origin = %o, "ignoring invalid CORS origin");
                None
            }
        })
        .collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                header::AUTHORIZATION,
                header::CONTENT_TYPE,
                header::IF_MATCH,
                header::RANGE,
                header::HeaderName::from_static("prefer"),
                header::HeaderName::from_static("x-request-id"),
            ])
            .expose_headers([
                header::LOCATION,
                header::ETAG,
                header::CONTENT_RANGE,
                header::CONTENT_DISPOSITION,
                header::HeaderName::from_static("preference-applied"),
                header::HeaderName::from_static("x-request-id"),
            ])
            .max_age(std::time::Duration::from_secs(600)),
    )
}
