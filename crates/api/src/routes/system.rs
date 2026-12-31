// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Daemon information, logs and shutdown.

use axum::{Extension, extract::State, http::StatusCode};
use ferrosky_app::CoreHandle;
use ferrosky_app::power::{HostPower, HostPowerError};
use ferrosky_proto::platform::{PracticeRequest, PrincipalDto};
use ferrosky_proto::{
    API_VERSION, BuildInfo, HealthDto, LogEntryDto, LogLevelDto, LogQuery, Page, Problem,
    ProblemCode, Scope, SystemInfo, SystemTimeDto, Timestamp,
};
use utoipa::OpenApi;

use crate::auth::{Principal, PrincipalKind};
use crate::extract::{Json, Query};
use crate::map::{instance_dto, log_entry_dto, log_level};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route, route_public};

/// System operations.
#[derive(OpenApi)]
#[openapi(paths(
    health,
    info,
    time,
    logs,
    shutdown,
    restart,
    practice,
    host_shutdown,
    host_reboot,
    principal
))]
pub struct Doc;

/// Register the system routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route_public!(RouteTable::new(), GET "/system/health" => health);
    let table = route!(table, GET "/system/info" => info, Scope::Read);
    let table = route!(table, GET "/system/time" => time, Scope::Read);
    let table = route!(table, GET "/system/principal" => principal, Scope::Read);
    let table = route!(table, GET "/system/logs" => logs, Scope::Read);
    let table = route!(table, POST "/system/shutdown" => shutdown, Scope::Admin);
    let table = route!(table, POST "/system/restart" => restart, Scope::Admin);
    let table = route!(table, PUT "/system/practice" => practice, Scope::Admin);
    let table = route!(table, POST "/system/host/shutdown" => host_shutdown, Scope::Admin);
    route!(table, POST "/system/host/reboot" => host_reboot, Scope::Admin)
}

/// Check that the server is running (health check).
#[utoipa::path(get, path = "/system/health", responses((status = 200, body = HealthDto)),
    security(())
)]
async fn health(State(core): State<CoreHandle>) -> Json<HealthDto> {
    Json(HealthDto {
        status: "ok".to_owned(),
        instance_id: Some(core.instance().id),
    })
}

/// Server name, version, API version and features.
#[utoipa::path(get, path = "/system/info", responses((status = 200, body = SystemInfo)),
    security(("bearer" = ["read"]))
)]
async fn info(State(core): State<CoreHandle>) -> Json<SystemInfo> {
    let started_at = core.started_at();
    let uptime = core.uptime_s();
    let mut features = vec!["fits".to_owned()];
    if core.sim_enabled() {
        features.push("sim".to_owned());
    }
    Json(SystemInfo {
        product: "Ferrosky".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        api_version: API_VERSION.to_owned(),
        build: BuildInfo {
            commit: option_env!("FERROSKY_BUILD_COMMIT").map(str::to_owned),
            date: option_env!("FERROSKY_BUILD_DATE").map(str::to_owned),
            profile: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
            .to_owned(),
        },
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        hostname: ferrosky_app::discovery::computer_name(),
        started_at: Timestamp(started_at),
        uptime_s: uptime.max(0.0),
        features,
        data_dir: core.paths().data.to_string_lossy().into_owned(),
        active_profile_id: Some(core.profiles().active().id),
        instance: instance_dto(&core),
    })
}

/// Server time, time zone and clock source.
#[utoipa::path(get, path = "/system/time", responses((status = 200, body = SystemTimeDto)),
    security(("bearer" = ["read"]))
)]
async fn time(State(core): State<CoreHandle>) -> ApiResult<Json<SystemTimeDto>> {
    let utc = core.clock().now();
    let info = core.time().info();
    tokio::task::spawn_blocking(move || {
        let zone = jiff::tz::TimeZone::system();
        Json(SystemTimeDto {
            utc: Timestamp(utc),
            timezone: zone.iana_name().map(str::to_owned),
            utc_offset_s: zone.to_offset(utc).seconds(),
            clock_source: info.clock_source,
            offset_s: info.offset_s,
            last_sync_at: info.last_sync_at.map(Timestamp),
            last_sync_source: info.last_sync_source,
            can_set_host_clock: info.can_set_host_clock,
        })
    })
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "time zone lookup failed");
        ApiProblem::new(ProblemCode::Internal, "internal error")
    })
}

/// Who the daemon takes the caller to be: the token name, the granted scope and how the caller
/// authenticated. Through MCP this shows the scope after the tokenless cap.
#[utoipa::path(get, path = "/system/principal", responses((status = 200, body = PrincipalDto)),
    security(("bearer" = ["read"]))
)]
async fn principal(
    principal: Principal,
    kind: Option<Extension<PrincipalKind>>,
) -> Json<PrincipalDto> {
    Json(PrincipalDto {
        name: principal.name,
        scope: principal.scope,
        kind: kind.map_or(PrincipalKind::Token, |Extension(kind)| kind),
    })
}

/// Recent server log messages.
#[utoipa::path(get, path = "/system/logs",
    params(("level" = Option<LogLevelDto>, Query), ("after" = Option<u64>, Query),
           ("limit" = Option<u32>, Query)),
    responses((status = 200, body = Page<LogEntryDto>), (status = 400, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn logs(
    State(core): State<CoreHandle>,
    Query(q): Query<LogQuery>,
) -> Json<Page<LogEntryDto>> {
    let level = log_level(q.level.unwrap_or(LogLevelDto::Info));
    let (entries, next) = core.log().entries(
        level,
        q.after,
        q.limit.unwrap_or(200).clamp(1, 500) as usize,
    );
    Json(Page {
        items: entries.iter().map(log_entry_dto).collect(),
        next_cursor: next.map(|seq| seq.to_string()),
    })
}

/// Shut down the Ferrosky server program.
#[utoipa::path(post, path = "/system/shutdown", responses((status = 202)),
    security(("bearer" = ["admin"]))
)]
async fn shutdown(State(core): State<CoreHandle>) -> StatusCode {
    core.request_shutdown();
    StatusCode::ACCEPTED
}

/// Restart the Ferrosky server program.
#[utoipa::path(post, path = "/system/restart", responses((status = 202), (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn restart(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.request_restart()?;
    Ok(StatusCode::ACCEPTED)
}

/// Practise with simulated devices, or stop practising. The server program restarts.
#[utoipa::path(put, path = "/system/practice", request_body = PracticeRequest,
    responses((status = 202), (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn practice(
    State(core): State<CoreHandle>,
    Json(request): Json<PracticeRequest>,
) -> ApiResult<StatusCode> {
    core.set_practice(request.enabled)?;
    Ok(StatusCode::ACCEPTED)
}

/// Shut down the computer that runs the server (power off).
#[utoipa::path(post, path = "/system/host/shutdown",
    responses((status = 202), (status = 403, body = Problem, content_type = "application/problem+json"), (status = 501, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn host_shutdown(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    host_power(&core, HostPower::Shutdown).await
}

/// Reboot the computer that runs the server.
#[utoipa::path(post, path = "/system/host/reboot",
    responses((status = 202), (status = 403, body = Problem, content_type = "application/problem+json"), (status = 501, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn host_reboot(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    host_power(&core, HostPower::Reboot).await
}

async fn host_power(core: &CoreHandle, action: HostPower) -> ApiResult<StatusCode> {
    ferrosky_app::power::request(core.config().security.allow_host_power, action)
        .await
        .map_err(|error| match error {
            HostPowerError::Disabled | HostPowerError::Refused => {
                ApiProblem::new(ProblemCode::Forbidden, error.to_string())
                    .with_reason("host-power-refused", &[])
            }
            HostPowerError::NotSupported => {
                ApiProblem::new(ProblemCode::NotSupported, error.to_string())
                    .with_reason("host-power-unsupported", &[])
            }
        })?;
    Ok(StatusCode::ACCEPTED)
}
