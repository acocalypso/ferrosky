// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dual-rig coordination (`/coordination/*`, API.md section 12).

use axum::extract::State;
use axum::http::StatusCode;
use ferrosky_app::CoreHandle;
use ferrosky_app::coord::Caller;
use ferrosky_coord::engine::CoordError;
use ferrosky_proto::coord::{
    CoordAckBody, CoordHistoryDto, CoordKind, CoordRequestBody, CoordRequestDto, CoordinationDto,
    HoldBody, HoldDto, PeerHeartbeat, PeerHeartbeatReply, PeerTokenBody, PeerTokenDto,
};
use ferrosky_proto::{Problem, ProblemCode, Scope};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::auth::Principal;
use crate::extract::{Json, Path, Query};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Default and largest page of `GET /coordination/history`.
const HISTORY_DEFAULT: usize = 64;
const HISTORY_MAX: usize = 256;

/// Coordination operations.
#[derive(OpenApi)]
#[openapi(paths(
    get_coordination,
    create_request,
    get_request,
    ack_request,
    cancel_request,
    create_hold,
    delete_hold,
    history,
    heartbeat,
    create_peer_token
))]
pub struct Doc;

/// Register the coordination routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/coordination" => get_coordination, Scope::Read);
    let table = route!(table, POST "/coordination/requests" => create_request, Scope::Control);
    let table = route!(table, GET "/coordination/requests/{id}" => get_request, Scope::Read);
    let table =
        route!(table, POST "/coordination/requests/{id}/ack" => ack_request, Scope::Control);
    let table =
        route!(table, POST "/coordination/requests/{id}/cancel" => cancel_request, Scope::Control);
    let table = route!(table, POST "/coordination/holds" => create_hold, Scope::Control);
    let table = route!(table, DELETE "/coordination/holds/{id}" => delete_hold, Scope::Control);
    let table = route!(table, GET "/coordination/history" => history, Scope::Read);
    let table = route!(table, POST "/coordination/peers/heartbeat" => heartbeat, Scope::Control);
    route!(table, POST "/coordination/peer-tokens" => create_peer_token, Scope::Admin)
}

/// The problem a coordination refusal becomes on the wire.
fn problem(error: &CoordError) -> ApiProblem {
    match error {
        CoordError::NoGroup => ApiProblem::new(ProblemCode::InvalidState, error.to_string())
            .with_reason("coordination-no-group", &[]),
        CoordError::NotLeader => ApiProblem::new(ProblemCode::InvalidState, error.to_string())
            .with_reason("coordination-not-leader", &[]),
        CoordError::NotPermitted(kind) => {
            ApiProblem::new(ProblemCode::Forbidden, error.to_string()).with_reason(
                "coordination-not-permitted",
                &[("kind", format!("{kind:?}"))],
            )
        }
        CoordError::PeerMismatch(who) => ApiProblem::new(ProblemCode::Forbidden, error.to_string())
            .with_reason("coordination-not-permitted", &[("kind", who.clone())]),
        CoordError::UnknownKind(_) => ApiProblem::validation_one("/kind", error.to_string()),
        CoordError::RequestNotFound(id) => {
            ApiProblem::new(ProblemCode::NotFound, error.to_string())
                .with_reason("coordination-request-not-found", &[("id", id.to_string())])
        }
        CoordError::HoldNotFound(id) => ApiProblem::new(ProblemCode::NotFound, error.to_string())
            .with_reason("coordination-hold-not-found", &[("id", id.to_string())]),
        CoordError::HoldTtl(_) => ApiProblem::validation_one("/ttlS", error.to_string())
            .with_reason("coordination-hold-ttl", &[]),
        CoordError::LeaderUnreachable(_) => {
            ApiProblem::new(ProblemCode::Unavailable, error.to_string())
                .with_reason("coordination-leader-unreachable", &[])
        }
        CoordError::PeerTokenExists(instance) => {
            ApiProblem::new(ProblemCode::InvalidState, error.to_string()).with_reason(
                "coordination-peer-token-exists",
                &[("instance", instance.clone())],
            )
        }
        CoordError::Invalid(message) => ApiProblem::validation_one("/", message.clone()),
        CoordError::Failed(_) | CoordError::Timeout | CoordError::Cancelled => {
            tracing::error!(%error, "unexpected coordination error on a route");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        }
    }
}

fn parse_id(raw: &str) -> Result<Uuid, ApiProblem> {
    Uuid::parse_str(raw).map_err(|_| problem(&CoordError::RequestNotFound(Uuid::nil())))
}

fn caller(principal: &Principal) -> Caller {
    Caller::from_token_name(&principal.name)
}

/// Dual rig coordination status: group role, peers, active request and holds.
#[utoipa::path(get, path = "/coordination", operation_id = "getCoordination", tag = "coordination",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Role, peers, the active request and the policies; role standalone without [peers]", body = CoordinationDto))
)]
async fn get_coordination(State(core): State<CoreHandle>) -> Json<CoordinationDto> {
    Json(core.coord().snapshot())
}

/// Ask the rig group to coordinate an action such as a dither, meridian flip or park.
#[utoipa::path(post, path = "/coordination/requests", operation_id = "createCoordinationRequest", tag = "coordination",
    security(("bearer" = ["control"])),
    request_body = CoordRequestBody,
    responses(
        (status = 202, description = "Request accepted; a follower daemon forwards it to the leader", body = CoordRequestDto),
        (status = 403, description = "A follower may not request this kind (reason coordination-not-permitted)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "No coordination group (coordination-no-group)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Unknown kind (pointer /kind)", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The leader cannot be reached (coordination-leader-unreachable)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_request(
    State(core): State<CoreHandle>,
    principal: Principal,
    Json(raw): Json<serde_json::Value>,
) -> ApiResult<(StatusCode, Json<CoordRequestDto>)> {
    // An unknown kind is a validation error with a pointer, not a malformed body.
    let kind = raw
        .get("kind")
        .ok_or_else(|| ApiProblem::validation_one("/kind", "kind is required"))?;
    serde_json::from_value::<CoordKind>(kind.clone())
        .map_err(|_| ApiProblem::validation_one("/kind", format!("unknown kind {kind}")))?;
    let body: CoordRequestBody = serde_json::from_value(raw).map_err(|error| {
        ApiProblem::new(ProblemCode::InvalidArgument, error.to_string())
            .with_reason("request-body-invalid", &[])
    })?;
    if body.kind == CoordKind::Hold {
        return Err(ApiProblem::validation_one(
            "/kind",
            "holds are created with POST /coordination/holds",
        ));
    }
    let dto = core
        .coord()
        .request(caller(&principal), body)
        .await
        .map_err(|error| problem(&error))?;
    Ok((StatusCode::ACCEPTED, Json(dto)))
}

/// Progress of one dual rig coordination request.
#[utoipa::path(get, path = "/coordination/requests/{id}", operation_id = "getCoordinationRequest", tag = "coordination",
    params(("id" = Uuid, Path)),
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "The request (also one merged into another)", body = CoordRequestDto),
        (status = 404, description = "Unknown request (coordination-request-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_request(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
) -> ApiResult<Json<CoordRequestDto>> {
    let id = parse_id(&raw)?;
    core.coord()
        .fetch(id)
        .await
        .map(Json)
        .map_err(|error| problem(&error))
}

/// A peer reports that it is ready for, or declines, a coordination request.
#[utoipa::path(post, path = "/coordination/requests/{id}/ack", operation_id = "ackCoordinationRequest", tag = "coordination",
    params(("id" = Uuid, Path)),
    security(("bearer" = ["control"])),
    request_body = CoordAckBody,
    responses(
        (status = 200, description = "The request after the acknowledgement", body = CoordRequestDto),
        (status = 404, description = "Unknown request", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Only the leader takes acknowledgements (coordination-not-leader)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn ack_request(
    State(core): State<CoreHandle>,
    principal: Principal,
    Path(raw): Path<String>,
    Json(body): Json<CoordAckBody>,
) -> ApiResult<Json<CoordRequestDto>> {
    let id = parse_id(&raw)?;
    core.coord()
        .ack(&caller(&principal), id, body)
        .map(Json)
        .map_err(|error| problem(&error))
}

/// Cancel a pending dual rig coordination request and release the waiting peers.
#[utoipa::path(post, path = "/coordination/requests/{id}/cancel", operation_id = "cancelCoordinationRequest", tag = "coordination",
    params(("id" = Uuid, Path)),
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Peers were released, then the request ended cancelled", body = CoordRequestDto),
        (status = 404, description = "Unknown request", body = Problem, content_type = "application/problem+json")
    )
)]
async fn cancel_request(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
) -> ApiResult<Json<CoordRequestDto>> {
    let id = parse_id(&raw)?;
    core.coord()
        .cancel(id)
        .await
        .map(Json)
        .map_err(|error| problem(&error))
}

/// Hold back group actions for a while, for example during autofocus on one rig.
#[utoipa::path(post, path = "/coordination/holds", operation_id = "createCoordinationHold", tag = "coordination",
    security(("bearer" = ["control"])),
    request_body = HoldBody,
    responses(
        (status = 201, description = "Hold created", body = HoldDto),
        (status = 409, description = "No coordination group", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "ttlS outside 1..=600 (pointer /ttlS, coordination-hold-ttl)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_hold(
    State(core): State<CoreHandle>,
    principal: Principal,
    Json(body): Json<HoldBody>,
) -> ApiResult<(StatusCode, Json<HoldDto>)> {
    let hold = core
        .coord()
        .create_hold(caller(&principal), body)
        .await
        .map_err(|error| problem(&error))?;
    Ok((StatusCode::CREATED, Json(hold)))
}

/// Release a coordination hold.
#[utoipa::path(delete, path = "/coordination/holds/{id}", operation_id = "deleteCoordinationHold", tag = "coordination",
    params(("id" = Uuid, Path)),
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Hold released"),
        (status = 404, description = "Unknown or expired hold (coordination-hold-not-found)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn delete_hold(
    State(core): State<CoreHandle>,
    Path(raw): Path<String>,
) -> ApiResult<StatusCode> {
    let id = Uuid::parse_str(&raw).map_err(|_| problem(&CoordError::HoldNotFound(Uuid::nil())))?;
    core.coord()
        .release_hold(id)
        .await
        .map_err(|error| problem(&error))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Query of `GET /coordination/history`.
#[derive(Debug, Default, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct HistoryQuery {
    /// Number of requests and motion windows, 1 to 256 (default 64).
    limit: Option<u32>,
}

/// Finished coordination requests and recent mount motion windows of the leader.
#[utoipa::path(get, path = "/coordination/history", operation_id = "getCoordinationHistory", tag = "coordination",
    params(HistoryQuery),
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Finished requests (newest first) and mount motion windows", body = CoordHistoryDto),
        (status = 422, description = "limit outside 1..=256", body = Problem, content_type = "application/problem+json")
    )
)]
async fn history(
    State(core): State<CoreHandle>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult<Json<CoordHistoryDto>> {
    let limit = match query.limit {
        None => HISTORY_DEFAULT,
        Some(limit) if (1..=HISTORY_MAX as u32).contains(&limit) => limit as usize,
        Some(_) => {
            return Err(ApiProblem::validation_one(
                "/limit",
                "limit must be between 1 and 256",
            ));
        }
    };
    Ok(Json(core.coord().history(limit)))
}

/// Follower rig keep-alive that joins the group and keeps the link up.
#[utoipa::path(post, path = "/coordination/peers/heartbeat", operation_id = "coordinationHeartbeat", tag = "coordination",
    security(("bearer" = ["control"])),
    request_body = PeerHeartbeat,
    responses(
        (status = 200, description = "The leader's identity, session and policies", body = PeerHeartbeatReply),
        (status = 403, description = "The token does not belong to the instance in the body", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Only the leader answers heartbeats (coordination-not-leader)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn heartbeat(
    State(core): State<CoreHandle>,
    principal: Principal,
    Json(body): Json<PeerHeartbeat>,
) -> ApiResult<Json<PeerHeartbeatReply>> {
    core.coord()
        .heartbeat(&caller(&principal), &body)
        .map(Json)
        .map_err(|error| problem(&error))
}

/// Create the access token that a follower rig uses to connect to this leader.
#[utoipa::path(post, path = "/coordination/peer-tokens", operation_id = "createCoordinationPeerToken", tag = "coordination",
    security(("bearer" = ["admin"])),
    request_body = PeerTokenBody,
    responses(
        (status = 201, description = "The control token peer-<instance>; the plaintext is shown once", body = PeerTokenDto),
        (status = 409, description = "Not a leader, or a token for this instance exists (coordination-peer-token-exists)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Unusable instance name (pointer /instance)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_peer_token(
    State(core): State<CoreHandle>,
    Json(body): Json<PeerTokenBody>,
) -> ApiResult<(StatusCode, Json<PeerTokenDto>)> {
    let coord = core.coord().clone();
    let instance = body.instance;
    let result = tokio::task::spawn_blocking(move || coord.issue_peer_token(&instance))
        .await
        .map_err(|error| {
            tracing::error!(%error, "peer token task failed");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        })?;
    match result {
        Ok(token) => Ok((StatusCode::CREATED, Json(token))),
        Err(CoordError::Invalid(message)) => Err(ApiProblem::validation_one("/instance", message)),
        Err(error) => Err(problem(&error)),
    }
}
