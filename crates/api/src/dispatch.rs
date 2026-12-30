// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! In-process dispatch for the MCP server.
//!
//! [`InProcessBackend`] implements `ferrosky_mcp::Backend` by running requests through the
//! `/api/v1` router with `tower::ServiceExt::oneshot`. An MCP call therefore passes the same
//! route table, scope check, extractors, job model and problem mapping as an HTTP call. The
//! caller's identity is injected as the [`Principal`] request extension the authentication layer
//! normally sets, so the router itself needs no MCP-specific code.

use crate::auth::{Principal, PrincipalKind};
use crate::docs::Document;
use crate::server::BASE_PATH;
use crate::ws::source::event_source;
use crate::ws::{EventSource, TopicFilter};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Method, Request, header};
use ferrosky_app::CoreHandle;
use ferrosky_mcp::{Backend, Caller, CallerKind, McpEvent, OperationCall, OperationOutcome};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt as _};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio::sync::broadcast::error::RecvError;
use tower::ServiceExt as _;

/// Largest response body an MCP call collects.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Runs MCP calls through the daemon's own API router.
pub struct InProcessBackend {
    api: Router,
    openapi: Document,
    core: CoreHandle,
    source: OnceLock<Arc<dyn EventSource>>,
}

impl InProcessBackend {
    /// `api` is the `/api/v1` router without the authentication layer, nested at
    /// [`BASE_PATH`]; `openapi` is the document served at `/api/v1/openapi.json`.
    #[must_use]
    pub fn new(core: CoreHandle, api: Router, openapi: Document) -> Self {
        Self {
            api,
            openapi,
            core,
            source: OnceLock::new(),
        }
    }

    fn source(&self) -> Arc<dyn EventSource> {
        self.source.get_or_init(|| event_source(&self.core)).clone()
    }
}

/// The identity an in-process call runs as.
fn principal_of(caller: &Caller) -> (Principal, PrincipalKind) {
    let kind = match caller.kind {
        CallerKind::Token => PrincipalKind::Token,
        CallerKind::Tokenless => PrincipalKind::Tokenless,
    };
    (
        Principal {
            scope: caller.scope,
            name: caller.name.clone(),
        },
        kind,
    )
}

fn failure(status: u16, detail: &str) -> OperationOutcome {
    let body = serde_json::json!({
        "type": "about:blank",
        "title": "Bad request",
        "status": status,
        "code": "bad-request",
        "detail": detail,
    });
    OperationOutcome {
        status,
        content_type: Some(crate::problem::PROBLEM_JSON.to_owned()),
        headers: Vec::new(),
        body: body.to_string().into_bytes(),
    }
}

fn build_request(call: &OperationCall) -> Result<Request<Body>, String> {
    let method = Method::from_bytes(call.method.as_bytes()).map_err(|e| e.to_string())?;
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{BASE_PATH}{}", call.path_and_query));
    for (name, value) in &call.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| e.to_string())?;
        let value = HeaderValue::from_str(value).map_err(|e| e.to_string())?;
        builder = builder.header(name, value);
    }
    let body = match &call.body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(value).map_err(|e| e.to_string())?)
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body).map_err(|e| e.to_string())?;
    let (principal, kind) = principal_of(&call.caller);
    request.extensions_mut().insert(principal);
    request.extensions_mut().insert(kind);
    Ok(request)
}

impl Backend for InProcessBackend {
    fn openapi(&self) -> Value {
        serde_json::from_slice(&self.openapi.json()).unwrap_or_default()
    }

    fn call(&self, call: OperationCall) -> BoxFuture<'_, OperationOutcome> {
        Box::pin(async move {
            let request = match build_request(&call) {
                Ok(request) => request,
                Err(detail) => return failure(400, &detail),
            };
            let Ok(response) = self.api.clone().oneshot(request).await;
            let (parts, body) = response.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, MAX_RESPONSE_BYTES).await else {
                return failure(502, "the response is too large to collect");
            };
            let header_text = |name: header::HeaderName| {
                parts
                    .headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            OperationOutcome {
                status: parts.status.as_u16(),
                content_type: header_text(header::CONTENT_TYPE)
                    .map(|ct| ct.split(';').next().unwrap_or_default().trim().to_owned()),
                headers: header_text(header::LOCATION)
                    .map(|location| ("location".to_owned(), location))
                    .into_iter()
                    .collect(),
                body: bytes.to_vec(),
            }
        })
    }

    fn events(
        &self,
        topics: Vec<String>,
        resume_after: Option<u64>,
    ) -> BoxStream<'static, McpEvent> {
        let source = self.source();
        let filter = TopicFilter::parse(&topics);
        // Subscribe before replaying so no event falls between the two.
        let live = source.subscribe();
        let replayed = resume_after
            .and_then(|after| source.replay(after, &filter).ok())
            .unwrap_or_default();
        let mut last = replayed.last().map_or(resume_after.unwrap_or(0), |f| f.seq);
        if resume_after.is_none() {
            last = source.last_seq();
        }
        let replay = stream::iter(replayed);
        let live = stream::unfold(
            (live, filter, last),
            |(mut rx, filter, mut last)| async move {
                loop {
                    match rx.recv().await {
                        Ok(frame) if frame.seq > last && filter.matches(&frame.topic) => {
                            last = frame.seq;
                            return Some((frame, (rx, filter, last)));
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return None,
                    }
                }
            },
        );
        replay
            .chain(live)
            .map(|frame| McpEvent {
                seq: frame.seq,
                topic: frame.topic,
                data: frame.data,
            })
            .boxed()
    }
}
