// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Open prompts and answer submissions.

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_app::prompt::{PromptError, PromptKind};
use ferrosky_proto::{Problem, ProblemCode, PromptAnswer, PromptDto, PromptState, Scope};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::auth::{Principal, require};
use crate::extract::{Json, Path};
use crate::map::prompt_dto;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Prompt operations.
#[derive(OpenApi)]
#[openapi(paths(list_prompts, answer_prompt))]
pub struct Doc;

/// Register the prompt routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/prompts" => list_prompts, Scope::Read);
    route!(table, POST "/prompts/{id}/answer" => answer_prompt, Scope::Control)
}

/// Questions that wait for an answer from the user.
#[utoipa::path(get, path = "/prompts", responses((status = 200, body = [PromptDto])),
    security(("bearer" = ["read"]))
)]
async fn list_prompts(State(core): State<CoreHandle>) -> Json<Vec<PromptDto>> {
    Json(
        core.prompts()
            .open()
            .iter()
            .map(|p| prompt_dto(p, PromptState::Open, None))
            .collect(),
    )
}

/// Answer a question that the server asked the user.
#[utoipa::path(post, path = "/prompts/{id}/answer", params(("id" = Uuid, Path)),
    request_body = PromptAnswer,
    responses((status = 200, body = PromptDto),
              (status = 403, body = Problem, content_type = "application/problem+json"),
              (status = 404, body = Problem, content_type = "application/problem+json"),
              (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn answer_prompt(
    State(core): State<CoreHandle>,
    principal: Principal,
    Path(raw): Path<String>,
    Json(req): Json<PromptAnswer>,
) -> ApiResult<Json<PromptDto>> {
    let not_found = || {
        ApiProblem::new(
            ProblemCode::NotFound,
            format!("open prompt {raw} not found"),
        )
        .with_reason("prompt-not-found", &[("id", raw.clone())])
    };
    let id = Uuid::parse_str(&raw).map_err(|_| not_found())?;
    let option = req.option as usize;
    // Installing a plugin needs admin, so granting its permissions does too.
    if core
        .prompts()
        .get(id)
        .is_some_and(|p| matches!(p.kind, PromptKind::PluginPermissions(_)))
    {
        require(Scope::Admin)(&principal)?;
    }
    let prompt = core.prompts().answer(id, option).map_err(|err| match err {
        PromptError::NotFound(_) => not_found(),
        PromptError::InvalidOption { .. } => ApiProblem::validation_one("/option", err.to_string()),
    })?;
    Ok(Json(prompt_dto(
        &prompt,
        PromptState::Answered,
        Some(option),
    )))
}
