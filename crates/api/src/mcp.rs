// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mount of the MCP endpoint (`/mcp`) on the daemon listener.
//!
//! The route sits behind the same layers as `/api/v1`: request id, compression, CORS and
//! authentication. This module adds the run-time switch and the MCP-specific gate: the `Origin`
//! check and the scope cap for callers without a token.

use crate::auth::{Principal, PrincipalKind};
use crate::dispatch::InProcessBackend;
use crate::docs::Document;
use crate::problem::ApiProblem;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, any};
use ferrosky_app::CoreHandle;
use ferrosky_app::events::Event;
use ferrosky_app::plugins::PluginEvent;
use ferrosky_mcp::{Caller, CallerKind, McpService, McpSettings, origin_allowed};
use ferrosky_proto::ProblemCode;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

/// The service for one choice of toolsets. Its sessions end when `cancel` fires.
struct Running {
    service: McpService,
    toolsets: Vec<String>,
    cancel: CancellationToken,
}

/// The endpoint. It follows the run-time switch: off answers like a daemon without MCP, and other
/// toolsets start a fresh service, because a client reads the tools when it connects.
struct Endpoint {
    core: CoreHandle,
    backend: Arc<InProcessBackend>,
    allowed_origins: Vec<String>,
    own_hostnames: Vec<String>,
    running: Mutex<Option<Running>>,
}

impl Endpoint {
    /// Bring the service in line with the switch and return it while MCP is on.
    fn service(&self) -> Option<McpService> {
        let choice = self.core.mcp().choice();
        let mut running = self.running.lock();
        let toolsets = choice.toolset_names();
        let fits = running
            .as_ref()
            .is_some_and(|r| choice.enabled && r.toolsets == toolsets);
        if !fits {
            if let Some(old) = running.take() {
                old.cancel.cancel();
            }
            if choice.enabled {
                let config = &self.core.config().mcp;
                let cancel = self.core.shutdown_token().child_token();
                let settings = McpSettings {
                    toolsets: toolsets.clone(),
                    max_sessions: config.max_sessions as usize,
                    session_idle: Duration::from_secs(config.session_idle_s),
                    update_interval: Duration::from_secs(1),
                    cancel: cancel.clone(),
                };
                *running = Some(Running {
                    service: McpService::new(self.backend.clone(), settings),
                    toolsets,
                    cancel,
                });
            }
        }
        running.as_ref().map(|r| r.service.clone())
    }
}

async fn serve(State(gate): State<Arc<Endpoint>>, mut req: Request) -> Response {
    let Some(service) = gate.service() else {
        // A connected program shows this text to its user, so it says what to do.
        return ApiProblem::new(
            ProblemCode::Forbidden,
            "the access of AI programs is switched off: Settings > AI access (MCP), or \
             `ferrosky setup --mcp on`",
        )
        .with_reason("mcp-switched-off", &[])
        .into_response();
    };
    if let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        && !origin_allowed(origin, &gate.own_hostnames, &gate.allowed_origins)
    {
        return ApiProblem::new(
            ProblemCode::Forbidden,
            "this browser origin may not use the MCP endpoint",
        )
        .with_reason("mcp-origin-not-allowed", &[("origin", origin.to_owned())])
        .into_response();
    }
    let (Some(principal), kind) = (
        req.extensions().get::<Principal>().cloned(),
        req.extensions().get::<PrincipalKind>().copied(),
    ) else {
        return ApiProblem::new(ProblemCode::Unauthenticated, "authentication required")
            .with_reason("auth-required", &[])
            .into_response();
    };
    let caller = if kind == Some(PrincipalKind::Token) {
        Caller {
            name: principal.name,
            scope: principal.scope,
            kind: CallerKind::Token,
        }
    } else {
        // A loopback caller without a token: capped, whatever the daemon trusts on REST.
        Caller {
            name: principal.name,
            scope: principal
                .scope
                .min(gate.core.mcp().choice().tokenless_scope),
            kind: CallerKind::Tokenless,
        }
    };
    req.extensions_mut().insert(caller);
    match service.oneshot(req).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

/// Follow the switch, and offer the sequence items of plugins as tools while the plugins run.
fn follow(endpoint: Arc<Endpoint>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let shutdown = endpoint.core.shutdown_token();
    let mut events = endpoint.core.bus().subscribe();
    let mut choice = endpoint.core.mcp().watch();
    runtime.spawn(async move {
        loop {
            let event = tokio::select! {
                () = shutdown.cancelled() => break,
                changed = choice.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    endpoint.service();
                    continue;
                }
                event = events.recv() => event,
            };
            let changed = match event {
                Ok(event) => matches!(
                    &event.event,
                    Event::Plugin(event) if matches!(event.as_ref(), PluginEvent::State(_))
                ),
                Err(RecvError::Lagged(_)) => true,
                Err(RecvError::Closed) => break,
            };
            if changed && let Some(service) = endpoint.service() {
                service.registry_changed().await;
            }
        }
    });
}

/// Build the `/mcp` route. `api` is the `/api/v1` router without authentication.
pub(crate) fn mount(core: &CoreHandle, api: Router, openapi: Document) -> MethodRouter {
    let endpoint = Arc::new(Endpoint {
        core: core.clone(),
        backend: Arc::new(InProcessBackend::new(core.clone(), api, openapi)),
        allowed_origins: core.config().mcp.allowed_origins.clone(),
        own_hostnames: crate::auth::own_hostnames().to_vec(),
        running: Mutex::new(None),
    });
    endpoint.service();
    follow(endpoint.clone());
    any(serve).with_state(endpoint)
}
