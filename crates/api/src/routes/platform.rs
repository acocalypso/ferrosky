// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cached metrics, serial interfaces and platform capabilities.

use axum::extract::State;
use ferrosky_app::{CoreHandle, serial_ports, system_metrics};
use ferrosky_proto::{
    Scope,
    platform::{SerialPortsDto, SystemCapabilitiesDto, SystemMetricsDto},
};
use utoipa::OpenApi;

use ferrosky_proto::ProblemCode;

use crate::{ApiProblem, ApiResult, extract::Json, route, server::RouteTable};

/// Platform resource operations.
#[derive(OpenApi)]
#[openapi(paths(metrics, capabilities, ports))]
pub struct Doc;

/// Register the platform resource routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/system/metrics" => metrics, Scope::Read);
    let table = route!(table, GET "/system/capabilities" => capabilities, Scope::Read);
    route!(table, GET "/system/serial-ports" => ports, Scope::Read)
}

/// Computer health: CPU, memory, disk space and temperature of the server.
#[utoipa::path(get, path = "/system/metrics", responses((status = 200, body = SystemMetricsDto)),
    security(("bearer" = ["read"]))
)]
async fn metrics(State(core): State<CoreHandle>) -> ApiResult<Json<SystemMetricsDto>> {
    // Looks whether the folder for images is there.
    let metrics = tokio::task::spawn_blocking(move || core.metrics())
        .await
        .map_err(|_| {
            ApiProblem::new(ProblemCode::Internal, "reading the metrics was interrupted")
        })?;
    Ok(Json(metrics))
}

/// Which optional features this server supports.
#[utoipa::path(get, path = "/system/capabilities", responses((status = 200, body = SystemCapabilitiesDto)),
    security(("bearer" = ["read"]))
)]
async fn capabilities(State(core): State<CoreHandle>) -> Json<SystemCapabilitiesDto> {
    let config = &core.config().api;
    Json(SystemCapabilitiesDto {
        simulator_enabled: core.sim_enabled(),
        practice: core.practising(),
        alpaca_enabled: core.config().alpaca.is_some()
            || !core.profiles().active().settings.alpaca_hosts.is_empty(),
        ascom_enabled: core.config().ascom.enabled,
        tls_enabled: config.tls.is_some(),
        mdns_enabled: config.mdns.enabled,
        system_metrics_supported: system_metrics::SUPPORTED,
        serial_ports_supported: serial_ports::SUPPORTED,
        notification_channels: ferrosky_app::notifications::NotificationService::channel_kinds(),
        gnss_sources: ferrosky_app::gnss::source_kinds(),
        planetarium_sources: ferrosky_app::planetarium::source_kinds(),
        mcp_enabled: cfg!(feature = "mcp") && core.mcp().choice().enabled,
        livestack_available: true,
        plugins_available: true,
        plugin_protocol: ferrosky_proto::plugin::PLUGIN_PROTOCOL,
        host_power: core.host_power_allowed() && ferrosky_app::power::SUPPORTED,
    })
}

/// Serial ports available on the server computer.
#[utoipa::path(get, path = "/system/serial-ports", responses((status = 200, body = SerialPortsDto)),
    security(("bearer" = ["read"]))
)]
async fn ports(State(core): State<CoreHandle>) -> Json<SerialPortsDto> {
    Json(core.platform().serial_ports())
}
