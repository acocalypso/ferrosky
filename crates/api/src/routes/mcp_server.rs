// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The switch of the MCP server.

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_app::mcp::McpChoice;
use ferrosky_proto::{McpServerDto, McpServerRequest, ProblemCode, Scope};
use utoipa::OpenApi;

use crate::extract::Json;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// MCP server operations.
#[derive(OpenApi)]
#[openapi(paths(mcp_server, set_mcp_server))]
pub struct Doc;

/// Register the routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/system/mcp" => mcp_server, Scope::Read);
    route!(table, PUT "/system/mcp" => set_mcp_server, Scope::Admin)
}

fn describe(choice: McpChoice) -> Json<McpServerDto> {
    let available = cfg!(feature = "mcp");
    Json(McpServerDto {
        available,
        enabled: available && choice.enabled,
        tokenless_scope: choice.tokenless_scope,
        toolsets: choice.toolsets,
    })
}

/// State of the MCP server for AI programs.
#[utoipa::path(get, path = "/system/mcp", responses((status = 200, body = McpServerDto)),
    security(("bearer" = ["read"]))
)]
async fn mcp_server(State(core): State<CoreHandle>) -> Json<McpServerDto> {
    describe(core.mcp().choice())
}

/// Change the MCP server. Takes effect at once and is kept over a restart. Switching it off or
/// changing the toolsets ends the open MCP sessions; a client connects again by itself.
#[utoipa::path(put, path = "/system/mcp", request_body = McpServerRequest,
    responses((status = 200, body = McpServerDto)),
    security(("bearer" = ["admin"]))
)]
async fn set_mcp_server(
    State(core): State<CoreHandle>,
    Json(request): Json<McpServerRequest>,
) -> ApiResult<Json<McpServerDto>> {
    let choice = core
        .mcp()
        .update(|choice| {
            if let Some(enabled) = request.enabled {
                choice.enabled = enabled;
            }
            if let Some(scope) = request.tokenless_scope {
                choice.tokenless_scope = scope;
            }
            if let Some(toolsets) = request.toolsets {
                choice.toolsets = toolsets;
            }
        })
        .await
        .map_err(|error| {
            tracing::error!(%error, "MCP switch failed");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        })?;
    tracing::info!(?choice, "MCP server changed");
    Ok(describe(choice))
}
