// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observatory equipment operations and cached state.

use super::devices::not_connected;
use crate::extract::{Json, Path, PreferWait};
use crate::map::aux_devices;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::{extract::State, response::Response};
use ferrosky_app::{CoreHandle, dome_follow::FollowError, jobs::JobSnapshot};
use ferrosky_core::{CancellationToken, error::ErrorKind, kind::DeviceKind};
use ferrosky_equipment::{DomeHandle, FlatDeviceHandle, RotatorHandle, SwitchHandle};
use ferrosky_proto::{
    AngleRequest, AzimuthRequest, BrightnessRequest, DeviceStateDto, DomeCapabilitiesDto,
    DomeFollowingRequest, DomeStateDto, DomeStatusDto, FlatDeviceCapabilitiesDto,
    FlatDeviceStateDto, FlatDeviceStatusDto, Job, LightRequest, Problem, ProblemCode,
    ReverseRequest, RotatorCapabilitiesDto, RotatorStateDto, RotatorStatusDto,
    SafetyMonitorCapabilitiesDto, SafetyMonitorStateDto, SafetyMonitorStatusDto, Scope,
    SwitchCapabilitiesDto, SwitchStateDto, SwitchStatusDto, SwitchValueRequest,
    WeatherCapabilitiesDto, WeatherStateDto, WeatherStatusDto,
};

fn require_capability(supported: bool, operation: &str) -> ApiResult<()> {
    if supported {
        Ok(())
    } else {
        Err(unsupported(operation))
    }
}

fn unsupported(operation: &str) -> ApiProblem {
    ApiProblem::new(
        ProblemCode::NotSupported,
        format!("{operation} is unsupported"),
    )
    .with_reason(
        "aux-operation-unsupported",
        &[("operation", operation.to_owned())],
    )
}

fn validate_angle(degrees: f64, pointer: &str) -> ApiResult<()> {
    if (0.0..360.0).contains(&degrees) {
        Ok(())
    } else {
        Err(ApiProblem::validation_one(
            pointer,
            "must be in [0, 360) degrees",
        ))
    }
}

fn rotator(core: &CoreHandle) -> ApiResult<RotatorHandle> {
    core.equipment()
        .rotator()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::Rotator))
}

fn dome(core: &CoreHandle) -> ApiResult<DomeHandle> {
    core.equipment()
        .dome()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::Dome))
}

pub(super) fn flat_device(core: &CoreHandle) -> ApiResult<FlatDeviceHandle> {
    core.equipment()
        .flat_device()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::FlatDevice))
}

pub(super) fn switch(core: &CoreHandle) -> ApiResult<SwitchHandle> {
    core.equipment()
        .switch()
        .filter(|handle| handle.is_connected())
        .ok_or_else(|| not_connected(DeviceKind::Switch))
}

/// Read the latest rotator snapshot.
#[utoipa::path(get, path = "/devices/rotator/state", operation_id = "getRotatorState", tag = "rotator",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<RotatorCapabilitiesDto, RotatorStatusDto>))
)]
async fn rotator_state(State(core): State<CoreHandle>) -> Json<RotatorStateDto> {
    Json(aux_devices::rotator_state(&core))
}

/// Read the latest dome snapshot.
#[utoipa::path(get, path = "/devices/dome/state", operation_id = "getDomeState", tag = "dome",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<DomeCapabilitiesDto, DomeStatusDto>))
)]
async fn dome_state(State(core): State<CoreHandle>) -> Json<DomeStateDto> {
    Json(aux_devices::dome_state(&core))
}

/// Read the latest flat device snapshot.
#[utoipa::path(get, path = "/devices/flat-device/state", operation_id = "getFlatDeviceState", tag = "flat-device",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<FlatDeviceCapabilitiesDto, FlatDeviceStatusDto>))
)]
async fn flat_device_state(State(core): State<CoreHandle>) -> Json<FlatDeviceStateDto> {
    Json(aux_devices::flat_device_state(&core))
}

/// Read the latest switch snapshot.
#[utoipa::path(get, path = "/devices/switch/state", operation_id = "getSwitchState", tag = "switch",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<SwitchCapabilitiesDto, SwitchStatusDto>))
)]
async fn switch_state(State(core): State<CoreHandle>) -> Json<SwitchStateDto> {
    Json(aux_devices::switch_state(&core))
}

/// Read the latest weather snapshot.
#[utoipa::path(get, path = "/devices/weather/state", operation_id = "getWeatherState", tag = "weather",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<WeatherCapabilitiesDto, WeatherStatusDto>))
)]
async fn weather_state(State(core): State<CoreHandle>) -> Json<WeatherStateDto> {
    Json(aux_devices::weather_state(&core))
}

/// Read the latest safety monitor snapshot.
#[utoipa::path(get, path = "/devices/safety-monitor/state", operation_id = "getSafetyMonitorState", tag = "safety-monitor",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Last published equipment snapshot", body = DeviceStateDto<SafetyMonitorCapabilitiesDto, SafetyMonitorStatusDto>))
)]
async fn safety_monitor_state(State(core): State<CoreHandle>) -> Json<SafetyMonitorStateDto> {
    Json(aux_devices::safety_monitor_state(&core))
}

/// Rotate the camera rotator to an angle.
#[utoipa::path(post, path = "/devices/rotator/move", operation_id = "moveRotator", tag = "rotator",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = AngleRequest,
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn move_rotator(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<AngleRequest>,
) -> ApiResult<Response> {
    let handle = rotator(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_move),
        "rotator move",
    )?;
    validate_angle(request.angle_deg, "/angleDeg")?;
    let angle_deg = core.rotator_target(&handle, request.angle_deg, false);
    let job = core.equipment_motion_job(
        DeviceKind::Rotator,
        "rotator.move",
        move |token| async move { handle.move_to(angle_deg, &token).await },
    )?;
    Ok(job_response(&core, job, wait).await)
}

/// Rotate the camera rotator to a mechanical angle, ignoring the sync offset.
#[utoipa::path(post, path = "/devices/rotator/move-mechanical", operation_id = "moveRotatorMechanical", tag = "rotator",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = AngleRequest,
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn move_rotator_mechanical(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<AngleRequest>,
) -> ApiResult<Response> {
    let job = rotator_mechanical_job(&core, request)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn rotator_mechanical_job(
    core: &CoreHandle,
    request: AngleRequest,
) -> ApiResult<JobSnapshot> {
    let handle = rotator(core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_move_mechanical),
        "rotator mechanical move",
    )?;
    validate_angle(request.angle_deg, "/angleDeg")?;
    let angle_deg = core.rotator_target(&handle, request.angle_deg, true);
    Ok(core.equipment_motion_job(
        DeviceKind::Rotator,
        "rotator.move-mechanical",
        move |token| async move { handle.move_mechanical(angle_deg, &token).await },
    )?)
}

/// Tell the rotator which position angle it is currently at (sync).
#[utoipa::path(post, path = "/devices/rotator/sync", operation_id = "syncRotator", tag = "rotator",
    security(("bearer" = ["control"])),
    request_body = AngleRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<RotatorCapabilitiesDto, RotatorStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn sync_rotator(
    State(core): State<CoreHandle>,
    Json(request): Json<AngleRequest>,
) -> ApiResult<Json<RotatorStateDto>> {
    let handle = rotator(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_sync),
        "rotator sync",
    )?;
    validate_angle(request.angle_deg, "/angleDeg")?;
    handle.sync(request.angle_deg).await?;
    Ok(Json(aux_devices::rotator_state(&core)))
}

/// Stop the rotator.
#[utoipa::path(post, path = "/devices/rotator/halt", operation_id = "haltRotator", tag = "rotator",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<RotatorCapabilitiesDto, RotatorStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn halt_rotator(State(core): State<CoreHandle>) -> ApiResult<Json<RotatorStateDto>> {
    let handle = rotator(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_halt),
        "rotator halt",
    )?;
    handle.halt().await?;
    Ok(Json(aux_devices::rotator_state(&core)))
}

/// Reverse the rotation direction of the rotator.
#[utoipa::path(put, path = "/devices/rotator/reverse", operation_id = "setRotatorReverse", tag = "rotator",
    security(("bearer" = ["control"])),
    request_body = ReverseRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<RotatorCapabilitiesDto, RotatorStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn reverse_rotator(
    State(core): State<CoreHandle>,
    Json(request): Json<ReverseRequest>,
) -> ApiResult<Json<RotatorStateDto>> {
    let handle = rotator(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_reverse),
        "rotator direction",
    )?;
    handle.set_reverse(request.reversed).await?;
    Ok(Json(aux_devices::rotator_state(&core)))
}

/// Open the dome shutter or roof.
#[utoipa::path(post, path = "/devices/dome/shutter/open", operation_id = "openDomeShutter", tag = "dome",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy, or an interlock refuses (`dome-open-unsafe`, `dome-open-without-safety-monitor`, `dome-mount-not-parked`, `dome-mount-not-connected`)", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn open_shutter(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = dome_job(&core, DomeMotion::Open)?;
    Ok(job_response(&core, job, wait).await)
}

/// Close the dome shutter or roof.
#[utoipa::path(post, path = "/devices/dome/shutter/close", operation_id = "closeDomeShutter", tag = "dome",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy, or an interlock refuses (`dome-mount-not-parked`, `dome-mount-not-connected`)", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn close_shutter(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = dome_job(&core, DomeMotion::Close)?;
    core.note_closed_by_person();
    Ok(job_response(&core, job, wait).await)
}

/// Rotate the dome to an azimuth.
#[utoipa::path(post, path = "/devices/dome/slew", operation_id = "slewDome", tag = "dome",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = AzimuthRequest,
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn slew_dome(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<AzimuthRequest>,
) -> ApiResult<Response> {
    let job = dome_job(&core, DomeMotion::Slew(request.azimuth_deg))?;
    Ok(job_response(&core, job, wait).await)
}

/// Keep the dome slit in front of the telescope, or stop doing so.
///
/// Following uses the dome geometry of the profile and rests while the mount or the dome is
/// parked, while something else moves them and while the safety monitor does not report safe.
/// It ends when the profile changes or a device disconnects, and with stopping or securing the
/// observatory. Switching it off waits until the dome stands still.
#[utoipa::path(put, path = "/devices/dome/following", operation_id = "setDomeFollowing", tag = "dome",
    security(("bearer" = ["control"])),
    request_body = DomeFollowingRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<DomeCapabilitiesDto, DomeStatusDto>),
        (status = 409, description = "The mount or the dome is disconnected, or the profile lacks the dome geometry", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "The dome cannot rotate to an azimuth", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_dome_following(
    State(core): State<CoreHandle>,
    Json(request): Json<DomeFollowingRequest>,
) -> ApiResult<Json<DomeStateDto>> {
    let follower = core.dome_follower();
    if request.enabled {
        follower.start_from_park(&core).map_err(follow_problem)?;
    } else if let Err(message) = follower.stop(&core, &CancellationToken::new()).await {
        return Err(ApiProblem::new(ProblemCode::InvalidState, message)
            .with_reason("dome-still-moving", &[]));
    }
    Ok(Json(aux_devices::dome_state(&core)))
}

fn follow_problem(error: FollowError) -> ApiProblem {
    let text = error.to_string();
    match error {
        FollowError::NoMount => not_connected(DeviceKind::Mount),
        FollowError::NoDome => not_connected(DeviceKind::Dome),
        FollowError::CannotSlew => unsupported("dome slew"),
        FollowError::NoGeometry => ApiProblem::new(ProblemCode::InvalidState, text)
            .with_reason("dome-geometry-missing", &[]),
        FollowError::GemAxis => ApiProblem::new(ProblemCode::InvalidState, text)
            .with_reason("dome-geometry-gem-axis", &[]),
        FollowError::NoAlignment | FollowError::Timeout | FollowError::ShuttingDown => {
            ApiProblem::new(ProblemCode::InvalidState, text)
                .with_reason("dome-follow-unavailable", &[])
        }
    }
}

/// Tell the dome which azimuth it is currently at (sync).
#[utoipa::path(post, path = "/devices/dome/sync", operation_id = "syncDome", tag = "dome",
    security(("bearer" = ["control"])),
    request_body = AzimuthRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<DomeCapabilitiesDto, DomeStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn sync_dome(
    State(core): State<CoreHandle>,
    Json(request): Json<AzimuthRequest>,
) -> ApiResult<Json<DomeStateDto>> {
    let handle = dome(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_sync),
        "dome azimuth sync",
    )?;
    validate_angle(request.azimuth_deg, "/azimuthDeg")?;
    handle.sync(request.azimuth_deg).await?;
    Ok(Json(aux_devices::dome_state(&core)))
}

/// Park the dome.
#[utoipa::path(post, path = "/devices/dome/park", operation_id = "parkDome", tag = "dome",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn park_dome(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = dome_job(&core, DomeMotion::Park)?;
    core.note_closed_by_person();
    Ok(job_response(&core, job, wait).await)
}

/// Find the dome home position.
#[utoipa::path(post, path = "/devices/dome/home", operation_id = "homeDome", tag = "dome",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn home_dome(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = dome_job(&core, DomeMotion::Home)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) enum DomeMotion {
    Open,
    Close,
    Slew(f64),
    Park,
    Home,
}

pub(super) fn dome_job(core: &CoreHandle, motion: DomeMotion) -> ApiResult<JobSnapshot> {
    let handle = dome(core)?;
    let caps = handle.state().capabilities;
    let (kind, operation, supported) = match motion {
        DomeMotion::Open => (
            "dome.shutter.open",
            "dome shutter open",
            caps.is_some_and(|c| c.can_set_shutter),
        ),
        DomeMotion::Close => (
            "dome.shutter.close",
            "dome shutter close",
            caps.is_some_and(|c| c.can_set_shutter),
        ),
        DomeMotion::Slew(_) => ("dome.slew", "dome slew", caps.is_some_and(|c| c.can_slew)),
        DomeMotion::Park => ("dome.park", "dome park", caps.is_some_and(|c| c.can_park)),
        DomeMotion::Home => (
            "dome.home",
            "dome home",
            caps.is_some_and(|c| c.can_find_home),
        ),
    };
    require_capability(supported, operation)?;
    if let DomeMotion::Slew(azimuth) = motion {
        validate_angle(azimuth, "/azimuthDeg")?;
    }
    if let DomeMotion::Open | DomeMotion::Close = motion {
        let open = matches!(motion, DomeMotion::Open);
        core.check_shutter(open)?;
        return Ok(core.shutter_job(open)?);
    }
    if let DomeMotion::Park = motion {
        core.check_park_dome()?;
        return Ok(core.park_dome_job()?);
    }
    Ok(
        core.equipment_motion_job(DeviceKind::Dome, kind, move |token| async move {
            match motion {
                // Handled above with their interlocks.
                DomeMotion::Open | DomeMotion::Close | DomeMotion::Park => Ok(()),
                DomeMotion::Slew(azimuth) => handle.slew_to(azimuth, &token).await,
                DomeMotion::Home => handle.find_home(&token).await,
            }
        })?,
    )
}

/// Stop dome motion.
#[utoipa::path(post, path = "/devices/dome/stop", operation_id = "stopDome", tag = "dome",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<DomeCapabilitiesDto, DomeStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn stop_dome(State(core): State<CoreHandle>) -> ApiResult<Json<DomeStateDto>> {
    let handle = dome(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_halt),
        "dome stop",
    )?;
    handle.halt().await?;
    Ok(Json(aux_devices::dome_state(&core)))
}

/// Open the telescope cover (flat panel cap).
#[utoipa::path(post, path = "/devices/flat-device/cover/open", operation_id = "openFlatDeviceCover", tag = "flat-device",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn open_cover(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = cover_job(&core, true)?;
    Ok(job_response(&core, job, wait).await)
}

/// Close the telescope cover (flat panel cap).
#[utoipa::path(post, path = "/devices/flat-device/cover/close", operation_id = "closeFlatDeviceCover", tag = "flat-device",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished motion job when waiting", body = Job),
        (status = 202, description = "Motion job accepted", body = Job),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn close_cover(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = cover_job(&core, false)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn cover_job(core: &CoreHandle, open: bool) -> ApiResult<JobSnapshot> {
    let handle = flat_device(core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_cover),
        if open { "cover open" } else { "cover close" },
    )?;
    Ok(core.equipment_motion_job(
        DeviceKind::FlatDevice,
        if open {
            "flat-device.cover.open"
        } else {
            "flat-device.cover.close"
        },
        move |token| async move {
            if open {
                handle.open_cover(&token).await
            } else {
                handle.close_cover(&token).await
            }
        },
    )?)
}

/// Stop the telescope cover while it moves.
#[utoipa::path(post, path = "/devices/flat-device/cover/halt", operation_id = "haltFlatDeviceCover", tag = "flat-device",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<FlatDeviceCapabilitiesDto, FlatDeviceStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn halt_cover(State(core): State<CoreHandle>) -> ApiResult<Json<FlatDeviceStateDto>> {
    let handle = flat_device(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_halt_cover),
        "cover halt",
    )?;
    handle.halt_cover().await?;
    Ok(Json(aux_devices::flat_device_state(&core)))
}

/// Switch the flat panel light on or off.
#[utoipa::path(put, path = "/devices/flat-device/light", operation_id = "setFlatDeviceLight", tag = "flat-device",
    security(("bearer" = ["control"])),
    request_body = LightRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<FlatDeviceCapabilitiesDto, FlatDeviceStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_light(
    State(core): State<CoreHandle>,
    Json(request): Json<LightRequest>,
) -> ApiResult<Json<FlatDeviceStateDto>> {
    let handle = flat_device(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_light),
        "calibrator power",
    )?;
    handle.set_light(request.enabled).await?;
    Ok(Json(aux_devices::flat_device_state(&core)))
}

/// Set the brightness of the flat panel light.
#[utoipa::path(put, path = "/devices/flat-device/brightness", operation_id = "setFlatDeviceBrightness", tag = "flat-device",
    security(("bearer" = ["control"])),
    request_body = BrightnessRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<FlatDeviceCapabilitiesDto, FlatDeviceStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_brightness(
    State(core): State<CoreHandle>,
    Json(request): Json<BrightnessRequest>,
) -> ApiResult<Json<FlatDeviceStateDto>> {
    let handle = flat_device(&core)?;
    require_capability(
        handle
            .state()
            .capabilities
            .is_some_and(|caps| caps.max_brightness.is_some()),
        "calibrator brightness",
    )?;
    handle
        .set_brightness(request.brightness)
        .await
        .map_err(|error| match error.kind {
            ErrorKind::InvalidArgument => ApiProblem::validation_one("/brightness", error.message),
            _ => ApiProblem::from(error),
        })?;
    Ok(Json(aux_devices::flat_device_state(&core)))
}

/// Set a switch channel, for example a power outlet or dew heater output.
#[utoipa::path(put, path = "/devices/switch/channels/{id}", operation_id = "setSwitchChannel", tag = "switch",
    security(("bearer" = ["control"])),
    params(("id" = String, Path, description = "Stable switch channel ID")),
    request_body = SwitchValueRequest,
    responses(
        (status = 200, description = "Updated equipment snapshot", body = DeviceStateDto<SwitchCapabilitiesDto, SwitchStatusDto>),
        (status = 409, description = "Equipment is disconnected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid request", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_channel(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    Json(request): Json<SwitchValueRequest>,
) -> ApiResult<Json<SwitchStateDto>> {
    let handle = switch(&core)?;
    handle
        .set_channel(&id, request.value)
        .await
        .map_err(|error| match error.kind {
            ErrorKind::InvalidArgument => ApiProblem::validation_one("/value", error.message),
            _ => ApiProblem::from(error),
        })?;
    Ok(Json(aux_devices::switch_state(&core)))
}

/// Observatory equipment routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/devices/rotator/state" => rotator_state, Scope::Read);
    let table = route!(table, GET "/devices/dome/state" => dome_state, Scope::Read);
    let table = route!(table, GET "/devices/flat-device/state" => flat_device_state, Scope::Read);
    let table = route!(table, GET "/devices/switch/state" => switch_state, Scope::Read);
    let table = route!(table, GET "/devices/weather/state" => weather_state, Scope::Read);
    let table =
        route!(table, GET "/devices/safety-monitor/state" => safety_monitor_state, Scope::Read);
    let table = route!(table, POST "/devices/rotator/move" => move_rotator, Scope::Control);
    let table = route!(table, POST "/devices/rotator/move-mechanical" => move_rotator_mechanical, Scope::Control);
    let table = route!(table, POST "/devices/rotator/sync" => sync_rotator, Scope::Control);
    let table = route!(table, POST "/devices/rotator/halt" => halt_rotator, Scope::Control);
    let table = route!(table, PUT "/devices/rotator/reverse" => reverse_rotator, Scope::Control);
    let table = route!(table, POST "/devices/dome/shutter/open" => open_shutter, Scope::Control);
    let table = route!(table, POST "/devices/dome/shutter/close" => close_shutter, Scope::Control);
    let table = route!(table, POST "/devices/dome/slew" => slew_dome, Scope::Control);
    let table = route!(table, POST "/devices/dome/sync" => sync_dome, Scope::Control);
    let table = route!(table, PUT "/devices/dome/following" => set_dome_following, Scope::Control);
    let table = route!(table, POST "/devices/dome/park" => park_dome, Scope::Control);
    let table = route!(table, POST "/devices/dome/home" => home_dome, Scope::Control);
    let table = route!(table, POST "/devices/dome/stop" => stop_dome, Scope::Control);
    let table = route!(table, POST "/devices/flat-device/cover/open" => open_cover, Scope::Control);
    let table =
        route!(table, POST "/devices/flat-device/cover/close" => close_cover, Scope::Control);
    let table = route!(table, POST "/devices/flat-device/cover/halt" => halt_cover, Scope::Control);
    let table = route!(table, PUT "/devices/flat-device/light" => set_light, Scope::Control);
    let table =
        route!(table, PUT "/devices/flat-device/brightness" => set_brightness, Scope::Control);
    route!(table, PUT "/devices/switch/channels/{id}" => set_channel, Scope::Control)
}

/// OpenAPI operations for observatory equipment.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    rotator_state,
    dome_state,
    flat_device_state,
    switch_state,
    weather_state,
    safety_monitor_state,
    move_rotator,
    move_rotator_mechanical,
    sync_rotator,
    halt_rotator,
    reverse_rotator,
    open_shutter,
    close_shutter,
    slew_dome,
    sync_dome,
    set_dome_following,
    park_dome,
    home_dome,
    stop_dome,
    open_cover,
    close_cover,
    halt_cover,
    set_light,
    set_brightness,
    set_channel,
))]
pub struct Doc;
