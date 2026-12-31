// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guider controls, telemetry, and guide-frame access.

use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use ferrosky_app::{
    CoreHandle,
    guider::{DitherOverrides, GuideLogError},
    jobs::{JobSnapshot, ResourceId},
};
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_guiding::{
    AdvancedGuider, AlertSeverity, CalibrationInfo, GuideFrameSnapshot, GuideStepRecord,
    GuideTimingInfo, GuiderAlert, GuiderError, GuiderSettingDescriptor, GuiderSource, GuiderState,
    LockPosition, PulseDirection, RmsMeta, SettleProgress, SettleReport, SettleSpec, StarInfo,
    StarLostInfo, rms::rms_of_steps,
};
use ferrosky_proto::{
    CalibrationDto, CalibrationPointDto, DarkLibraryDto, DarkLibraryRequest, DitherRequest,
    GuideFrameDto, GuideLogDto, GuideLogFileDto, GuideLogSamplesDto, GuideLogSamplesQuery,
    GuidePointDto, GuidePulseTimingDto, GuideRmsDto, GuideStarDto, GuideStarLostDto, GuideStepDto,
    GuideStepTimingDto, GuideStepsDto, GuideTimingDto, GuiderAlertDto, GuiderAlertSeverity,
    GuiderConnectionRequest, GuiderHistoryDto, GuiderHistoryQuery, GuiderSettingDto,
    GuiderSettingsDto, GuiderSettingsPatch, GuiderSourceDto, GuiderStartRequest, GuiderStateDto,
    GuiderStateKind, Job, LockPositionRequest, Problem, ProblemCode, PulseDirectionDto, Scope,
    SettleDto, SettleProgressDto, SettleRequest, SettleResultDto, StarImageQuery,
    StarSelectRequest, StarSelectionDto, StepsQuery, Timestamp, Uuid,
};
use serde::Serialize;
use serde_json::Value;

use crate::extract::{Json, Path, PreferWait, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::images::{BinaryBody, channel_body, disposition, pixels_response, stream_file};
use crate::server::{RouteTable, job_response};

/// Register the guider routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/guider" => get_guider, Scope::Read);
    let table = route!(table, GET "/guider/state" => get_state, Scope::Read);
    let table = route!(table, POST "/guider/connection" => connect, Scope::Control);
    let table = route!(table, DELETE "/guider/connection" => disconnect, Scope::Control);
    let table = route!(table, POST "/guider/loop" => start_loop, Scope::Control);
    let table = route!(table, POST "/guider/start" => start, Scope::Control);
    let table = route!(table, POST "/guider/stop" => stop, Scope::Control);
    let table = route!(table, POST "/guider/pause" => pause, Scope::Control);
    let table = route!(table, POST "/guider/resume" => resume, Scope::Control);
    let table = route!(table, POST "/guider/dither" => dither, Scope::Control);
    let table = route!(table, POST "/guider/settle" => settle, Scope::Control);
    let table = route!(table, GET "/guider/calibration" => get_calibration, Scope::Read);
    let table = route!(table, DELETE "/guider/calibration" => clear_calibration, Scope::Control);
    let table = route!(table, GET "/guider/lock-position" => get_lock_position, Scope::Read);
    let table = route!(table, PUT "/guider/lock-position" => set_lock_position, Scope::Control);
    let table = route!(table, POST "/guider/star" => select_star, Scope::Control);
    let table = route!(table, GET "/guider/star/image" => star_image, Scope::Read);
    let table = route!(table, GET "/guider/steps" => get_steps, Scope::Read);
    let table = route!(table, GET "/guider/history" => get_history, Scope::Read);
    let table = route!(table, GET "/guider/frame" => get_frame, Scope::Read);
    let table = route!(table, GET "/guider/settings" => get_settings, Scope::Read);
    let table = route!(table, PATCH "/guider/settings" => set_settings, Scope::Control);
    let table = route!(table, GET "/guider/dark-library" => get_dark_library, Scope::Read);
    let table = route!(table, POST "/guider/dark-library" => build_dark_library, Scope::Control);
    let table = route!(table, GET "/guider/logs" => get_logs, Scope::Read);
    // guide log viewer (T79)
    let table = route!(table, GET "/guider/logs/{name}" => get_guide_log, Scope::Read);
    let table =
        route!(table, GET "/guider/logs/{name}/sessions/{n}" => get_guide_log_samples, Scope::Read);
    route!(table, GET "/guider/logs/{name}/file" => get_guide_log_file, Scope::Read)
}

/// OpenAPI operations for the guider routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    get_guider,
    get_state,
    connect,
    disconnect,
    start_loop,
    start,
    stop,
    pause,
    resume,
    dither,
    settle,
    get_calibration,
    clear_calibration,
    get_lock_position,
    set_lock_position,
    select_star,
    star_image,
    get_steps,
    get_history,
    get_frame,
    get_settings,
    set_settings,
    get_dark_library,
    build_dark_library,
    get_logs,
    get_guide_log,
    get_guide_log_samples,
    get_guide_log_file
))]
pub struct Doc;

fn source_dto(source: GuiderSource) -> GuiderSourceDto {
    match source {
        GuiderSource::Internal => GuiderSourceDto::Internal,
        GuiderSource::Phd2 => GuiderSourceDto::Phd2,
        GuiderSource::Direct => GuiderSourceDto::Direct,
        GuiderSource::Simulator => GuiderSourceDto::Simulator,
        GuiderSource::Peer => GuiderSourceDto::Peer,
        GuiderSource::Mgen2 => GuiderSourceDto::Mgen2,
        GuiderSource::Mgen3 => GuiderSourceDto::Mgen3,
    }
}

fn domain_source(source: GuiderSourceDto) -> GuiderSource {
    match source {
        GuiderSourceDto::Internal => GuiderSource::Internal,
        GuiderSourceDto::Phd2 => GuiderSource::Phd2,
        GuiderSourceDto::Direct => GuiderSource::Direct,
        GuiderSourceDto::Simulator => GuiderSource::Simulator,
        GuiderSourceDto::Peer => GuiderSource::Peer,
        GuiderSourceDto::Mgen2 => GuiderSource::Mgen2,
        GuiderSourceDto::Mgen3 => GuiderSource::Mgen3,
    }
}

fn state_kind(state: GuiderState) -> GuiderStateKind {
    match state {
        GuiderState::Disconnected => GuiderStateKind::Disconnected,
        GuiderState::Connecting => GuiderStateKind::Connecting,
        GuiderState::Stopped => GuiderStateKind::Stopped,
        GuiderState::Looping => GuiderStateKind::Looping,
        GuiderState::Selected => GuiderStateKind::Selected,
        GuiderState::Calibrating => GuiderStateKind::Calibrating,
        GuiderState::Guiding => GuiderStateKind::Guiding,
        GuiderState::LostLock => GuiderStateKind::LostLock,
        GuiderState::Reacquiring => GuiderStateKind::Reacquiring,
        GuiderState::Paused => GuiderStateKind::Paused,
        GuiderState::Failed => GuiderStateKind::Failed,
    }
}

fn direction_dto(direction: PulseDirection) -> PulseDirectionDto {
    match direction {
        PulseDirection::North => PulseDirectionDto::North,
        PulseDirection::South => PulseDirectionDto::South,
        PulseDirection::East => PulseDirectionDto::East,
        PulseDirection::West => PulseDirectionDto::West,
    }
}

fn point_dto(position: LockPosition) -> GuidePointDto {
    GuidePointDto {
        x: position.x,
        y: position.y,
    }
}

fn star_dto(star: &StarInfo) -> GuideStarDto {
    GuideStarDto {
        x: star.x,
        y: star.y,
        snr: star.snr,
        mass: star.mass,
        hfd: star.hfd,
        is_primary: star.is_primary,
        used: star.used,
        weight: star.weight,
        reject_reason: star.reject_reason.clone(),
    }
}

fn timing_dto(timing: &GuideTimingInfo) -> GuideTimingDto {
    GuideTimingDto {
        fps: timing.fps,
        cycle_ms: timing.cycle_ms,
        camera_ms: timing.camera_ms,
        processing_ms: timing.processing_ms,
        frame_to_pulse_ms: timing.frame_to_pulse_ms,
        pulse_ms: timing.pulse_ms,
        last_processing_ms: timing.last_processing_ms,
        last_frame_to_pulse_ms: timing.last_frame_to_pulse_ms,
    }
}

fn rms_dto(rms: &RmsMeta, samples: u32) -> GuideRmsDto {
    GuideRmsDto {
        ra_px: rms.ra_px,
        dec_px: rms.dec_px,
        total_px: rms.total_px,
        ra_arcsec: rms.ra_arcsec,
        dec_arcsec: rms.dec_arcsec,
        total_arcsec: rms.total_arcsec,
        peak_ra_px: rms.peak_ra,
        peak_dec_px: rms.peak_dec,
        samples,
    }
}

/// The user's own name for the guide camera, when the guider uses the one of its slot.
fn camera_name(core: &CoreHandle, name: String) -> String {
    let slot = core.equipment().summary(DeviceKind::GuideCamera);
    if !slot.connected || slot.name.as_deref() != Some(name.as_str()) {
        return name;
    }
    slot.device_id
        .and_then(|id| core.device_names().get(&id))
        .unwrap_or(name)
}

/// Current REST and WebSocket guider state.
pub(crate) fn state_dto(core: &CoreHandle) -> GuiderStateDto {
    let guider = core.guider();
    let status = guider.status();
    let advanced = guider
        .active()
        .and_then(|active| active.advanced().map(AdvancedGuider::advanced_status));
    let rms = status
        .rms
        .as_ref()
        .map(|rms| rms_dto(rms, status.rms_samples));
    GuiderStateDto {
        source: guider
            .source()
            .or_else(|| (status.state == GuiderState::Connecting).then_some(status.source))
            .map(source_dto),
        state: state_kind(status.state),
        connected: status.connected,
        camera_name: status.camera_name.map(|name| camera_name(core, name)),
        exposure_s: status.exposure_s,
        pixel_scale_arcsec: status.pixel_scale_arcsec,
        frame_number: status.frame_number,
        rms,
        settling: status.settling,
        settle: status.settle.as_ref().map(settle_progress_dto),
        lock_position: status.lock_position.map(point_dto),
        star: status.star.as_ref().map(star_dto),
        stars_used: status.stars_used,
        calibrated: status.calibrated,
        current_job_id: core.jobs().holder(&ResourceId("guider")),
        last_error: status.last_error,
        last_alert: guider.last_alert().as_ref().map(alert_dto),
        star_lost: guider.last_star_lost().as_ref().map(star_lost_dto),
        last_step_seq: guider.last_step_seq(),
        timing: advanced
            .as_ref()
            .and_then(|advanced| advanced.timing.as_ref())
            .map(timing_dto),
    }
}

/// Convert a recorded guide correction for REST history and WebSocket events.
pub(crate) fn step_dto(step: &GuideStepRecord) -> GuideStepDto {
    let scale = step.pixel_scale_arcsec;
    GuideStepDto {
        seq: step.seq,
        at: Timestamp(step.time),
        elapsed_s: step.elapsed_s,
        frame: step.frame,
        dx: step.dx,
        dy: step.dy,
        ra_distance_raw: step.ra_distance_raw,
        dec_distance_raw: step.dec_distance_raw,
        ra_distance_guide: step.ra_distance_guide,
        dec_distance_guide: step.dec_distance_guide,
        ra_arcsec: scale.map(|scale| step.ra_distance_raw * scale),
        dec_arcsec: scale.map(|scale| step.dec_distance_raw * scale),
        ra_direction: step.ra_direction.map(direction_dto),
        ra_duration_ms: step.ra_duration_ms,
        ra_limited: step.ra_limited,
        dec_direction: step.dec_direction.map(direction_dto),
        dec_duration_ms: step.dec_duration_ms,
        dec_limited: step.dec_limited,
        star_mass: step.star_mass,
        snr: step.snr,
        hfd: step.hfd,
        stars_used: step.stars_used,
        settling: step.settling,
        error_code: step.error_code,
        timing: step.timing.as_ref().map(|timing| GuideStepTimingDto {
            processing_ms: timing.processing_ms,
            frame_to_pulse_ms: timing.frame_to_pulse_ms,
            pulses: timing
                .pulses
                .iter()
                .map(|pulse| GuidePulseTimingDto {
                    commanded_ms: pulse.commanded_ms,
                    elapsed_ms: pulse.elapsed_ms,
                })
                .collect(),
        }),
        rms: None,
    }
}

/// A new step together with the RMS it leads to.
pub(crate) fn measured_step_dto(core: &CoreHandle, step: &GuideStepRecord) -> GuideStepDto {
    let status = core.guider().status();
    GuideStepDto {
        rms: status
            .rms
            .as_ref()
            .map(|rms| rms_dto(rms, status.rms_samples)),
        ..step_dto(step)
    }
}

/// Convert a guide frame's metadata. The samples are served by the image endpoint.
pub(crate) fn frame_dto(frame: &GuideFrameSnapshot, image_id: Option<Uuid>) -> GuideFrameDto {
    GuideFrameDto {
        frame: frame.frame,
        at: Timestamp(frame.time),
        width: frame.width,
        height: frame.height,
        bit_depth: frame.bit_depth,
        lock_position: frame.lock_position.map(point_dto),
        stars: frame.stars.iter().map(star_dto).collect(),
        image_id,
    }
}

/// Convert settle progress for snapshots and events.
pub(crate) fn settle_progress_dto(progress: &SettleProgress) -> SettleProgressDto {
    SettleProgressDto {
        distance_px: progress.distance_px,
        time_s: progress.time_s,
        settle_time_s: progress.settle_time_s,
        star_locked: progress.star_locked,
    }
}

/// Convert a settle report for events and job results.
pub(crate) fn settle_result_dto(report: &SettleReport) -> SettleResultDto {
    SettleResultDto {
        success: report.success,
        error: report.error.clone(),
        total_frames: report.total_frames,
        dropped_frames: report.dropped_frames,
        duration_s: report.duration_s,
    }
}

/// Convert a guider alert.
pub(crate) fn alert_dto(alert: &GuiderAlert) -> GuiderAlertDto {
    let severity = match alert.severity {
        AlertSeverity::Info => GuiderAlertSeverity::Info,
        AlertSeverity::Warning => GuiderAlertSeverity::Warning,
        AlertSeverity::Critical => GuiderAlertSeverity::Critical,
    };
    GuiderAlertDto {
        at: Timestamp(alert.time),
        severity,
        code: alert.code,
        code_name: alert.code_name.clone(),
        title: alert.title.clone(),
        explanation: alert.explanation.clone(),
        fix: alert.fix.clone(),
        detail: alert.detail.clone(),
    }
}

/// Convert the diagnosis of a lost guide star.
pub(crate) fn star_lost_dto(lost: &StarLostInfo) -> GuideStarLostDto {
    GuideStarLostDto {
        at: Timestamp(lost.time),
        frame: lost.frame,
        star_mass: lost.star_mass,
        snr: lost.snr,
        avg_dist_px: lost.avg_dist,
        error_code: lost.error_code,
        status: lost.status.clone(),
    }
}

fn calibration_dto(calibration: Option<CalibrationInfo>) -> CalibrationDto {
    CalibrationDto {
        calibrated: calibration.is_some(),
        at: calibration.as_ref().and_then(|cal| cal.time).map(Timestamp),
        ra_angle_deg: calibration.as_ref().map(|cal| cal.ra_angle_deg),
        dec_angle_deg: calibration.as_ref().map(|cal| cal.dec_angle_deg),
        ra_rate_px_per_s: calibration.as_ref().map(|cal| cal.ra_rate_px_per_s),
        dec_rate_px_per_s: calibration.as_ref().map(|cal| cal.dec_rate_px_per_s),
        ra_rate_arcsec_per_s: calibration
            .as_ref()
            .and_then(|cal| cal.ra_rate_arcsec_per_s),
        dec_rate_arcsec_per_s: calibration
            .as_ref()
            .and_then(|cal| cal.dec_rate_arcsec_per_s),
        orthogonality_error_deg: calibration.as_ref().map(|cal| cal.orthogonality_error_deg),
        declination_deg: calibration.as_ref().and_then(|cal| cal.declination_deg),
        pier_side: calibration.as_ref().and_then(|cal| cal.pier_side.clone()),
        binning: calibration.as_ref().map(|cal| cal.binning),
        ra_steps: calibration.as_ref().map(|cal| cal.ra_steps),
        dec_steps: calibration.as_ref().map(|cal| cal.dec_steps),
        last_issue: calibration.as_ref().and_then(|cal| cal.last_issue.clone()),
        dec_flip_required: calibration
            .as_ref()
            .is_some_and(|cal| cal.dec_flip_required),
        points: calibration.map_or_else(Vec::new, |cal| {
            cal.points
                .into_iter()
                .map(|point| CalibrationPointDto {
                    direction: direction_dto(point.direction),
                    step: point.step,
                    x: point.x,
                    y: point.y,
                })
                .collect()
        }),
    }
}

fn setting_dto(item: GuiderSettingDescriptor) -> GuiderSettingDto {
    GuiderSettingDto {
        name: item.name,
        label: item.label,
        group: item.group,
        description: item.description,
        type_: item.kind,
        value: item.value,
        default_value: item.default_value,
        min: item.min,
        max: item.max,
        unit: item.unit,
        options: item.options,
        requires_reconnect: item.requires_reconnect,
        basic: item.basic,
        depends_on: item.depends_on,
        applies_to: item.applies_to,
    }
}

impl From<GuiderError> for ApiProblem {
    fn from(error: GuiderError) -> Self {
        let code = match error {
            GuiderError::NotConnected => ProblemCode::NotConnected,
            GuiderError::InvalidState(_) | GuiderError::Cancelled => ProblemCode::InvalidState,
            GuiderError::Busy => ProblemCode::ResourceBusy,
            GuiderError::Timeout(_) => ProblemCode::Timeout,
            GuiderError::Unsupported(_) => ProblemCode::NotSupported,
            GuiderError::PeerReadOnly => ProblemCode::PeerReadOnly,
            _ => ProblemCode::DriverError,
        };
        let problem = Self::new(code, error.to_string());
        match error {
            GuiderError::NotConnected => problem.with_reason("guider-not-connected", &[]),
            GuiderError::Busy => problem.with_reason("guider-busy", &[]),
            GuiderError::Cancelled => problem.with_reason("guider-cancelled", &[]),
            GuiderError::PeerReadOnly => problem.with_reason("peer-read-only", &[]),
            GuiderError::InvalidState(detail) => {
                problem.with_reason("guider-invalid-state", &[("detail", detail)])
            }
            GuiderError::Unsupported(detail) => {
                problem.with_reason("guider-unsupported", &[("detail", detail)])
            }
            GuiderError::Timeout(detail) => {
                problem.with_reason("guider-timeout", &[("detail", detail)])
            }
            GuiderError::Failed(detail) => {
                problem.with_reason("guider-failed", &[("detail", detail)])
            }
            _ => problem,
        }
    }
}

/// Encode the typed result saved with a guider job.
pub(super) fn job_value(value: impl Serialize) -> Result<Value, GuiderError> {
    serde_json::to_value(value).map_err(|error| GuiderError::Failed(error.to_string()))
}

fn validate_number(pointer: &str, value: f64, min: f64, max: f64) -> ApiResult<()> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(ApiProblem::validation_one(
            pointer,
            format!("must be in {min}..={max}"),
        ))
    }
}

fn settle_spec(settle: Option<SettleDto>) -> ApiResult<Option<SettleSpec>> {
    settle
        .map(|settle| {
            validate_number("/settle/pixels", settle.pixels, 0.1, 50.0)?;
            validate_number("/settle/timeS", settle.time_s, 0.0, 600.0)?;
            validate_number("/settle/timeoutS", settle.timeout_s, 1.0, 3600.0)?;
            if settle.time_s > settle.timeout_s {
                return Err(ApiProblem::validation_one(
                    "/settle/timeS",
                    "must not exceed timeoutS",
                ));
            }
            Ok(SettleSpec {
                pixels: settle.pixels,
                time_s: settle.time_s,
                timeout_s: settle.timeout_s,
            })
        })
        .transpose()
}

/// Validate the crop size shared by the guide star image endpoints.
pub(super) fn star_image_size(size: Option<u32>) -> ApiResult<u32> {
    let size = size.unwrap_or(32);
    if !(15..=512).contains(&size) {
        return Err(ApiProblem::validation_one("/size", "must be in 15..=512"));
    }
    Ok(size)
}

fn validate_position(x: f64, y: f64) -> ApiResult<()> {
    for (value, pointer) in [(x, "/x"), (y, "/y")] {
        if !value.is_finite() || value < 0.0 {
            return Err(ApiProblem::validation_one(
                pointer,
                "must be finite and non-negative",
            ));
        }
    }
    Ok(())
}

fn blocking_error(error: &tokio::task::JoinError) -> ApiProblem {
    tracing::error!(%error, "guider blocking task failed");
    ApiProblem::new(ProblemCode::Internal, "guider operation could not finish")
}

/// Guider status: connection, guiding state and statistics.
#[utoipa::path(get, path = "/guider", operation_id = "getGuider", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guider state", body = GuiderStateDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_guider(State(core): State<CoreHandle>) -> Json<GuiderStateDto> {
    Json(state_dto(&core))
}

/// Current autoguiding state, such as looping, calibrating, guiding or paused.
#[utoipa::path(get, path = "/guider/state", operation_id = "getGuiderState", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guider state", body = GuiderStateDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_state(State(core): State<CoreHandle>) -> Json<GuiderStateDto> {
    Json(state_dto(&core))
}

/// Connect the autoguider (built-in guider, PHD2, direct dithering or the group leader).
#[utoipa::path(post, path = "/guider/connection", operation_id = "connectGuider", tag = "guider",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = GuiderConnectionRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "Guider connection job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn connect(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<GuiderConnectionRequest>,
) -> ApiResult<Response> {
    let job = core.guider_job("guider.connect", move |guider, ct| async move {
        guider
            .connect(request.source.map(domain_source), ct)
            .await?;
        Ok(Value::Null)
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// Disconnect the autoguider.
#[utoipa::path(delete, path = "/guider/connection", operation_id = "disconnectGuider", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guider disconnected"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn disconnect(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().disconnect().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Start continuous guide camera exposures without guiding (looping).
#[utoipa::path(post, path = "/guider/loop", operation_id = "startGuiderLoop", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guide exposures started"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start_loop(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().start_looping().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Start autoguiding, calibrating first when needed, and wait until it has settled.
#[utoipa::path(post, path = "/guider/start", operation_id = "startGuiding", tag = "guider",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = GuiderStartRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "Guiding job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<GuiderStartRequest>,
) -> ApiResult<Response> {
    let job = start_job(&core, &request)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn start_job(core: &CoreHandle, request: &GuiderStartRequest) -> ApiResult<JobSnapshot> {
    let settle = settle_spec(request.settle)?;
    let force_calibration = request.force_calibration;
    let job = core.guider_job("guider.guide", move |guider, ct| async move {
        let report = guider.start_guiding(force_calibration, settle, ct).await?;
        job_value(settle_result_dto(&report))
    })?;
    Ok(job)
}

/// Stop autoguiding and guide camera looping.
#[utoipa::path(post, path = "/guider/stop", operation_id = "stopGuiding", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guiding stopped"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn stop(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().stop().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Pause autoguiding corrections.
#[utoipa::path(post, path = "/guider/pause", operation_id = "pauseGuiding", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guiding paused"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn pause(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().pause().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Resume paused autoguiding.
#[utoipa::path(post, path = "/guider/resume", operation_id = "resumeGuiding", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guiding resumed"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn resume(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().resume().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Dither: shift the guide position by a few pixels and wait for guiding to settle.
#[utoipa::path(post, path = "/guider/dither", operation_id = "ditherGuider", tag = "guider",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = DitherRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "Dither job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn dither(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<DitherRequest>,
) -> ApiResult<Response> {
    let job = dither_job(&core, &request)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn dither_job(core: &CoreHandle, request: &DitherRequest) -> ApiResult<JobSnapshot> {
    if let Some(pixels) = request.pixels {
        validate_number("/pixels", pixels, 0.0, 100.0)?;
    }
    let request = DitherOverrides {
        pixels: request.pixels,
        ra_only: request.ra_only,
        settle: settle_spec(request.settle)?,
    };
    let job = core.guider_job("guider.dither", move |guider, ct| async move {
        let report = guider.dither(request, ct).await?;
        job_value(settle_result_dto(&report))
    })?;
    Ok(job)
}

/// Wait until guiding has settled within the given limits.
#[utoipa::path(post, path = "/guider/settle", operation_id = "settleGuider", tag = "guider",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = SettleRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "Settle job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn settle(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<SettleRequest>,
) -> ApiResult<Response> {
    let criteria = settle_spec(request.settle)?;
    let job = core.guider_job("guider.settle", move |guider, ct| async move {
        let report = guider.settle(criteria, ct).await?;
        job_value(settle_result_dto(&report))
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// Guider calibration data: rates, angles and orientation.
#[utoipa::path(get, path = "/guider/calibration", operation_id = "getGuiderCalibration", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guide calibration", body = CalibrationDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_calibration(State(core): State<CoreHandle>) -> ApiResult<Json<CalibrationDto>> {
    Ok(Json(calibration_dto(core.guider().calibration()?)))
}

/// Delete the guider calibration so that the next guiding start calibrates again.
#[utoipa::path(delete, path = "/guider/calibration", operation_id = "clearGuiderCalibration", tag = "guider",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Guide calibration cleared"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn clear_calibration(State(core): State<CoreHandle>) -> ApiResult<StatusCode> {
    core.guider().clear_calibration().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Pixel position that the guide star is held at (lock position).
#[utoipa::path(get, path = "/guider/lock-position", operation_id = "getGuiderLockPosition", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Lock position, or null", body = Option<GuidePointDto>),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_lock_position(
    State(core): State<CoreHandle>,
) -> ApiResult<Json<Option<GuidePointDto>>> {
    Ok(Json(core.guider().lock_position()?.map(point_dto)))
}

/// Move the guide lock position to a pixel position on the guide camera.
#[utoipa::path(put, path = "/guider/lock-position", operation_id = "setGuiderLockPosition", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = LockPositionRequest,
    responses(
        (status = 204, description = "Lock position updated"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_lock_position(
    State(core): State<CoreHandle>,
    Json(request): Json<LockPositionRequest>,
) -> ApiResult<StatusCode> {
    validate_position(request.x, request.y)?;
    let point = LockPosition {
        x: request.x,
        y: request.y,
    };
    core.guider()
        .set_lock_position(point, request.exact)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Select the guide star, automatically or near a given pixel position.
#[utoipa::path(post, path = "/guider/star", operation_id = "selectGuideStar", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = StarSelectRequest,
    responses(
        (status = 200, description = "Selected star, or null", body = Option<StarSelectionDto>),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn select_star(
    State(core): State<CoreHandle>,
    Json(request): Json<StarSelectRequest>,
) -> ApiResult<Json<Option<StarSelectionDto>>> {
    let position = match (request.x, request.y) {
        (Some(x), Some(y)) => {
            validate_position(x, y)?;
            Some((x, y))
        }
        (None, None) => None,
        (Some(_), None) => return Err(ApiProblem::validation_one("/y", "required when x is set")),
        (None, Some(_)) => return Err(ApiProblem::validation_one("/x", "required when y is set")),
    };
    let selected = core.guider().select_star(position).await?;
    Ok(Json(selected.map(|selected| StarSelectionDto {
        star: star_dto(&selected.star),
        secondary_stars: selected.secondary_stars,
    })))
}

/// Small cutout image around the current guide star.
#[utoipa::path(get, path = "/guider/star/image", operation_id = "getGuideStarImage", tag = "guider",
    security(("bearer" = ["read"])),
    params(StarImageQuery),
    responses(
        (status = 200, description = "Raw little-endian 16-bit pixels", body = BinaryBody, content_type = "application/vnd.ferrosky.pixels",
            headers(
                ("X-Width" = u32, description = "Width in pixels"),
                ("X-Height" = u32, description = "Height in pixels"),
                ("X-Bit-Depth" = u8, description = "Significant bits per sample"),
                ("X-Sensor-Type" = String, description = "Lowercase sensor type"),
                ("X-Bayer-Offset" = String, description = "Bayer offset as x,y")
            )),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn star_image(
    State(core): State<CoreHandle>,
    Query(query): Query<StarImageQuery>,
) -> ApiResult<Response> {
    let size = star_image_size(query.size)?;
    let guider = core.guider().clone();
    let frame = tokio::task::spawn_blocking(move || guider.star_image(size))
        .await
        .map_err(|error| blocking_error(&error))??;
    let frame = RawFrame {
        width: frame.width,
        height: frame.height,
        bit_depth: u8::try_from(frame.bit_depth)
            .map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))?,
        pixels: Pixels::from_shared(frame.pixels),
        sensor_type: SensorType::Monochrome,
        bayer_offset: (0, 0),
        exposure_start: frame.time,
        exposure_duration: Duration::ZERO,
    };
    Ok(pixels_response(&frame, None))
}

/// Recent guiding corrections and errors since a sequence number, for a live graph.
#[utoipa::path(get, path = "/guider/steps", operation_id = "getGuideSteps", tag = "guider",
    security(("bearer" = ["read"])),
    params(StepsQuery),
    responses(
        (status = 200, description = "Guide steps after a cursor", body = GuideStepsDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_steps(
    State(core): State<CoreHandle>,
    Query(query): Query<StepsQuery>,
) -> Json<GuideStepsDto> {
    let guider = core.guider();
    let after = query.after.unwrap_or_default();
    let (steps, gap) = guider.steps(after, query.effective_limit() as usize);
    let last_seq = steps.last().map_or(after, |step| step.seq);
    Json(GuideStepsDto {
        steps: steps.iter().map(step_dto).collect(),
        last_seq,
        gap,
    })
}

/// Recent guiding history with RMS error statistics.
#[utoipa::path(get, path = "/guider/history", operation_id = "getGuiderHistory", tag = "guider",
    security(("bearer" = ["read"])),
    params(GuiderHistoryQuery),
    responses(
        (status = 200, description = "Recent guide steps and RMS", body = GuiderHistoryDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_history(
    State(core): State<CoreHandle>,
    Query(query): Query<GuiderHistoryQuery>,
) -> Json<GuiderHistoryDto> {
    let steps = core
        .guider()
        .history(query.limit.unwrap_or(100).clamp(1, 2000) as usize);
    Json(history_dto(&steps))
}

fn history_dto(steps: &[GuideStepRecord]) -> GuiderHistoryDto {
    let scale = steps
        .first()
        .and_then(|step| step.pixel_scale_arcsec)
        .filter(|scale| {
            let bits = scale.to_bits();
            steps.iter().all(|step| {
                step.pixel_scale_arcsec
                    .is_some_and(|scale| scale.to_bits() == bits)
            })
        });
    let samples = u32::try_from(steps.len()).unwrap_or(u32::MAX);
    let rms = scale
        .and_then(|scale| rms_of_steps(steps, Some(scale)))
        .as_ref()
        .map(|rms| rms_dto(rms, samples));
    GuiderHistoryDto {
        steps: steps.iter().map(step_dto).collect(),
        rms,
        pixel_scale_arcsec: scale,
    }
}

/// Information about the latest guide camera frame and its image id.
#[utoipa::path(get, path = "/guider/frame", operation_id = "getGuideFrame", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Latest guide frame metadata", body = GuideFrameDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No guide image available", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_frame(State(core): State<CoreHandle>) -> ApiResult<Json<GuideFrameDto>> {
    let (frame, image_id) = core.guider().latest_frame_with_id().ok_or_else(|| {
        ApiProblem::new(ProblemCode::ImageNotFound, "no guide frame is available")
            .with_reason("guide-frame-unavailable", &[])
    })?;
    Ok(Json(frame_dto(&frame, image_id)))
}

/// Autoguider settings such as exposure, aggressiveness and algorithms.
#[utoipa::path(get, path = "/guider/settings", operation_id = "getGuiderSettings", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guider settings", body = GuiderSettingsDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_settings(State(core): State<CoreHandle>) -> ApiResult<Json<GuiderSettingsDto>> {
    let guider = core.guider();
    let source = guider.source().ok_or(GuiderError::NotConnected)?;
    Ok(Json(GuiderSettingsDto {
        source: source_dto(source),
        items: guider.settings()?.into_iter().map(setting_dto).collect(),
    }))
}

/// Change autoguider settings.
#[utoipa::path(patch, path = "/guider/settings", operation_id = "setGuiderSettings", tag = "guider",
    security(("bearer" = ["control"])),
    request_body = GuiderSettingsPatch,
    responses(
        (status = 200, description = "Updated guider settings", body = GuiderSettingsDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn set_settings(
    State(core): State<CoreHandle>,
    Json(request): Json<GuiderSettingsPatch>,
) -> ApiResult<Json<GuiderSettingsDto>> {
    let guider = core.guider().clone();
    let settings = tokio::task::spawn_blocking(move || {
        let source = guider.source().ok_or(GuiderError::NotConnected)?;
        let items = guider
            .set_settings(&request.values)?
            .into_iter()
            .map(setting_dto)
            .collect();
        Ok::<_, GuiderError>(GuiderSettingsDto {
            source: source_dto(source),
            items,
        })
    })
    .await
    .map_err(|error| blocking_error(&error))??;
    Ok(Json(settings))
}

/// Status of the guide camera dark frame library.
#[utoipa::path(get, path = "/guider/dark-library", operation_id = "getGuiderDarkLibrary", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guider dark library state", body = DarkLibraryDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_dark_library(State(core): State<CoreHandle>) -> ApiResult<Json<DarkLibraryDto>> {
    let guider = core.guider().clone();
    let library = tokio::task::spawn_blocking(move || guider.dark_library())
        .await
        .map_err(|error| blocking_error(&error))??;
    Ok(Json(library))
}

/// Capture dark frames for the guide camera over a range of exposure times.
#[utoipa::path(post, path = "/guider/dark-library", operation_id = "buildGuiderDarkLibrary", tag = "guider",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    request_body = DarkLibraryRequest,
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "Dark library job", body = Job, headers(("Location" = String, description = "Job URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn build_dark_library(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<DarkLibraryRequest>,
) -> ApiResult<Response> {
    if !request.min_exposure_s.is_finite() || request.min_exposure_s <= 0.0 {
        return Err(ApiProblem::validation_one(
            "/minExposureS",
            "must be finite and positive",
        ));
    }
    if !request.max_exposure_s.is_finite() || request.max_exposure_s < request.min_exposure_s {
        return Err(ApiProblem::validation_one(
            "/maxExposureS",
            "must be finite and at least minExposureS",
        ));
    }
    if !(1..=50).contains(&request.frames_per_exposure) {
        return Err(ApiProblem::validation_one(
            "/framesPerExposure",
            "must be in 1..=50",
        ));
    }
    let job = core.guider_job("guider.dark-library", move |guider, ct| async move {
        guider.build_dark_library(request, ct).await?;
        Ok(Value::Null)
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// List the guiding log files.
#[utoipa::path(get, path = "/guider/logs", operation_id = "getGuideLogs", tag = "guider",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Guide and debug log files", body = [GuideLogFileDto]),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Guider disconnected, busy or in an incompatible state", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "Operation unsupported", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "Guider operation failed", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Guider operation timed out", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_logs(State(core): State<CoreHandle>) -> ApiResult<Json<Vec<GuideLogFileDto>>> {
    let guider = core.guider().clone();
    let logs = tokio::task::spawn_blocking(move || guider.logs())
        .await
        .map_err(|error| blocking_error(&error))??;
    Ok(Json(logs))
}

// ---- Guide log viewer (T79): `/guider/logs/{name}` ------------------------------------------

impl From<GuideLogError> for ApiProblem {
    fn from(error: GuideLogError) -> Self {
        match error {
            GuideLogError::NotFound(message) => Self::new(ProblemCode::NotFound, message),
            GuideLogError::Invalid(message) => Self::validation_one("/from", message),
            GuideLogError::Io(_) => Self::new(ProblemCode::Internal, error.to_string()),
        }
    }
}

/// Summary of one guiding log with its sessions and calibrations.
#[utoipa::path(get, path = "/guider/logs/{name}", operation_id = "getGuideLog", tag = "guider",
    security(("bearer" = ["read"])),
    params(("name" = String, Path, description = "Log file name from `GET /guider/logs`")),
    responses(
        (status = 200, description = "Sessions, sections and statistics (no rows)", body = GuideLogDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such log", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_guide_log(
    State(core): State<CoreHandle>,
    Path(name): Path<String>,
) -> ApiResult<Json<GuideLogDto>> {
    let guider = core.guider().clone();
    let log = tokio::task::spawn_blocking(move || guider.guide_log(&name))
        .await
        .map_err(|error| blocking_error(&error))??;
    Ok(Json(log))
}

/// Guiding samples of one session in a log, for graphing and analysis.
#[utoipa::path(get, path = "/guider/logs/{name}/sessions/{n}", operation_id = "getGuideLogSamples", tag = "guider",
    security(("bearer" = ["read"])),
    params(
        ("name" = String, Path, description = "Log file name from `GET /guider/logs`"),
        ("n" = u32, Path, description = "Session index"),
        GuideLogSamplesQuery
    ),
    responses(
        (status = 200, description = "Rows (downsampled to `max`) and markers of one section", body = GuideLogSamplesDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such log, session or section", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_guide_log_samples(
    State(core): State<CoreHandle>,
    Path((name, session)): Path<(String, u32)>,
    Query(query): Query<GuideLogSamplesQuery>,
) -> ApiResult<Json<GuideLogSamplesDto>> {
    for (pointer, value) in [("/from", query.from), ("/to", query.to)] {
        if value.is_some_and(|v| !v.is_finite()) {
            return Err(ApiProblem::validation_one(pointer, "must be finite"));
        }
    }
    let guider = core.guider().clone();
    let samples =
        tokio::task::spawn_blocking(move || guider.guide_log_samples(&name, session, &query))
            .await
            .map_err(|error| blocking_error(&error))??;
    Ok(Json(samples))
}

/// Download a guiding log file.
#[utoipa::path(get, path = "/guider/logs/{name}/file", operation_id = "getGuideLogFile", tag = "guider",
    security(("bearer" = ["read"])),
    params(("name" = String, Path, description = "Log file name from `GET /guider/logs`")),
    responses(
        (status = 200, description = "The log file as written", body = String, content_type = "text/plain"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such log", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_guide_log_file(
    State(core): State<CoreHandle>,
    Path(name): Path<String>,
) -> ApiResult<Response> {
    let guider = core.guider().clone();
    let (file, len, opened) = tokio::task::spawn_blocking(move || {
        let (file, path) = guider.guide_log_file(&name)?;
        let opened =
            std::fs::File::open(&path).map_err(|error| GuideLogError::Io(error.to_string()))?;
        let len = opened
            .metadata()
            .map_err(|error| GuideLogError::Io(error.to_string()))?
            .len();
        Ok::<_, GuideLogError>((file, len, opened))
    })
    .await
    .map_err(|error| blocking_error(&error))??;
    // the active log may grow while it is sent: send the length seen now
    let body = if len == 0 {
        Body::empty()
    } else {
        channel_body(stream_file(opened, 0, len - 1))
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition(&file.name));
    if let Ok(value) = HeaderValue::from_str(&len.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_per_sample_scale_and_omits_incomparable_aggregate() {
        let unscaled: GuideStepRecord = serde_json::from_value(serde_json::json!({
            "seq": 1, "time": "2026-11-26T00:00:00Z", "elapsedS": 0, "frame": 1,
            "dx": 0, "dy": 0, "raDistanceRaw": 1, "decDistanceRaw": -1,
            "raDistanceGuide": 0, "decDistanceGuide": 0, "raDurationMs": 0, "raLimited": false,
            "decDurationMs": 0, "decLimited": false, "starMass": 0, "snr": 0, "hfd": 0,
            "starsUsed": 1, "settling": false
        }))
        .unwrap();
        let first = GuideStepRecord {
            pixel_scale_arcsec: Some(2.0),
            ..unscaled.clone()
        };
        let later = GuideStepRecord {
            seq: 2,
            ra_distance_raw: -1.0,
            pixel_scale_arcsec: Some(3.0),
            ..first.clone()
        };

        let history = history_dto(&[first.clone(), later.clone()]);
        assert_eq!(history.steps[0].ra_arcsec, Some(2.0));
        assert_eq!(history.steps[0].dec_arcsec, Some(-2.0));
        assert_eq!(history.steps[1].ra_arcsec, Some(-3.0));
        assert_eq!(history.pixel_scale_arcsec, None);
        assert_eq!(history.rms, None);

        let history = history_dto(&[unscaled, first.clone()]);
        assert_eq!(history.steps[0].ra_arcsec, None);
        assert_eq!(history.steps[1].ra_arcsec, Some(2.0));
        assert_eq!(history.pixel_scale_arcsec, None);
        assert_eq!(history.rms, None);

        let uniform = GuideStepRecord {
            pixel_scale_arcsec: Some(2.0),
            ..later
        };
        let history = history_dto(&[first, uniform]);
        assert_eq!(history.pixel_scale_arcsec, Some(2.0));
        let rms = history.rms.unwrap();
        assert_eq!(rms.samples, 2);
        assert!((rms.ra_arcsec - 2.0).abs() < f64::EPSILON);
    }
}
