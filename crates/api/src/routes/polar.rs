// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment session routes and event payloads.

use axum::{extract::State, http::StatusCode, response::Response};
use ferrosky_app::{
    CoreHandle,
    polar::{
        ErrorDetail, PaEstimation, PaMeasurement, PaMeasurementStatus, PaMethod, PaStep, PolarEnd,
        PolarEndReason as AppEndReason, PolarEvent, PolarServiceError, PolarSessionPhase,
        PolarSessionSnapshot,
    },
};
use ferrosky_proto::{
    PolarCorrectionDto, PolarEndReason, PolarEndedEvent, PolarEstimation, PolarFrameEvent,
    PolarMeasurementEvent, PolarMeasurementStatus, PolarMethod, PolarOverlayDto,
    PolarProgressEvent, PolarReferenceStarRequest, PolarSessionDto, PolarSessionStatus,
    PolarStartPosition, PolarStartRequest, PolarStep, PolarStepEvent, Problem, ProblemCode, Scope,
    Timestamp, Uuid,
};
use utoipa::OpenApi;

use super::polar_adjuster::step_dto;
use crate::extract::{Json, Path};
use crate::server::{BASE_PATH, RouteTable, created};
use crate::{ApiProblem, ApiResult, route};

/// Polar alignment REST operations and payload schemas.
#[derive(OpenApi)]
#[openapi(
    paths(
        start_session,
        get_active_session,
        get_session,
        pause_session,
        resume_session,
        select_reference_star,
        stop_session
    ),
    components(schemas(
        PolarStartRequest,
        PolarStartPosition,
        PolarReferenceStarRequest,
        PolarSessionDto,
        PolarSessionStatus,
        PolarStep,
        PolarStepEvent,
        PolarProgressEvent,
        PolarMeasurementEvent,
        PolarEstimation,
        PolarMethod,
        PolarMeasurementStatus,
        PolarFrameEvent,
        PolarOverlayDto,
        PolarCorrectionDto,
        PolarEndedEvent,
        PolarEndReason
    ))
)]
pub struct Doc;

/// Register the polar alignment session routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/polar-alignment/sessions" => start_session, Scope::Control);
    let table =
        route!(table, GET "/polar-alignment/sessions/active" => get_active_session, Scope::Read);
    let table = route!(table, GET "/polar-alignment/sessions/{id}" => get_session, Scope::Read);
    let table =
        route!(table, POST "/polar-alignment/sessions/{id}/pause" => pause_session, Scope::Control);
    let table = route!(table, POST "/polar-alignment/sessions/{id}/resume" => resume_session, Scope::Control);
    let table = route!(table, POST "/polar-alignment/sessions/{id}/reference-star" => select_reference_star, Scope::Control);
    route!(table, DELETE "/polar-alignment/sessions/{id}" => stop_session, Scope::Control)
}

impl From<PolarServiceError> for ApiProblem {
    fn from(error: PolarServiceError) -> Self {
        match error {
            PolarServiceError::NotFound => Self::new(ProblemCode::NotFound, error.to_string()),
            PolarServiceError::Conflict => Self::new(ProblemCode::InvalidState, error.to_string())
                .with_reason("polar-session-conflict", &[]),
            PolarServiceError::Invalid(message) => Self::validation_one("", message),
            PolarServiceError::Refused(reason, message) => {
                Self::validation_one("", message).with_reason(reason, &[])
            }
            PolarServiceError::Job(error) => error.into(),
        }
    }
}

fn step_kind(step: PaStep) -> PolarStep {
    match step {
        PaStep::Measuring1 => PolarStep::Measuring1,
        PaStep::Measuring2 => PolarStep::Measuring2,
        PaStep::Measuring3 => PolarStep::Measuring3,
        PaStep::Adjusting => PolarStep::Adjusting,
        PaStep::Verifying => PolarStep::Verifying,
        PaStep::Finished => PolarStep::Finished,
    }
}

/// Convert an alignment step payload.
pub(crate) fn step_event_dto(session_id: Uuid, step: PaStep, index: u32) -> PolarStepEvent {
    PolarStepEvent {
        session_id,
        step: step_kind(step),
        index,
    }
}

/// Convert an operator-facing progress payload.
pub(crate) fn progress_event_dto(
    session_id: Uuid,
    status: &str,
    fraction: Option<f64>,
) -> PolarProgressEvent {
    PolarProgressEvent {
        session_id,
        status: status.to_owned(),
        fraction,
    }
}

/// Convert a measurement and its diagnostics from domain angles.
pub(crate) fn measurement_event_dto(
    core: &CoreHandle,
    session_id: Uuid,
    at: Option<jiff::Timestamp>,
    measurement: &PaMeasurement,
) -> PolarMeasurementEvent {
    let [azimuth_turns, altitude_turns] = measurement.error.map_or([None; 2], |error| {
        core.profiles().active().settings.telescope.knob_turns(
            error.azimuth.arcmin(),
            error.altitude.arcmin(),
            measurement.northern,
        )
    });
    PolarMeasurementEvent {
        session_id,
        sample_index: measurement.sample_index,
        at: at.map(Timestamp),
        initial_azimuth_error_arcmin: Some(measurement.initial.azimuth.arcmin()),
        initial_altitude_error_arcmin: Some(measurement.initial.altitude.arcmin()),
        initial_total_error_arcmin: Some(measurement.initial.total().arcmin()),
        azimuth_error_arcmin: measurement.error.map(|error| error.azimuth.arcmin()),
        altitude_error_arcmin: measurement.error.map(|error| error.altitude.arcmin()),
        total_error_arcmin: measurement.error.map(|error| error.total().arcmin()),
        azimuth_turns,
        altitude_turns,
        initial_error_large: measurement.initial_error_large,
        initial_error_huge: measurement.initial_error_huge,
        declination_spread_large: measurement.declination_spread_large,
        declination_spread_arcsec: measurement.declination_spread_arcsec,
        turn_mismatch_deg: measurement
            .turn_mismatch
            .map(ferrosky_core::units::Angle::deg),
        near_east_west: measurement.near_east_west,
        distance_to_east_west_deg: measurement.distance_to_east_west_deg,
        tolerance_arcmin: measurement.tolerance.arcmin(),
        consecutive_below_tolerance: measurement.consecutive_below_tolerance,
        auto_finish_met: measurement.auto_finish_met,
        northern: measurement.northern,
        estimation: match measurement.estimation {
            PaEstimation::Continuous => PolarEstimation::Continuous,
            PaEstimation::ThreePoint => PolarEstimation::ThreePoint,
            PaEstimation::Pole => PolarEstimation::Pole,
        },
        status: match measurement.status {
            PaMeasurementStatus::Valid => PolarMeasurementStatus::Valid,
            PaMeasurementStatus::Unstable => PolarMeasurementStatus::Unstable,
            PaMeasurementStatus::CaptureFailed => PolarMeasurementStatus::CaptureFailed,
        },
    }
}

/// Convert a frame reference and its optional correction geometry.
pub(crate) fn frame_event_dto(
    session_id: Uuid,
    image_id: Uuid,
    reference_star: Option<[f64; 2]>,
    correction: Option<ErrorDetail>,
    arcsec_per_px: Option<f64>,
) -> PolarFrameEvent {
    PolarFrameEvent {
        session_id,
        image_id,
        overlay: reference_star.map(|reference_star_px| PolarOverlayDto {
            reference_star_px,
            arcsec_per_px,
            correction: correction.map(|correction| PolarCorrectionDto {
                origin: correction.origin,
                altitude: correction.altitude,
                azimuth: correction.azimuth,
                total: correction.total,
            }),
        }),
    }
}

/// Convert the terminal result of an alignment session.
pub(crate) fn ended_event_dto(
    core: &CoreHandle,
    session_id: Uuid,
    end: &PolarEnd,
) -> PolarEndedEvent {
    let reason = end.error.as_ref().and_then(|error| error.reason.as_ref());
    PolarEndedEvent {
        session_id,
        reason: match end.reason {
            AppEndReason::Completed => PolarEndReason::Completed,
            AppEndReason::Cancelled => PolarEndReason::Cancelled,
            AppEndReason::Failed => PolarEndReason::Failed,
        },
        achieved: end.achieved,
        final_measurement: end.final_measurement.as_ref().map(|measurement| {
            measurement_event_dto(core, session_id, end.measured_at, measurement)
        }),
        error: end.error.as_ref().map(|error| error.message.clone()),
        error_reason: reason.map(|reason| reason.id.to_string()),
        error_reason_args: reason.map_or_default(|reason| reason.args.clone()),
    }
}

/// Convert the current alignment session state for REST.
pub(crate) fn session_dto(core: &CoreHandle, session: &PolarSessionSnapshot) -> PolarSessionDto {
    let id = session.id;
    let status = match session.phase {
        PolarSessionPhase::Running => PolarSessionStatus::Running,
        PolarSessionPhase::Paused => PolarSessionStatus::Paused,
        PolarSessionPhase::Ended => PolarSessionStatus::Ended,
    };
    let (step, index) = match session.step.as_deref() {
        Some(PolarEvent::Step { step, index, .. }) => (step_kind(*step), *index),
        _ => (PolarStep::Measuring1, 1),
    };
    let progress = match session.progress.as_deref() {
        Some(PolarEvent::Progress {
            status, fraction, ..
        }) => Some(progress_event_dto(id, status, *fraction)),
        _ => None,
    };
    let measurement = match session.measurement.as_deref() {
        Some(PolarEvent::Measurement {
            measurement, at, ..
        }) => Some(measurement_event_dto(core, id, Some(*at), measurement)),
        _ => None,
    };
    let frame = match session.frame.as_deref() {
        Some(PolarEvent::Frame {
            image_id,
            reference_star,
            correction,
            scale_arcsec_per_px,
            ..
        }) => Some(frame_event_dto(
            id,
            *image_id,
            *reference_star,
            *correction,
            *scale_arcsec_per_px,
        )),
        _ => None,
    };
    let adjuster = match session.adjuster.as_deref() {
        Some(PolarEvent::Adjuster {
            at,
            sample_index,
            step,
            automatic,
            ..
        }) => Some(step_dto(id, *at, *sample_index, step, *automatic)),
        _ => None,
    };
    PolarSessionDto {
        id,
        job_id: session.job_id,
        method: match session.method {
            PaMethod::ThreePoint => PolarMethod::ThreePoint,
            PaMethod::Pole => PolarMethod::Pole,
        },
        status,
        step: if status == PolarSessionStatus::Ended {
            PolarStep::Finished
        } else {
            step
        },
        index,
        progress,
        measurement,
        frame,
        adjuster,
        ended: session
            .result
            .as_deref()
            .map(|end| ended_event_dto(core, id, end)),
    }
}

/// Start a polar alignment session, which takes images and may move the mount.
#[utoipa::path(post, path = "/polar-alignment/sessions", operation_id = "startPolarSession", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    request_body = PolarStartRequest,
    responses(
        (status = 201, description = "Alignment session started", body = PolarSessionDto, headers(("Location" = String, description = "Session URL"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Session or device resource conflict", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn start_session(
    State(core): State<CoreHandle>,
    Json(request): Json<PolarStartRequest>,
) -> ApiResult<Response> {
    let session = core.start_polar(request)?;
    Ok(created(
        &format!("{BASE_PATH}/polar-alignment/sessions/{}", session.id),
        &session_dto(&core, &session),
    ))
}

/// The session that runs or is paused, for a client that connects during an alignment.
#[utoipa::path(get, path = "/polar-alignment/sessions/active", operation_id = "getActivePolarSession", tag = "polar-alignment",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Alignment session state", body = PolarSessionDto),
        (status = 404, description = "No session is active (`polar-session-none`)", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_active_session(State(core): State<CoreHandle>) -> ApiResult<Json<PolarSessionDto>> {
    core.polar()
        .active()
        .map(|session| Json(session_dto(&core, &session)))
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::NotFound, "no polar alignment is active")
                .with_reason("polar-session-none", &[])
        })
}

/// Progress and measured polar alignment error of a session.
#[utoipa::path(get, path = "/polar-alignment/sessions/{id}", operation_id = "getPolarSession", tag = "polar-alignment",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Session identifier")),
    responses(
        (status = 200, description = "Alignment session state", body = PolarSessionDto),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown session", body = Problem, content_type = "application/problem+json")
    )
)]
async fn get_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<PolarSessionDto>> {
    Ok(Json(session_dto(&core, &core.polar().get(id)?)))
}

/// Pause a polar alignment session.
#[utoipa::path(post, path = "/polar-alignment/sessions/{id}/pause", operation_id = "pausePolarSession", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session identifier")),
    responses(
        (status = 204, description = "Pause requested"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown session", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Session or device resource conflict", body = Problem, content_type = "application/problem+json")
    )
)]
async fn pause_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    core.polar().pause(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Resume a paused polar alignment session.
#[utoipa::path(post, path = "/polar-alignment/sessions/{id}/resume", operation_id = "resumePolarSession", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session identifier")),
    responses(
        (status = 204, description = "Session resumed"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown session", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Session or device resource conflict", body = Problem, content_type = "application/problem+json")
    )
)]
async fn resume_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    core.polar().resume(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Choose the star to follow while adjusting polar alignment.
#[utoipa::path(post, path = "/polar-alignment/sessions/{id}/reference-star", operation_id = "selectPolarReferenceStar", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session identifier")),
    request_body = PolarReferenceStarRequest,
    responses(
        (status = 204, description = "Reference-star selection requested"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown session", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Session or device resource conflict", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn select_reference_star(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    Json(request): Json<PolarReferenceStarRequest>,
) -> ApiResult<StatusCode> {
    for (position, pointer) in [(request.x, "/x"), (request.y, "/y")] {
        if !position.is_finite() || position < 0.0 {
            return Err(ApiProblem::validation_one(
                pointer,
                "must be finite and non-negative",
            ));
        }
    }
    core.polar().select_reference(id, [request.x, request.y])?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stop a polar alignment session.
#[utoipa::path(delete, path = "/polar-alignment/sessions/{id}", operation_id = "stopPolarSession", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("id" = Uuid, Path, description = "Session identifier")),
    responses(
        (status = 204, description = "Stop requested"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown session", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Session or device resource conflict", body = Problem, content_type = "application/problem+json")
    )
)]
async fn stop_session(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    core.polar().stop(id)?;
    Ok(StatusCode::NO_CONTENT)
}
