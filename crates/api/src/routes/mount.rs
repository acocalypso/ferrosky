// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mount commands and their job responses.

use super::catalog::{horizon_at, site_model};
use super::devices::not_connected;
use crate::extract::{Json, PreferWait};
use crate::map::devices::{mount_state, pulse_direction};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_app::jobs::ResourceId;
use ferrosky_astrometry::Astrometry;
use ferrosky_core::{
    coords::{Epoch, Equatorial, Horizontal},
    kind::DeviceKind,
    units::Angle,
};
use ferrosky_equipment::{MountHandle, SlewTarget, TrackingMode};
use ferrosky_proto::{
    AltAzDto, Coordinates, DeviceStateDto, EpochDto, Job, MountCapabilitiesDto, MountStateDto,
    MountStatusDto, MountTimeAndSiteRequest, MountTimeAndSiteResult, Problem, ProblemCode,
    PulseRequest, Scope, SlewRequest, SyncRequest, TrackingModeDto, TrackingOffsetDto,
    TrackingRequest,
};
use std::time::{Duration, Instant};

pub(super) fn mount(core: &CoreHandle) -> ApiResult<MountHandle> {
    core.equipment()
        .mount()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::Mount))
}

pub(super) fn equatorial(position: &Coordinates, pointer: &str) -> ApiResult<Equatorial> {
    if !(0.0..360.0).contains(&position.ra_deg) {
        return Err(ApiProblem::validation_one(
            &format!("{pointer}/raDeg"),
            "right ascension must be in [0, 360) degrees",
        ));
    }
    if !(-90.0..=90.0).contains(&position.dec_deg) {
        return Err(ApiProblem::validation_one(
            &format!("{pointer}/decDeg"),
            "declination must be in [-90, 90] degrees",
        ));
    }
    Ok(Equatorial {
        ra: Angle::from_deg(position.ra_deg),
        dec: Angle::from_deg(position.dec_deg),
        epoch: match position.epoch {
            EpochDto::J2000 => Epoch::J2000,
            EpochDto::Jnow => Epoch::JNow,
        },
    })
}

fn horizontal(position: &AltAzDto) -> ApiResult<Horizontal> {
    if !(-90.0..=90.0).contains(&position.alt_deg) {
        return Err(ApiProblem::validation_one(
            "/altAz/altDeg",
            "altitude must be in [-90, 90] degrees",
        ));
    }
    if !(0.0..360.0).contains(&position.az_deg) {
        return Err(ApiProblem::validation_one(
            "/altAz/azDeg",
            "azimuth must be in [0, 360) degrees",
        ));
    }
    Ok(Horizontal {
        alt: Angle::from_deg(position.alt_deg),
        az: Angle::from_deg(position.az_deg),
    })
}

pub(super) fn reject_parked(handle: &MountHandle) -> ApiResult<()> {
    if handle.state().status.is_some_and(|status| status.at_park) {
        return Err(
            ApiProblem::new(ProblemCode::InvalidState, "mount is parked")
                .with_reason("mount-parked", &[]),
        );
    }
    Ok(())
}

/// Start a slew, replacing any slew still in progress.
#[utoipa::path(post, path = "/devices/mount/slew", operation_id = "slewMount", tag = "mount",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = SlewRequest,
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Slew accepted", body = Job),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`); with `guard` also a target below the horizon or a running sequence", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid target", body = Problem, content_type = "application/problem+json")
    ))]
async fn slew(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<SlewRequest>,
) -> ApiResult<Response> {
    core.mount_writable()?;
    let target = build_slew_target(&request)?;
    reject_parked(&mount(&core)?)?;
    if request.guard == Some(true) {
        guard_slew(&core, &target)?;
    }
    let job = core.slew_job(target)?;
    Ok(job_response(&core, job, wait).await)
}

/// Refuse a slew that a client should ask about first.
pub(super) fn guard_slew(core: &CoreHandle, target: &SlewTarget) -> ApiResult<()> {
    super::sequence::ensure_idle(core)?;
    above_horizon(core, target)
}

/// Refuse a position below the horizon of the site.
pub(super) fn above_horizon(core: &CoreHandle, target: &SlewTarget) -> ApiResult<()> {
    let profile = core.profiles().active();
    let configured = &profile.settings.site;
    let position = match target {
        SlewTarget::AltAz(position) => *position,
        SlewTarget::Equatorial(position) => {
            Astrometry::from_iers(core.clock().now(), core.iers().map(|v| &**v), None)
                .0
                .to_horizontal(*position, &site_model(configured))
        }
    };
    let limit = horizon_at(configured, position.az);
    if position.alt.deg() >= limit {
        return Ok(());
    }
    Err(
        ApiProblem::new(ProblemCode::InvalidState, "the target is below the horizon").with_reason(
            "slew-below-horizon",
            &[
                ("altitudeDeg", format!("{:.1}", position.alt.deg())),
                ("horizonDeg", format!("{limit:.1}")),
            ],
        ),
    )
}

pub(super) fn build_slew_target(request: &SlewRequest) -> ApiResult<SlewTarget> {
    match (&request.target, &request.alt_az) {
        (Some(position), None) => equatorial(position, "/target").map(SlewTarget::Equatorial),
        (None, Some(position)) => horizontal(position).map(SlewTarget::AltAz),
        _ => Err(ApiProblem::validation_one(
            "",
            "provide exactly one of target and altAz",
        )),
    }
}

/// Synchronize the mount model to the supplied coordinates.
#[utoipa::path(post, path = "/devices/mount/sync", operation_id = "syncMount", tag = "mount",
    security(("bearer" = ["control"])),
    request_body = SyncRequest,
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid target", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Sync is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn sync(
    State(core): State<CoreHandle>,
    Json(request): Json<SyncRequest>,
) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let position = equatorial(&request.target, "/target")?;
    mount(&core)?.sync(position).await?;
    Ok(Json(mount_state(&core)))
}

/// Send the daemon's time and the profile's site to the mount.
#[utoipa::path(post, path = "/devices/mount/time-and-site", operation_id = "setMountTimeAndSite", tag = "mount",
    security(("bearer" = ["control"])),
    request_body = MountTimeAndSiteRequest,
    responses(
        (status = 200, description = "What the mount took. `unsupported` means it keeps the value itself, for example with GPS", body = MountTimeAndSiteResult),
        (status = 409, description = "Mount disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn time_and_site(
    State(core): State<CoreHandle>,
    Json(request): Json<MountTimeAndSiteRequest>,
) -> ApiResult<Json<MountTimeAndSiteResult>> {
    core.mount_writable()?;
    let result = core
        .send_mount_time_and_site(&mount(&core)?, &request)
        .await?;
    Ok(Json(result))
}

/// Park the mount.
#[utoipa::path(post, path = "/devices/mount/park", operation_id = "parkMount", tag = "mount",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Already parked, or finished job when waiting", body = inline(ParkResponse)),
        (status = 202, description = "Park accepted", body = Job),
        (status = 409, description = "Mount disconnected or busy", body = Problem, content_type = "application/problem+json")
    ))]
async fn park(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    core.mount_writable()?;
    if mount(&core)?
        .state()
        .status
        .is_some_and(|status| status.at_park)
    {
        return Ok(Json(mount_state(&core)).into_response());
    }
    let job = core.park_job()?;
    Ok(job_response(&core, job, wait).await)
}

#[derive(utoipa::ToSchema)]
#[serde(untagged)]
#[allow(dead_code)] // Schema of the two distinct 200 responses.
enum ParkResponse {
    State(Box<DeviceStateDto<MountCapabilitiesDto, MountStatusDto>>),
    Job(Box<Job>),
}

/// Unpark the mount.
#[utoipa::path(post, path = "/devices/mount/unpark", operation_id = "unparkMount", tag = "mount",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount disconnected or busy, or the dome is not open (`mount-unpark-shutter-closed`)", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Unpark is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn unpark(State(core): State<CoreHandle>) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let handle = mount(&core)?;
    core.check_unpark()?;
    handle.unpark().await?;
    Ok(Json(mount_state(&core)))
}

/// Find the mount's home position.
#[utoipa::path(post, path = "/devices/mount/home", operation_id = "homeMount", tag = "mount",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Already home, or finished job when waiting", body = inline(ParkResponse)),
        (status = 202, description = "Home accepted", body = Job),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn home(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    core.mount_writable()?;
    let handle = mount(&core)?;
    if handle.state().status.is_some_and(|status| status.at_home) {
        return Ok(Json(mount_state(&core)).into_response());
    }
    reject_parked(&handle)?;
    let job = core.home_job()?;
    Ok(job_response(&core, job, wait).await)
}

/// Flip the mount to the opposite side of the pier.
#[utoipa::path(post, path = "/devices/mount/flip", operation_id = "flipMount", tag = "mount",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished job when waiting (result.flipped)", body = Job),
        (status = 202, description = "Flip accepted", body = Job),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn flip(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    core.mount_writable()?;
    reject_parked(&mount(&core)?)?;
    let job = core.flip_job()?;
    Ok(job_response(&core, job, wait).await)
}

/// Stop mount motion and cancel any queued or running slew.
#[utoipa::path(post, path = "/devices/mount/stop", operation_id = "stopMount", tag = "mount",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount is not connected", body = Problem, content_type = "application/problem+json")
    ))]
async fn stop(State(core): State<CoreHandle>) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let handle = mount(&core)?;
    if let Some(id) = core.jobs().holder(&ResourceId("mount"))
        && core.jobs().get(id).is_some_and(|job| {
            matches!(
                job.kind,
                "mount.slew" | ferrosky_proto::polar::POLAR_ALIGNMENT_KIND
            )
        })
    {
        let _ = core.jobs().cancel(id);
    }
    handle.stop().await?;
    Ok(Json(mount_state(&core)))
}

/// Select the tracking mode or stop tracking.
#[utoipa::path(put, path = "/devices/mount/tracking", operation_id = "setMountTracking", tag = "mount",
    security(("bearer" = ["control"])),
    request_body = TrackingRequest,
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Tracking mode is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn tracking(
    State(core): State<CoreHandle>,
    Json(request): Json<TrackingRequest>,
) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let mode = match request.mode {
        TrackingModeDto::Sidereal => TrackingMode::Sidereal,
        TrackingModeDto::Lunar => TrackingMode::Lunar,
        TrackingModeDto::Solar => TrackingMode::Solar,
        TrackingModeDto::King => TrackingMode::King,
        TrackingModeDto::Stopped => TrackingMode::Stopped,
    };
    mount(&core)?.set_tracking(mode).await?;
    Ok(Json(mount_state(&core)))
}

/// The largest tracking rate offset taken, arcseconds per second (the limit of `OnStepX`; the
/// fastest comets and near-Earth asteroids stay far below it).
const MAX_TRACKING_OFFSET: f64 = 1800.0;

/// Track at a rate on top of sidereal, for a comet or asteroid; zeros stop it. Any change of
/// the tracking mode and a slew to another target stop it too.
#[utoipa::path(put, path = "/devices/mount/tracking-offset", operation_id = "setMountTrackingOffset", tag = "mount",
    security(("bearer" = ["control"])),
    request_body = TrackingOffsetDto,
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A rate is not finite or above 1800 arcsec/s (`mount-tracking-offset-range`)", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "The mount cannot (`mount-tracking-offset-unsupported`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn tracking_offset(
    State(core): State<CoreHandle>,
    Json(request): Json<TrackingOffsetDto>,
) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let (ra, dec) = (request.ra_arcsec_per_s, request.dec_arcsec_per_s);
    for (pointer, rate) in [("/raArcsecPerS", ra), ("/decArcsecPerS", dec)] {
        if !rate.is_finite() || rate.abs() > MAX_TRACKING_OFFSET {
            return Err(ApiProblem::validation_one(
                pointer,
                "tracking rate offsets are limited to 1800 arcseconds per second",
            )
            .with_reason(
                "mount-tracking-offset-range",
                &[("max", format!("{MAX_TRACKING_OFFSET:.0}"))],
            ));
        }
    }
    let handle = mount(&core)?;
    if handle
        .state()
        .capabilities
        .is_some_and(|caps| !caps.can_set_tracking_offset)
    {
        return Err(ApiProblem::new(
            ProblemCode::NotSupported,
            "the mount cannot track at a rate offset",
        )
        .with_reason("mount-tracking-offset-unsupported", &[]));
    }
    if ra != 0.0 || dec != 0.0 {
        reject_parked(&handle)?;
    }
    handle.set_tracking_offset(ra, dec).await?;
    Ok(Json(mount_state(&core)))
}

/// Save the current position as the mount's park position.
#[utoipa::path(post, path = "/devices/mount/park-position", operation_id = "setMountParkPosition", tag = "mount",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Setting the park position is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn park_position(State(core): State<CoreHandle>) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    mount(&core)?.set_park_position().await?;
    Ok(Json(mount_state(&core)))
}

/// Send a guiding pulse and wait for it to finish.
#[utoipa::path(post, path = "/devices/mount/pulse", operation_id = "pulseGuideMount", tag = "mount",
    security(("bearer" = ["control"])),
    request_body = PulseRequest,
    responses(
        (status = 200, description = "Updated mount state", body = DeviceStateDto<MountCapabilitiesDto, MountStatusDto>),
        (status = 409, description = "Mount parked, disconnected, busy or read-only (`peer-read-only`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid pulse duration", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Pulse guiding is unsupported", body = Problem, content_type = "application/problem+json")
    ))]
async fn pulse(
    State(core): State<CoreHandle>,
    Json(request): Json<PulseRequest>,
) -> ApiResult<Json<MountStateDto>> {
    core.mount_writable()?;
    let duration = Duration::try_from_secs_f64(request.duration_s)
        .ok()
        .filter(|duration| !duration.is_zero() && Instant::now().checked_add(*duration).is_some())
        .ok_or_else(|| ApiProblem::validation_one("/durationS", "invalid pulse duration"))?;
    let handle = mount(&core)?;
    reject_parked(&handle)?;
    handle
        .pulse_guide(
            pulse_direction(request.direction),
            duration,
            &core.shutdown_token(),
        )
        .await?;
    Ok(Json(mount_state(&core)))
}

/// Mount command routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/devices/mount/slew" => slew, Scope::Control);
    let table = route!(table, POST "/devices/mount/sync" => sync, Scope::Control);
    let table = route!(table, POST "/devices/mount/time-and-site" => time_and_site, Scope::Control);
    let table = route!(table, POST "/devices/mount/park" => park, Scope::Control);
    let table = route!(table, POST "/devices/mount/unpark" => unpark, Scope::Control);
    let table = route!(table, POST "/devices/mount/home" => home, Scope::Control);
    let table = route!(table, POST "/devices/mount/flip" => flip, Scope::Control);
    let table = route!(table, POST "/devices/mount/stop" => stop, Scope::Control);
    let table = route!(table, PUT "/devices/mount/tracking" => tracking, Scope::Control);
    let table =
        route!(table, PUT "/devices/mount/tracking-offset" => tracking_offset, Scope::Control);
    let table = route!(table, POST "/devices/mount/park-position" => park_position, Scope::Control);
    route!(table, POST "/devices/mount/pulse" => pulse, Scope::Control)
}

/// OpenAPI operations for mount routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    slew,
    sync,
    time_and_site,
    park,
    unpark,
    home,
    flip,
    stop,
    tracking,
    tracking_offset,
    park_position,
    pulse
))]
pub struct Doc;
