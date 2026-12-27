// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera and guide camera controls.

use crate::extract::{Json, OptJson, PreferWait};
use crate::map::{devices::camera_state, images::sensor_type_name};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::response::Response;
use ferrosky_app::{CoreHandle, jobs::JobSnapshot};
use ferrosky_core::{frame::SensorType, kind::DeviceKind};
use ferrosky_equipment::{
    CameraActivity, CameraCaps, CameraConfig, CameraHandle, CameraStatus, RangeCaps,
};
use ferrosky_image::BayerPattern;
use ferrosky_proto::{
    CameraCapabilitiesDto, CameraConfigPatch, CameraStateDto, CameraStateKind, CameraStatusDto,
    CoolingRequest, DeviceStateDto, ExposureInfoDto, Job, NumericCapsDto, Problem, ProblemCode,
    Scope, TemperatureRampDto, Timestamp, WarmingRequest,
};
use std::time::Duration;
use uuid::Uuid;

fn numeric_caps(caps: &RangeCaps) -> NumericCapsDto {
    NumericCapsDto {
        can_set: caps.can_set,
        min: caps.min,
        max: caps.max,
        default: caps.default,
        presets: caps.presets.clone(),
    }
}

/// Map device capabilities to the wire camera state.
#[must_use]
pub fn capabilities_dto(caps: &CameraCaps) -> CameraCapabilitiesDto {
    let (x, y) = caps.bayer_offset;
    CameraCapabilitiesDto {
        width_px: caps.width,
        height_px: caps.height,
        pixel_size_um: (caps.pixel_size_um > 0.0).then_some(caps.pixel_size_um),
        bit_depth: caps.bit_depth,
        sensor_type: match caps.sensor_type {
            SensorType::Monochrome => "mono".to_owned(),
            color => sensor_type_name(color),
        },
        bayer_offset_px: BayerPattern::from_sensor(caps.sensor_type, caps.bayer_offset)
            .map(|_| [u32::from(x), u32::from(y)]),
        max_bin: u32::from(caps.max_bin),
        binning_modes: caps.binning_modes.iter().copied().map(u32::from).collect(),
        has_shutter: caps.has_shutter,
        can_set_temperature: caps.can_set_temperature,
        has_dew_heater: caps.has_dew_heater,
        gain: numeric_caps(&caps.gain),
        offset: numeric_caps(&caps.offset),
        usb_limit: numeric_caps(&caps.usb_limit),
        readout_modes: caps.readout_modes.clone(),
        exposure_min_s: caps.exposure_min_s,
        exposure_max_s: caps.exposure_max_s,
        electrons_per_adu: (caps.electrons_per_adu > 0.0).then_some(caps.electrons_per_adu),
        can_subframe: caps.can_subframe,
        can_pulse_guide: caps.can_pulse_guide,
        sensor_name: (!caps.sensor_name.is_empty()).then(|| caps.sensor_name.clone()),
    }
}

/// Map actor readings and attach the owning capture job if there is an exposure.
#[must_use]
pub fn status_dto(status: &CameraStatus, job_id: Option<Uuid>) -> CameraStatusDto {
    CameraStatusDto {
        state: match status.state {
            CameraActivity::Idle => CameraStateKind::Idle,
            CameraActivity::Exposing => CameraStateKind::Exposing,
            CameraActivity::Reading => CameraStateKind::Reading,
            CameraActivity::Error => CameraStateKind::Error,
        },
        temperature_c: status.temperature_c,
        cooler_on: Some(status.cooler_on),
        cooler_power_pct: status.cooler_power_pct,
        target_temperature_c: status.target_temperature_c,
        at_target_temperature: Some(status.at_target_temperature),
        temperature_ramp: TemperatureRampDto {
            active: status.temperature_ramp.active,
            target_c: status.temperature_ramp.target_c,
            ends_at: status.temperature_ramp.ends_at.map(Timestamp),
        },
        gain: status.gain,
        offset: status.offset,
        usb_limit: status.usb_limit,
        binning: u32::from(status.binning),
        readout_mode: status
            .readout_mode
            .and_then(|mode| i32::try_from(mode).ok()),
        dew_heater_on: Some(status.dew_heater_on),
        battery_pct: status.battery_pct,
        exposure: status.exposure.as_ref().map(|exposure| ExposureInfoDto {
            started_at: Timestamp(exposure.started_at),
            duration_s: exposure.duration.as_secs_f64(),
            ends_at: Timestamp(exposure.ends_at),
            job_id,
        }),
    }
}

/// Resolve a connected camera slot for a camera operation.
pub(super) fn connected_camera(core: &CoreHandle, kind: DeviceKind) -> ApiResult<CameraHandle> {
    let equipment = core.equipment();
    let camera = if kind == DeviceKind::GuideCamera {
        equipment.guide_camera()
    } else {
        equipment.camera()
    };
    camera
        .filter(|camera| camera.is_connected())
        .ok_or_else(|| {
            ApiProblem::new(
                ProblemCode::NotConnected,
                format!("{} is not connected", kind.api_path()),
            )
            .with_reason(
                "no-device-connected",
                &[("device", kind.api_path().to_owned())],
            )
        })
}

fn checked_range(setting: Option<i32>, caps: &RangeCaps, pointer: &str) -> ApiResult<Option<i32>> {
    if let Some(value) = setting {
        check_supported(caps.can_set, pointer.trim_start_matches('/'))?;
        if !(caps.min..=caps.max).contains(&value) {
            return Err(ApiProblem::validation_one(
                pointer,
                format!("must be in {}..={}", caps.min, caps.max),
            ));
        }
    }
    Ok(setting)
}

fn check_supported(supported: bool, setting: &str) -> ApiResult<()> {
    if supported {
        Ok(())
    } else {
        Err(ApiProblem::new(
            ProblemCode::NotSupported,
            format!("{setting} is not supported"),
        )
        .with_reason(
            "camera-setting-unsupported",
            &[("setting", setting.to_owned())],
        ))
    }
}

fn device_config(patch: &CameraConfigPatch, caps: &CameraCaps) -> ApiResult<CameraConfig> {
    let gain = checked_range(patch.gain, &caps.gain, "/gain")?;
    let offset = checked_range(patch.offset, &caps.offset, "/offset")?;
    let binning = patch
        .binning
        .map(|bin| {
            u8::try_from(bin)
                .ok()
                .filter(|bin| caps.binning_modes.contains(bin))
                .ok_or_else(|| ApiProblem::validation_one("/binning", "unsupported binning factor"))
        })
        .transpose()?;
    let readout_mode = patch
        .readout_mode
        .map(|mode| {
            check_supported(!caps.readout_modes.is_empty(), "readoutMode")?;
            let index = usize::try_from(mode)
                .ok()
                .filter(|&index| index < caps.readout_modes.len())
                .ok_or_else(|| {
                    ApiProblem::validation_one("/readoutMode", "unknown readout mode")
                })?;
            u32::try_from(index)
                .map_err(|_| ApiProblem::validation_one("/readoutMode", "unknown readout mode"))
        })
        .transpose()?;
    let usb_limit = checked_range(patch.usb_limit, &caps.usb_limit, "/usbLimit")?;
    check_supported(
        patch.dew_heater_on.is_none() || caps.has_dew_heater,
        "dewHeaterOn",
    )?;
    check_supported(
        patch.cooler_on.is_none() || caps.can_set_temperature,
        "coolerOn",
    )?;

    Ok(CameraConfig {
        gain,
        offset,
        binning,
        readout_mode,
        usb_limit,
        dew_heater_on: patch.dew_heater_on,
        cooler_on: patch.cooler_on,
        image_rules: None,
    })
}

async fn configure(
    core: &CoreHandle,
    kind: DeviceKind,
    patch: CameraConfigPatch,
) -> ApiResult<Json<CameraStateDto>> {
    let (camera, config) = prepare_config(core, kind, &patch)?;
    camera.configure(config).await?;
    Ok(Json(camera_state(core, kind)))
}

pub(super) fn prepare_config(
    core: &CoreHandle,
    kind: DeviceKind,
    patch: &CameraConfigPatch,
) -> ApiResult<(CameraHandle, CameraConfig)> {
    let camera = connected_camera(core, kind)?;
    let caps = camera.state().capabilities.ok_or_else(|| {
        ApiProblem::new(ProblemCode::NotConnected, "camera has disconnected")
            .with_reason("camera-disconnected", &[])
    })?;
    Ok((camera, device_config(patch, &caps)?))
}

fn ramp_duration(seconds: f64) -> ApiResult<Duration> {
    if !(0.0..=3600.0).contains(&seconds) {
        return Err(ApiProblem::validation_one(
            "/durationS",
            "must be between 0 and 3600",
        ));
    }
    Ok(Duration::from_secs_f64(seconds))
}

fn check_cooling(core: &CoreHandle, kind: DeviceKind) -> ApiResult<()> {
    let camera = connected_camera(core, kind)?;
    check_supported(
        camera
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_temperature),
        "cooling",
    )
}

async fn cool(
    core: &CoreHandle,
    kind: DeviceKind,
    req: CoolingRequest,
    wait: PreferWait,
) -> ApiResult<Response> {
    let job = cooling_job(core, kind, &req)?;
    Ok(job_response(core, job, wait).await)
}

pub(super) fn cooling_job(
    core: &CoreHandle,
    kind: DeviceKind,
    req: &CoolingRequest,
) -> ApiResult<JobSnapshot> {
    check_cooling(core, kind)?;
    if !(-80.0..=40.0).contains(&req.target_c) {
        return Err(ApiProblem::validation_one(
            "/targetC",
            "must be between -80 and 40",
        ));
    }
    let profile = core.profiles().active();
    let settings = if kind == DeviceKind::GuideCamera {
        &profile.settings.guide_camera
    } else {
        &profile.settings.camera
    };
    let duration = ramp_duration(req.duration_s.unwrap_or(settings.cooling_duration_s))?;
    Ok(core.cooling_job(kind, req.target_c, duration)?)
}

async fn warm(
    core: &CoreHandle,
    kind: DeviceKind,
    req: WarmingRequest,
    wait: PreferWait,
) -> ApiResult<Response> {
    let job = warming_job(core, kind, &req)?;
    Ok(job_response(core, job, wait).await)
}

pub(super) fn warming_job(
    core: &CoreHandle,
    kind: DeviceKind,
    req: &WarmingRequest,
) -> ApiResult<JobSnapshot> {
    check_cooling(core, kind)?;
    let profile = core.profiles().active();
    let settings = if kind == DeviceKind::GuideCamera {
        &profile.settings.guide_camera
    } else {
        &profile.settings.camera
    };
    let duration = ramp_duration(req.duration_s.unwrap_or(settings.warming_duration_s))?;
    Ok(core.warming_job(kind, duration)?)
}

async fn abort(core: &CoreHandle, kind: DeviceKind) -> ApiResult<Json<CameraStateDto>> {
    let camera = connected_camera(core, kind)?;
    if !camera
        .state()
        .status
        .is_some_and(|status| status.state == CameraActivity::Exposing)
    {
        return Err(
            ApiProblem::new(ProblemCode::InvalidState, "camera is not exposing")
                .with_reason("camera-not-exposing", &[]),
        );
    }
    // Interrupting the actor returns a cancelled exposure to its owning capture job.
    camera.abort().await?;
    Ok(Json(camera_state(core, kind)))
}

// The two camera slots expose separate, typed operations with identical controls.
macro_rules! camera_routes {
    (
        $kind:ident,
        $config:ident $config_path:literal $config_op:literal $config_summary:literal,
        $cool:ident $cool_path:literal $cool_op:literal $cool_summary:literal,
        $warm:ident $warm_path:literal $warm_op:literal $warm_summary:literal,
        $abort:ident $abort_path:literal $abort_op:literal $abort_summary:literal
    ) => {
        #[utoipa::path(patch, path = $config_path, operation_id = $config_op, summary = $config_summary, tag = "devices",
            security(("bearer" = ["control"])), request_body = CameraConfigPatch,
            responses(
                (status = 200, description = "Camera state", body = DeviceStateDto<CameraCapabilitiesDto, CameraStatusDto>),
                (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
                (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
                (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Camera disconnected or busy", body = Problem, content_type = "application/problem+json"),
                (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
                (status = 422, description = "Setting out of range", body = Problem, content_type = "application/problem+json"),
                (status = 501, description = "Setting unsupported", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $config(State(core): State<CoreHandle>, Json(req): Json<CameraConfigPatch>) -> ApiResult<Json<CameraStateDto>> {
            configure(&core, DeviceKind::$kind, req).await
        }

        #[utoipa::path(post, path = $cool_path, operation_id = $cool_op, summary = $cool_summary, tag = "devices",
            security(("bearer" = ["control"])), request_body = CoolingRequest,
            params(("Prefer" = Option<String>, Header, description = "Wait for completion with wait=N, up to 60 seconds")),
            responses(
                (status = 200, description = "Finished job", body = Job),
                (status = 202, description = "Cooling job", body = Job),
                (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
                (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
                (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Camera disconnected or busy", body = Problem, content_type = "application/problem+json"),
                (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
                (status = 422, description = "Invalid ramp parameters", body = Problem, content_type = "application/problem+json"),
                (status = 501, description = "Cooling unsupported", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $cool(State(core): State<CoreHandle>, wait: PreferWait, Json(req): Json<CoolingRequest>) -> ApiResult<Response> {
            cool(&core, DeviceKind::$kind, req, wait).await
        }

        #[utoipa::path(post, path = $warm_path, operation_id = $warm_op, summary = $warm_summary, tag = "devices",
            security(("bearer" = ["control"])), request_body = Option<WarmingRequest>,
            params(("Prefer" = Option<String>, Header, description = "Wait for completion with wait=N, up to 60 seconds")),
            responses(
                (status = 200, description = "Finished job", body = Job),
                (status = 202, description = "Warming job", body = Job),
                (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
                (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
                (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Camera disconnected or busy", body = Problem, content_type = "application/problem+json"),
                (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
                (status = 422, description = "Invalid ramp duration", body = Problem, content_type = "application/problem+json"),
                (status = 501, description = "Warming unsupported", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $warm(State(core): State<CoreHandle>, wait: PreferWait, OptJson(req): OptJson<WarmingRequest>) -> ApiResult<Response> {
            warm(&core, DeviceKind::$kind, req.unwrap_or_default(), wait).await
        }

        #[utoipa::path(post, path = $abort_path, operation_id = $abort_op, summary = $abort_summary, tag = "devices",
            security(("bearer" = ["control"])),
            responses(
                (status = 200, description = "Camera state after abort", body = DeviceStateDto<CameraCapabilitiesDto, CameraStatusDto>),
                (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
                (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
                (status = 409, description = "Camera disconnected or not exposing", body = Problem, content_type = "application/problem+json")
            ))]
        async fn $abort(State(core): State<CoreHandle>) -> ApiResult<Json<CameraStateDto>> {
            abort(&core, DeviceKind::$kind).await
        }
    }
}

camera_routes!(
    Camera,
    configure_main "/devices/camera/config" "patchCameraConfig"
        "Change camera settings such as gain, offset, binning, readout mode or dew heater.",
    cool_main "/devices/camera/cooling" "startCameraCooling"
        "Cool the camera sensor to a target temperature.",
    warm_main "/devices/camera/warming" "startCameraWarming"
        "Warm the camera sensor up gradually, then switch the cooler off.",
    abort_main "/devices/camera/abort" "abortCameraExposure"
        "Abort the running camera exposure."
);

camera_routes!(
    GuideCamera,
    configure_guide "/devices/guide-camera/config" "patchGuideCameraConfig"
        "Change guide camera settings such as gain, offset or binning.",
    cool_guide "/devices/guide-camera/cooling" "startGuideCameraCooling"
        "Cool the guide camera sensor to a target temperature.",
    warm_guide "/devices/guide-camera/warming" "startGuideCameraWarming"
        "Warm the guide camera sensor up gradually, then switch the cooler off.",
    abort_guide "/devices/guide-camera/abort" "abortGuideCameraExposure"
        "Abort the running guide camera exposure."
);

/// Routes for the camera and guide camera.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = RouteTable::new();
    let t = route!(t, PATCH "/devices/camera/config" => configure_main, Scope::Control);
    let t = route!(t, POST "/devices/camera/cooling" => cool_main, Scope::Control);
    let t = route!(t, POST "/devices/camera/warming" => warm_main, Scope::Control);
    let t = route!(t, POST "/devices/camera/abort" => abort_main, Scope::Control);
    let t = route!(t, PATCH "/devices/guide-camera/config" => configure_guide, Scope::Control);
    let t = route!(t, POST "/devices/guide-camera/cooling" => cool_guide, Scope::Control);
    let t = route!(t, POST "/devices/guide-camera/warming" => warm_guide, Scope::Control);
    route!(t, POST "/devices/guide-camera/abort" => abort_guide, Scope::Control)
}

/// OpenAPI operations for both camera slots.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    configure_main,
    cool_main,
    warm_main,
    abort_main,
    configure_guide,
    cool_guide,
    warm_guide,
    abort_guide
))]
pub struct Doc;
