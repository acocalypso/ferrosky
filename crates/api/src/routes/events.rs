// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! HTTP long-polling over the same event history as WebSocket resume.

use crate::extract::{Json, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::server::RouteTable;
use crate::ws::{TopicFilter, source};
use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_proto::{EventsResponse, Problem, Scope};
use std::time::Duration;
use tokio::time::Instant;

#[derive(Debug, Default, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct EventsQuery {
    /// Last processed global sequence (default 0).
    after: Option<u64>,
    /// Comma-separated topic patterns (defaults to `*`).
    topics: Option<String>,
    /// Maximum wait in seconds (default 0, capped at 25).
    wait: Option<u64>,
    /// Maximum results (default 200, allowed 1–1000).
    limit: Option<usize>,
}

/// Register the HTTP event endpoint.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    crate::route!(RouteTable::new(), GET "/events" => list_events, Scope::Read)
}

/// Contracts for the HTTP and WebSocket event endpoints.
#[derive(utoipa::OpenApi)]
#[openapi(paths(list_events, crate::ws::source::route))]
pub struct Doc;

/// Read the event log, optionally waiting for new events (long polling instead of WebSocket).
#[utoipa::path(
    get,
    path = "/events",
    operation_id = "listEvents",
    tag = "Events",
    security(("bearer" = ["read"])),
    params(EventsQuery),
    responses(
        (status = 200, description = "Events and continuation cursor", body = EventsResponse),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Client address or scope forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Limit out of range", body = Problem, content_type = "application/problem+json")
    )
)]
async fn list_events(
    State(core): State<CoreHandle>,
    Query(query): Query<EventsQuery>,
) -> ApiResult<Json<EventsResponse>> {
    let limit = query.limit.unwrap_or(200);
    if !(1..=1000).contains(&limit) {
        return Err(ApiProblem::validation_one(
            "/limit",
            "limit must be between 1 and 1000",
        ));
    }
    let topics = query.topics.as_deref().unwrap_or("*");
    let filter = TopicFilter::parse(&topics.split(',').map(str::to_owned).collect::<Vec<_>>());
    let mut after = query.after.unwrap_or(0);
    let mut live = core.journal().subscribe();
    let stop = core.shutdown_token();
    let deadline = Instant::now() + Duration::from_secs(query.wait.unwrap_or(0).min(25));
    loop {
        // Read the high-water mark before replay so a racing commit cannot be skipped.
        let last_seq = core.journal().last_seq();
        let events = match source::replay(&core, after, &filter, limit) {
            Ok(events) => events,
            Err(gap) => {
                return Ok(Json(EventsResponse {
                    events: Vec::new(),
                    last_seq: last_seq.max(gap.to),
                    gap: true,
                }));
            }
        };
        if let Some(last) = events.last() {
            let last_seq = if events.len() == limit {
                last.seq
            } else {
                last_seq.max(last.seq)
            };
            return Ok(Json(EventsResponse {
                events,
                last_seq,
                gap: false,
            }));
        }
        after = after.max(last_seq);
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => {}
            () = stop.cancelled() => {}
            entry = live.recv() => {
                if !matches!(entry, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                    continue;
                }
            }
        }
        return Ok(Json(EventsResponse {
            events,
            last_seq,
            gap: false,
        }));
    }
}
