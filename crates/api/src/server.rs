// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Route table, layer stack and shared response helpers used by the route modules.

use crate::auth::{AuthConfig, TokenVerifier, auth_layer, cors_layer, scoped};
use crate::docs::{Document, docs_router_with};
use crate::extract::{IfMatch, Json, PreferWait};
use crate::problem::{ApiProblem, request_context};
use anyhow::Context as _;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use axum::{Extension, Router};
use axum_server::tls_rustls::RustlsConfig;
use ferrosky_app::{CoreHandle, discovery::MdnsAdvertisement, jobs::JobSnapshot};
use ferrosky_proto::{Job, ProblemCode, Scope};
use serde::Serialize;
use std::fmt::Write as _;
use std::{net::SocketAddr, sync::Arc, time::Instant};
use tokio::net::TcpListener;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use utoipa::openapi::OpenApi;

/// Base path of the API.
pub const BASE_PATH: &str = "/api/v1";

/// Path of the MCP endpoint (Streamable HTTP).
pub const MCP_PATH: &str = "/mcp";

/// The pages of the Ferrosky mobile app (Android, iOS). They come with the app and always need a
/// token: they are allowed by CORS but are no trusted origins. The host is Ferrosky's own, because
/// plain `localhost` would also admit every other local page.
const APP_ORIGINS: [&str; 2] = [
    "http://ferrosky-app.localhost",
    "capacitor://ferrosky-app.localhost",
];

/// Build the full REST, documentation and WebSocket router for a daemon instance.
pub fn router(core: CoreHandle) -> Router {
    let (routes, _) = crate::routes::table().into_parts();
    let sec = &core.config().security;
    let stack = ApiStack {
        auth: AuthConfig {
            trust_loopback: sec.trust_loopback,
            allow_from: sec.allow_from.clone(),
            read_only: sec.read_only,
            trusted_origins: core.config().api.cors.allowed_origins.clone(),
        },
        verifier: Arc::new(crate::auth::PluginAwareVerifier::new(
            core.plugin_tokens().clone(),
            core.tokens().clone(),
        )),
        cors_origins: APP_ORIGINS
            .iter()
            .map(ToString::to_string)
            .chain(core.config().api.cors.allowed_origins.iter().cloned())
            .collect(),
    };
    let ws = crate::ws::source::route(&core);
    let sequence = crate::routes::sequence::SequenceApi::new(&core);
    let web = core.web().clone();
    let doc = Document::new(crate::docs::openapi);
    #[cfg(feature = "mcp")]
    let mcp: Option<McpMount> = {
        let mcp_core = core.clone();
        let document = doc.clone();
        Some(Box::new(move |api: Router| {
            crate::mcp::mount(&mcp_core, api, document)
        }))
    };
    #[cfg(not(feature = "mcp"))]
    let mcp: Option<McpMount> = None;
    assemble_with_web(
        routes
            .with_state(core.clone())
            .layer(Extension(sequence))
            .layer(axum::middleware::from_fn_with_state(core, note_request)),
        &doc,
        ws,
        stack,
        Some(web),
        mcp,
    )
}

/// Note in the activity log what a client asked for: every request that can change something, and
/// reading requests that fail. Neither the query nor the body is noted; they can hold secrets.
async fn note_request(
    axum::extract::State(core): axum::extract::State<CoreHandle>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let who = req
        .extensions()
        .get::<crate::auth::Principal>()
        .map_or_else(|| "nobody".to_owned(), |principal| principal.name.clone());
    let started = Instant::now();
    let response = next.run(req).await;
    let status = response.status();
    let reads = method == Method::GET || method == Method::HEAD || method == Method::OPTIONS;
    if reads && (status.as_u16() < 400 || status == StatusCode::NOT_FOUND) {
        return response;
    }
    let mut text = format!("{method} {path} {} by {who}", status.as_u16());
    // The time would make equal lines differ.
    if started.elapsed().as_secs() >= 2 {
        let _ = write!(text, " after {:.0} s", started.elapsed().as_secs_f64());
    }
    if let Some(problem) = response.extensions().get::<crate::problem::Summary>() {
        text.push_str(": ");
        text.push_str(&problem.0);
    }
    core.activity().note("request", &text);
    response
}

/// Builds the `/mcp` route from the `/api/v1` router (nested, without authentication).
type McpMount = Box<dyn FnOnce(Router) -> MethodRouter>;

/// Bind the configured addresses and serve until the daemon requests shutdown.
pub async fn serve(core: CoreHandle) -> anyhow::Result<()> {
    serve_with_ready(core, || Ok(())).await
}

/// Bind and serve the API, calling `ready` after listeners, TLS and the router are ready.
pub async fn serve_with_ready(
    core: CoreHandle,
    ready: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let started = Instant::now();
    let bind = &core.config().security.bind;
    anyhow::ensure!(!bind.is_empty(), "security.bind is empty");
    let port = core.instance().port;
    let mut listeners = Vec::new();
    for ip in bind {
        let addr = SocketAddr::new(*ip, port);
        listeners.push(
            TcpListener::bind(addr)
                .await
                .with_context(|| format!("binding {addr}"))?,
        );
    }
    serve_bound(core, listeners, started, |_| ready()).await
}

/// Serve a socket already reserved by the launcher and signal readiness after the router starts.
/// The launcher can report an OS-assigned socket's real port in the daemon's instance identity.
pub async fn serve_with_socket(
    core: CoreHandle,
    socket: std::net::TcpListener,
    ready: impl FnOnce(&[SocketAddr]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    socket.set_nonblocking(true)?;
    let listener = TcpListener::from_std(socket)?;
    serve_bound(core, vec![listener], Instant::now(), ready).await
}

/// The certificate and key of `[api.tls]`, when TLS is configured.
async fn load_tls(core: &CoreHandle) -> anyhow::Result<Option<RustlsConfig>> {
    let Some(tls) = &core.config().api.tls else {
        return Ok(None);
    };
    RustlsConfig::from_pem_file(&tls.cert, &tls.key)
        .await
        .map(Some)
        .with_context(|| {
            format!(
                "loading API TLS certificate {} and key {}",
                tls.cert.display(),
                tls.key.display(),
            )
        })
}

/// Announce the API through mDNS when it is enabled; a failure only costs the announcement.
async fn advertise(
    core: &CoreHandle,
    addresses: Vec<SocketAddr>,
    tls: bool,
) -> Option<MdnsAdvertisement> {
    if !core.config().api.mdns.enabled {
        return None;
    }
    match MdnsAdvertisement::start(core.instance(), core.role(), addresses, tls).await {
        Ok(advertisement) => advertisement,
        Err(error) => {
            tracing::warn!(%error, "API mDNS advertisement unavailable");
            None
        }
    }
}

async fn serve_bound(
    core: CoreHandle,
    listeners: Vec<TcpListener>,
    started: Instant,
    ready: impl FnOnce(&[SocketAddr]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let tls = load_tls(&core).await?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    let addresses = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<std::io::Result<Vec<_>>>()?;
    reject_self_leader(&core, &addresses)?;
    let advertisement = advertise(&core, addresses.clone(), tls.is_some()).await;
    let app = router(core.clone());
    let stop = core.shutdown_token();
    let mut servers = tokio::task::JoinSet::new();
    for listener in listeners {
        let addr = listener.local_addr()?;
        println!(
            "ferroskyd: instance {} listening on {scheme}://{addr}",
            core.instance().name
        );
        let svc = app
            .clone()
            .into_make_service_with_connect_info::<SocketAddr>();
        let stop = stop.clone();
        let tls = tls.clone();
        servers.spawn(async move {
            if let Some(tls) = tls {
                let handle = axum_server::Handle::new();
                let server = axum_server::from_tcp_rustls(listener.into_std()?, tls)?
                    .handle(handle.clone())
                    .serve(svc);
                tokio::pin!(server);
                tokio::select! {
                    result = &mut server => result,
                    () = stop.cancelled() => {
                        handle.graceful_shutdown(Some(ferrosky_app::shutdown::SERVER_GRACE));
                        server.await
                    }
                }
            } else {
                axum::serve(listener, svc)
                    .with_graceful_shutdown(stop.cancelled_owned())
                    .await
            }
        });
    }
    if tls.is_none() && addresses.iter().all(|a| a.ip().is_loopback()) {
        let port = addresses
            .first()
            .map_or(core.instance().port, SocketAddr::port);
        servers.spawn(network::follow(
            core.web().clone(),
            app.clone(),
            port,
            stop.clone(),
            network::lan_addresses,
            (!core.config().api.mdns_disabled).then(|| (core.instance().clone(), core.role())),
        ));
    } else if addresses.iter().any(|a| !a.ip().is_loopback())
        && !core.config().api.mdns.enabled
        && !core.config().api.mdns_disabled
    {
        servers.spawn(network::announce_shared_api(
            core.clone(),
            addresses.clone(),
            tls.is_some(),
        ));
    }
    ready(&addresses).context("notifying service readiness")?;
    let port = core.instance().port;
    tracing::info!(instance = %core.instance().name, port, api_startup_ms = started.elapsed().as_millis(), "api listening");
    let drain = async {
        while let Some(result) = servers.join_next().await {
            result.context("server task")?.context("server")?;
        }
        stop.cancel();
        Ok::<(), anyhow::Error>(())
    };
    let withdraw = async {
        if let Some(advertisement) = advertisement {
            stop.cancelled().await;
            if let Err(error) = advertisement.shutdown().await {
                tracing::warn!(%error, "API mDNS withdrawal failed");
            }
        }
        Ok(())
    };
    tokio::try_join!(drain, withdraw)?;
    Ok(())
}

/// One registered route (path relative to [`BASE_PATH`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteEntry {
    /// HTTP method.
    pub method: Method,
    /// Path with `{param}` segments.
    pub path: String,
    /// Required scope; `None` for public routes.
    pub scope: Option<Scope>,
}

/// Router plus a record of every route and its scope, so tests can check the table
/// against the OpenAPI document ([`crate::docs::check_routes`]).
pub struct RouteTable<S = ()> {
    router: Router<S>,
    entries: Vec<RouteEntry>,
}

impl<S: Clone + Send + Sync + 'static> RouteTable<S> {
    /// Empty table.
    #[must_use]
    pub fn new() -> Self {
        Self {
            router: Router::new(),
            entries: Vec::new(),
        }
    }

    /// Register one method of a path. Prefer the [`route!`](crate::route) macro.
    #[must_use]
    pub fn add(
        mut self,
        method: Method,
        path: &str,
        scope: Option<Scope>,
        handler: MethodRouter<S>,
    ) -> Self {
        let handler = match scope {
            Some(s) => scoped(handler, s),
            None => handler,
        };
        self.router = self.router.route(path, handler);
        self.entries.push(RouteEntry {
            method,
            path: path.to_owned(),
            scope,
        });
        self
    }

    /// Merge another table.
    #[must_use]
    pub fn merge(mut self, other: RouteTable<S>) -> Self {
        self.router = self.router.merge(other.router);
        self.entries.extend(other.entries);
        self
    }

    /// Set the maximum request body size for the routes registered so far.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.router = self
            .router
            .layer(axum::extract::DefaultBodyLimit::max(bytes));
        self
    }

    /// Registered routes.
    #[must_use]
    pub fn entries(&self) -> &[RouteEntry] {
        &self.entries
    }

    /// Split into router and entries.
    pub fn into_parts(self) -> (Router<S>, Vec<RouteEntry>) {
        (self.router, self.entries)
    }
}

/// `route!(table, GET "/devices/{kind}" => handler, Scope::Read)`: adds a scoped route.
/// Methods: GET, POST, PUT, PATCH, DELETE. Use [`route_public!`](crate::route_public) for
/// routes without authentication.
#[macro_export]
macro_rules! route {
    ($t:expr, $m:ident $p:expr => $h:expr, $s:expr) => {
        $t.add(
            ::axum::http::Method::$m,
            $p,
            Some($s),
            $crate::__method_router!($m, $h),
        )
    };
}

/// Like [`route!`](crate::route) for a public (token-less) route.
#[macro_export]
macro_rules! route_public {
    ($t:expr, $m:ident $p:expr => $h:expr) => {
        $t.add(
            ::axum::http::Method::$m,
            $p,
            None,
            $crate::__method_router!($m, $h),
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __method_router {
    (GET, $h:expr) => {
        ::axum::routing::get($h)
    };
    (POST, $h:expr) => {
        ::axum::routing::post($h)
    };
    (PUT, $h:expr) => {
        ::axum::routing::put($h)
    };
    (PATCH, $h:expr) => {
        ::axum::routing::patch($h)
    };
    (DELETE, $h:expr) => {
        ::axum::routing::delete($h)
    };
}

/// Inputs of the layer stack.
#[derive(Clone)]
pub struct ApiStack {
    /// Auth policy.
    pub auth: AuthConfig,
    /// Token store.
    pub verifier: Arc<dyn TokenVerifier>,
    /// CORS origins (empty = CORS off).
    pub cors_origins: Vec<String>,
}

pub(crate) async fn fallback() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "no such route").with_reason("route-not-found", &[])
}

/// Compose the final application: nests `routes` (+ docs + `ws`) under `/api/v1` and applies
/// request context, compression (never for images/FITS/pixels), CORS and auth in that order.
pub fn assemble(routes: Router, openapi: OpenApi, ws: MethodRouter, stack: ApiStack) -> Router {
    assemble_with_web(routes, &Document::new(|| openapi), ws, stack, None, None)
}

pub(crate) mod network;
pub(crate) mod web;

fn assemble_with_web(
    routes: Router,
    document: &Document,
    ws: MethodRouter,
    stack: ApiStack,
    web: Option<Arc<ferrosky_app::web::WebInterface>>,
    mcp: Option<McpMount>,
) -> Router {
    let api = routes
        .merge(docs_router_with(document))
        .route("/ws", ws)
        .fallback(fallback);
    let auth = auth_layer(stack.auth, stack.verifier);
    // MCP calls dispatch into the API router before authentication; the mount authenticates the
    // request itself and hands the router the caller as a principal.
    let mcp_route = mcp.map(|mount| mount(Router::new().nest(BASE_PATH, api.clone())));
    let mut app = if let Some(web) = web {
        // Only the static fallback is public. Nested API fallbacks keep the
        // normal token policy, even when the browser requests HTML.
        let mut app = Router::new().nest(BASE_PATH, api.layer(auth.clone()));
        if let Some(route) = mcp_route {
            app = app.route(MCP_PATH, route.layer(auth.clone()));
        }
        app.fallback_service(
            axum::routing::any(web::serve)
                .layer::<_, std::convert::Infallible>(auth)
                .layer(axum::middleware::from_fn_with_state(web, web::mark)),
        )
    } else {
        let mut app = Router::new().nest(BASE_PATH, api);
        if let Some(route) = mcp_route {
            app = app.route(MCP_PATH, route);
        }
        app.fallback(fallback).layer(auth)
    };
    if let Some(cors) = cors_layer(&stack.cors_origins) {
        app = app.layer(cors);
    }
    let predicate = DefaultPredicate::new()
        .and(NotForContentType::const_new("application/fits"))
        .and(NotForContentType::const_new("application/octet-stream"))
        .and(NotForContentType::const_new(
            "application/vnd.ferrosky.pixels",
        ));
    app.layer(CompressionLayer::new().compress_when(predicate))
        .layer(axum::middleware::from_fn(request_context))
}

/// Response for a job-starting request. With `Prefer: wait` and a finished job: `200` + final
/// job + `Preference-Applied`; otherwise `202` + `Location: /api/v1/jobs/{id}`.
pub fn job_reply(job: &Job, wait: &PreferWait) -> Response {
    let location = format!("{BASE_PATH}/jobs/{}", job.id);
    let mut resp = Json(job).into_response();
    if job.state.is_terminal()
        && let Some(applied) = wait.applied_header()
    {
        resp.headers_mut().insert("preference-applied", applied);
        return resp;
    }
    *resp.status_mut() = StatusCode::ACCEPTED;
    if let Ok(v) = HeaderValue::from_str(&location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

/// Optionally wait for a newly started job before applying the job response contract.
pub async fn job_response(core: &CoreHandle, snapshot: JobSnapshot, wait: PreferWait) -> Response {
    let snapshot = match wait.0 {
        Some(duration) if !snapshot.state.is_finished() => core
            .jobs()
            .wait(snapshot.id, duration)
            .await
            .unwrap_or(snapshot),
        _ => snapshot,
    };
    let job = crate::map::job_dto(&snapshot);
    if wait.0.is_some()
        && let Some(problem) = &job.error
        && (problem.code == ProblemCode::DeviceClaimed
            || (job.kind == "device.setup-dialog" && problem.code == ProblemCode::NotSupported))
    {
        return ApiProblem(problem.clone()).into_response();
    }
    job_reply(&job, &wait)
}

/// `201 Created` with `Location` and a JSON body.
pub fn created<T: Serialize>(location: &str, body: &T) -> Response {
    let mut resp = Json(body).into_response();
    *resp.status_mut() = StatusCode::CREATED;
    if let Ok(v) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

/// JSON `200` with an `ETag` header.
pub fn with_etag<T: Serialize>(tag: &str, body: &T) -> Response {
    let mut resp = Json(body).into_response();
    resp.headers_mut()
        .insert(header::ETAG, IfMatch::etag_header(tag));
    resp
}

impl<S: Clone + Send + Sync + 'static> Default for RouteTable<S> {
    fn default() -> Self {
        Self::new()
    }
}

/// A follower whose leader URL is its own listener would coordinate with itself.
fn reject_self_leader(core: &CoreHandle, addresses: &[SocketAddr]) -> anyhow::Result<()> {
    if let Some(leader) = core
        .config()
        .peers
        .as_ref()
        .and_then(|peers| peers.leader.as_deref())
        .filter(|leader| {
            ferrosky_coord::config::leader_is_self(leader, addresses, &network::lan_addresses())
        })
    {
        anyhow::bail!(
            "invalid [peers] configuration: leader {leader} is this instance's own listener"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tls_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::{check_routes, openapi};
    use std::collections::HashSet;

    #[test]
    fn assembled_route_contract() {
        let (_, mut entries) = crate::routes::table().into_parts();
        entries.push(RouteEntry {
            method: Method::GET,
            path: "/ws".to_owned(),
            scope: Some(Scope::Read),
        });
        let doc = openapi();
        let problems = check_routes(&entries, &doc);
        assert!(problems.is_empty(), "{}", problems.join("\n"));

        let doc = serde_json::to_value(doc).unwrap();
        let mut operation_ids = HashSet::new();
        for (path, item) in doc["paths"].as_object().unwrap() {
            for (method, op) in item.as_object().unwrap() {
                let id = op["operationId"].as_str().unwrap();
                assert!(operation_ids.insert(id), "{path} {method} repeats {id}");
                assert!(
                    entries.iter().any(|e| e.path.replace("{*", "{") == *path
                        && e.method.as_str().eq_ignore_ascii_case(method)),
                    "{path} {method} has no registered route"
                );
            }
        }
    }
}
