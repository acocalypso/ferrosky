// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The switch of the optional web interface.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_app::web::WebSettings;
use ferrosky_proto::web::{WebInterfaceDto, WebInterfaceRequest};
use ferrosky_proto::{Problem, ProblemCode, Scope};
use utoipa::OpenApi;

use crate::extract::Json;
use crate::server::{RouteTable, network::lan_addresses};
use crate::{ApiProblem, ApiResult, route};

/// Web interface operations.
#[derive(OpenApi)]
#[openapi(paths(web_interface, set_web_interface))]
pub struct Doc;

/// Register the routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/system/web" => web_interface, Scope::Read);
    route!(table, PUT "/system/web" => set_web_interface, Scope::Admin)
}

fn internal(error: impl std::fmt::Display) -> ApiProblem {
    tracing::error!(%error, "web interface switch failed");
    ApiProblem::new(ProblemCode::Internal, "internal error")
}

/// The addresses at which other devices reach this daemon, the most likely one first. Looks at the
/// network interfaces of the computer.
pub(super) fn network_addresses(core: &CoreHandle) -> Vec<SocketAddr> {
    let bind = &core.config().security.bind;
    let port = core.instance().port;
    if bind.iter().all(IpAddr::is_loopback) {
        return core.web().last_report().addresses;
    }
    let mut addresses = Vec::new();
    if bind.iter().any(IpAddr::is_unspecified) {
        addresses.extend(
            lan_addresses()
                .into_iter()
                .map(|ip| SocketAddr::new(ip, port)),
        );
    }
    let fixed = bind
        .iter()
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
    addresses.extend(fixed.map(|ip| SocketAddr::new(*ip, port)));
    addresses
}

/// Looks at the files and the network interfaces of the computer.
fn describe(core: &CoreHandle) -> WebInterfaceDto {
    let config = core.config();
    let bind = &config.security.bind;
    let port = core.instance().port;
    let web = core.web();
    let settings = web.settings();
    let report = web.last_report();
    let network_always = bind.iter().any(|ip| !ip.is_loopback());
    let scheme = if config.api.tls.is_some() {
        "https"
    } else {
        "http"
    };
    let url = |address: SocketAddr| format!("{scheme}://{address}/");
    let open = settings.enabled && web.served().is_some();
    let addresses = if open {
        network_addresses(core)
    } else {
        Vec::new()
    };
    let local = bind
        .iter()
        .find(|ip| ip.is_loopback())
        .copied()
        .or_else(|| {
            bind.iter()
                .any(IpAddr::is_unspecified)
                .then_some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        });
    WebInterfaceDto {
        available: web.available(),
        enabled: settings.enabled,
        network: settings.network,
        network_always,
        local_url: local
            .filter(|_| open)
            .map(|ip| url(SocketAddr::new(ip, port))),
        network_urls: addresses.into_iter().map(url).collect(),
        error: report.error.filter(|_| open),
    }
}

async fn state(core: CoreHandle) -> ApiResult<Json<WebInterfaceDto>> {
    tokio::task::spawn_blocking(move || Json(describe(&core)))
        .await
        .map_err(internal)
}

/// State and addresses of the web interface.
#[utoipa::path(get, path = "/system/web", responses((status = 200, body = WebInterfaceDto)),
    security(("bearer" = ["read"]))
)]
async fn web_interface(State(core): State<CoreHandle>) -> ApiResult<Json<WebInterfaceDto>> {
    state(core).await
}

/// Switch the web interface. Takes effect at once and is kept over a restart. Switching it off
/// also ends the connections of other devices that came in through `network`.
#[utoipa::path(put, path = "/system/web", request_body = WebInterfaceRequest,
    responses((status = 200, body = WebInterfaceDto),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn set_web_interface(
    State(core): State<CoreHandle>,
    Json(request): Json<WebInterfaceRequest>,
) -> ApiResult<Json<WebInterfaceDto>> {
    let settings = WebSettings {
        enabled: request.enabled,
        network: request.network.unwrap_or(core.web().settings().network),
    };
    let looked = core.clone();
    if settings.enabled
        && !tokio::task::spawn_blocking(move || looked.web().available())
            .await
            .map_err(internal)?
    {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "the web interface is not installed with this daemon",
        )
        .with_reason("web-not-installed", &[]));
    }
    let config = core.config();
    if settings.enabled
        && request.network == Some(true)
        && config.api.tls.is_some()
        && config.security.bind.iter().all(IpAddr::is_loopback)
    {
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            "a daemon with TLS opens to the network through [security] bind only",
        )
        .with_reason("web-network-unavailable", &[]));
    }
    core.web().set(settings).await.map_err(internal)?;
    core.instances().share_web();
    tracing::info!(
        enabled = settings.enabled,
        network = settings.network,
        "web interface switched"
    );
    state(core).await
}
