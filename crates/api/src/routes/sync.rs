// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! GNSS state, site sync and time sync (`/site/gnss`, `/site/sync`, `/system/time/sync`,
//! API.md section 18).

use axum::extract::State;
use axum::response::Response;
use ferrosky_app::{CoreHandle, SiteSyncError, TimeSyncFailure};
use ferrosky_proto::{
    GnssFixQuality, GnssStateDto, GnssStateKind, Problem, ProblemCode, Scope, SiteSyncRequest,
    SiteSyncResult, SiteSyncSource, TimeSyncRequest, TimeSyncResult, ValidationErrorItem,
};
use utoipa::OpenApi;

use crate::extract::{Json, PreferWait};
use crate::map::profile::problem as profile_problem;
use crate::server::{RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};

/// GNSS and sync operations.
#[derive(OpenApi)]
#[openapi(
    paths(get_gnss, sync_site, sync_time),
    components(schemas(
        GnssStateKind,
        GnssFixQuality,
        SiteSyncSource,
        SiteSyncRequest,
        SiteSyncResult,
        ferrosky_proto::TimeClockSource,
        ferrosky_proto::TimeSyncSource,
        ferrosky_proto::TimeSyncMode,
        ferrosky_proto::TimeSyncApplied,
        TimeSyncRequest,
        TimeSyncResult
    ))
)]
pub struct Doc;

/// Register the GNSS and sync routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = route!(RouteTable::new(), GET "/site/gnss" => get_gnss, Scope::Read);
    let t = route!(t, POST "/site/sync" => sync_site, Scope::Admin);
    route!(t, POST "/system/time/sync" => sync_time, Scope::Admin)
}

/// GNSS (GPS) receiver status and position fix.
#[utoipa::path(get, path = "/site/gnss", operation_id = "getGnssState", tag = "site",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "State of the GNSS service with the newest fix and its age", body = GnssStateDto))
)]
async fn get_gnss(State(core): State<CoreHandle>) -> Json<GnssStateDto> {
    Json(core.gnss().state())
}

fn site_sync_problem(error: SiteSyncError) -> ApiProblem {
    match error {
        SiteSyncError::Invalid(violations) => ApiProblem::validation(
            violations
                .into_iter()
                .map(|v| ValidationErrorItem {
                    pointer: v.pointer,
                    message: v.message,
                })
                .collect(),
        ),
        SiteSyncError::FarMove {
            distance_km,
            limit_km,
        } => ApiProblem::new(
            ProblemCode::InvalidState,
            format!(
                "the new site is {distance_km:.1} km from the current one (limit {limit_km:.1} km); \
                 repeat the request with confirm"
            ),
        )
        .with_reason(
            "site-far-move-unconfirmed",
            &[
                ("distanceKm", format!("{distance_km:.1}")),
                ("limitKm", format!("{limit_km:.1}")),
            ],
        )
        .with("distanceKm", distance_km)
        .with("confirmDistanceKm", limit_km),
        SiteSyncError::GnssNotConfigured => ApiProblem::new(
            ProblemCode::InvalidState,
            "no GNSS receiver is configured in the active profile",
        )
        .with_reason("gnss-not-configured", &[]),
        SiteSyncError::PlanetariumNotConfigured => ApiProblem::new(
            ProblemCode::InvalidState,
            "no planetarium program is configured and the request names none",
        )
        .with_reason("planetarium-not-configured", &[]),
        SiteSyncError::MountNoSite => ApiProblem::new(
            ProblemCode::InvalidState,
            "no connected mount knows its site",
        )
        .with_reason("mount-no-site", &[]),
        SiteSyncError::Profile(error) => profile_problem(&error),
        SiteSyncError::Job(error) => ApiProblem::from(&error),
    }
}

/// Set the site location from GNSS, the mount, a planetarium or the client device.
#[utoipa::path(post, path = "/site/sync", operation_id = "syncSite", tag = "site",
    security(("bearer" = ["admin"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N")),
    request_body = SiteSyncRequest,
    responses(
        (status = 202, description = "Job `site.sync`; its result is a SiteSyncResult. With source gnss it waits up to `timeoutS` for a fix and fails with reason `gnss-no-fix`; with source planetarium it reads the site of the program and can fail with `planetarium-unreachable`, `planetarium-timeout` or `planetarium-bad-answer`", body = ferrosky_proto::Job),
        (status = 409, description = "`site-far-move-unconfirmed` (with `distanceKm`) or `gnss-not-configured` or `planetarium-not-configured`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid position or timeout", body = Problem, content_type = "application/problem+json")
    )
)]
async fn sync_site(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<SiteSyncRequest>,
) -> ApiResult<Response> {
    let job = core.site_sync_job(request).map_err(site_sync_problem)?;
    Ok(job_response(&core, job, wait).await)
}

fn time_sync_problem(error: TimeSyncFailure) -> ApiProblem {
    match error {
        TimeSyncFailure::Invalid(pointer, message) => ApiProblem::validation_one(pointer, message),
        TimeSyncFailure::Busy => ApiProblem::new(
            ProblemCode::InvalidState,
            "an exposure or a sequence is running; repeat with force to sync anyway",
        )
        .with_reason("time-sync-busy", &[]),
        TimeSyncFailure::GnssNotConfigured => ApiProblem::new(
            ProblemCode::InvalidState,
            "no GNSS receiver is configured in the active profile",
        )
        .with_reason("gnss-not-configured", &[]),
        TimeSyncFailure::GnssNoFix => ApiProblem::new(
            ProblemCode::InvalidState,
            "the GNSS receiver has no current fix",
        )
        .with_reason("gnss-no-fix", &[]),
        TimeSyncFailure::GnssNoTime => ApiProblem::new(
            ProblemCode::InvalidState,
            "the GNSS fix carries no satellite date",
        )
        .with_reason("gnss-no-time", &[]),
        TimeSyncFailure::MountNoTime => ApiProblem::new(
            ProblemCode::InvalidState,
            "no connected mount reports a time",
        )
        .with_reason("mount-no-time", &[]),
        TimeSyncFailure::NotPermitted(word) => ApiProblem::new(
            ProblemCode::Forbidden,
            format!("the host clock cannot be set ({word}); use mode offset or auto"),
        )
        .with_reason("clock-set-not-permitted", &[("detail", word.to_owned())]),
    }
}

/// Synchronize the server clock from the client, GNSS or the mount.
///
/// Refused while an exposure or a sequence is running, unless forced.
#[utoipa::path(post, path = "/system/time/sync", operation_id = "syncTime", tag = "system",
    security(("bearer" = ["admin"])),
    request_body = TimeSyncRequest,
    responses(
        (status = 200, description = "What changed; a difference below `[time] minOffsetS` changes nothing (`applied: none`)", body = TimeSyncResult),
        (status = 403, description = "Mode host and the host clock cannot be set (`clock-set-not-permitted`)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`time-sync-busy`, `gnss-no-fix`, `gnss-no-time`, `mount-no-time` or `gnss-not-configured`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Missing or implausible `utc`", body = Problem, content_type = "application/problem+json")
    )
)]
async fn sync_time(
    State(core): State<CoreHandle>,
    Json(request): Json<TimeSyncRequest>,
) -> ApiResult<Json<TimeSyncResult>> {
    core.sync_time(&request)
        .await
        .map(Json)
        .map_err(time_sync_problem)
}
