// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Routes of the motorized polar alignment adjuster.

use axum::{extract::State, http::StatusCode, response::Response};
use ferrosky_app::{
    CoreHandle,
    polar::{PaAdjusterOutcome, PaAdjusterStep},
    polar_adjuster::PolarAdjusterServiceError,
};
use ferrosky_proto::{
    Job, PolarAdjusterCalibrateRequest, PolarAdjusterConfigRequest, PolarAdjusterDto,
    PolarAdjusterMoveRequest, PolarAdjusterOutcome, PolarAdjusterStepEvent, PolarControllerAnswer,
    PolarControllerOrders, PolarControllerRequest, Problem, Scope, Timestamp, Uuid,
};
use utoipa::OpenApi;

use crate::extract::{Json, OptJson, PreferWait};
use crate::server::{RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};

/// Operations and payloads of the motorized polar adjuster.
#[derive(OpenApi)]
#[openapi(
    paths(
        get_adjuster,
        configure,
        connect,
        disconnect,
        move_axis,
        stop,
        set_home,
        go_home,
        calibrate,
        announce_controller,
        answer_controller,
        dismiss_controller
    ),
    components(schemas(PolarAdjusterDto, PolarAdjusterStepEvent, PolarControllerOrders))
)]
pub struct Doc;

/// Register the routes of the polar adjuster.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table =
        route!(RouteTable::new(), GET "/polar-alignment/adjuster" => get_adjuster, Scope::Read);
    let table = route!(table, PUT "/polar-alignment/adjuster" => configure, Scope::Admin);
    let table = route!(table, POST "/polar-alignment/adjuster/connect" => connect, Scope::Control);
    let table =
        route!(table, POST "/polar-alignment/adjuster/disconnect" => disconnect, Scope::Control);
    let table = route!(table, POST "/polar-alignment/adjuster/move" => move_axis, Scope::Control);
    let table = route!(table, POST "/polar-alignment/adjuster/stop" => stop, Scope::Control);
    let table = route!(table, POST "/polar-alignment/adjuster/home" => set_home, Scope::Control);
    let table = route!(table, POST "/polar-alignment/adjuster/home/go" => go_home, Scope::Control);
    let table =
        route!(table, POST "/polar-alignment/adjuster/calibrate" => calibrate, Scope::Control);
    let table = route!(table, PUT "/polar-alignment/adjuster/controller" => announce_controller, Scope::Control);
    let table = route!(table, DELETE "/polar-alignment/adjuster/controller" => dismiss_controller, Scope::Control);
    route!(table, POST "/polar-alignment/adjuster/controller/answer" => answer_controller, Scope::Control)
}

impl From<PolarAdjusterServiceError> for ApiProblem {
    fn from(error: PolarAdjusterServiceError) -> Self {
        match error {
            PolarAdjusterServiceError::Device(error) => error.into(),
            PolarAdjusterServiceError::Job(error) => error.into(),
        }
    }
}

/// Convert what the motors did with a measurement.
pub(crate) fn step_dto(
    session_id: Uuid,
    at: jiff::Timestamp,
    sample_index: u64,
    step: &PaAdjusterStep,
    automatic: bool,
) -> PolarAdjusterStepEvent {
    let reason = step.reason.as_ref();
    PolarAdjusterStepEvent {
        session_id,
        at: Timestamp(at),
        sample_index,
        outcome: match step.outcome {
            PaAdjusterOutcome::Started => PolarAdjusterOutcome::Started,
            PaAdjusterOutcome::Moved => PolarAdjusterOutcome::Moved,
            PaAdjusterOutcome::Held => PolarAdjusterOutcome::Held,
            PaAdjusterOutcome::Skipped => PolarAdjusterOutcome::Skipped,
            PaAdjusterOutcome::Failed => PolarAdjusterOutcome::Failed,
            PaAdjusterOutcome::Stopped => PolarAdjusterOutcome::Stopped,
            PaAdjusterOutcome::Finished => PolarAdjusterOutcome::Finished,
        },
        azimuth_arcmin: step.azimuth,
        altitude_arcmin: step.altitude,
        probe: step.probe,
        reason: reason.map(|reason| reason.id.to_string()),
        reason_args: reason.map_or_default(|reason| reason.args.clone()),
        detail: step.detail.clone(),
        automatic,
    }
}

/// Configuration and state of the motorized polar adjuster.
///
/// Also answers without a configured one, with the adjusters to choose from. Serial ports are
/// listed by `GET /system/serial-ports`.
#[utoipa::path(get, path = "/polar-alignment/adjuster", operation_id = "getPolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Adjuster of the active profile", body = PolarAdjusterDto)))]
async fn get_adjuster(State(core): State<CoreHandle>) -> Json<PolarAdjusterDto> {
    Json(core.polar_adjuster().snapshot())
}

/// Choose the motorized polar adjuster of the active profile and its settings.
///
/// The settings in the answer are the ones in force: values outside of the limits of the
/// controller are adapted. The adjuster and its address cannot change while it is connected.
#[utoipa::path(put, path = "/polar-alignment/adjuster", operation_id = "configurePolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["admin"])),
    request_body = PolarAdjusterConfigRequest,
    responses(
        (status = 200, description = "Saved in the profile and sent to a connected adjuster", body = PolarAdjusterDto),
        (status = 409, description = "Connected (`polar-adjuster-connected`), in use (`polar-adjuster-busy`), or a large move cap without confirmation (`polar-adjuster-move-cap-unconfirmed`)", body = Problem, content_type = "application/problem+json"),
        (status = 400, description = "Unusable address or settings", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn configure(
    State(core): State<CoreHandle>,
    Json(request): Json<PolarAdjusterConfigRequest>,
) -> ApiResult<Json<PolarAdjusterDto>> {
    core.polar_adjuster().configure(request).await?;
    Ok(Json(core.polar_adjuster().snapshot()))
}

/// Connect the configured polar adjuster. Moves nothing.
#[utoipa::path(post, path = "/polar-alignment/adjuster/connect", operation_id = "connectPolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Connection started", body = Job),
        (status = 409, description = "Adjuster in use", body = Problem, content_type = "application/problem+json")
    ))]
async fn connect(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = core.polar_adjuster_connect_job()?;
    Ok(job_response(&core, job, wait).await)
}

/// Stop the axes and close the connection to the polar adjuster.
#[utoipa::path(post, path = "/polar-alignment/adjuster/disconnect", operation_id = "disconnectPolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Disconnected", body = PolarAdjusterDto),
        (status = 502, description = "Disconnected, but the axes did not confirm the stop", body = Problem, content_type = "application/problem+json")
    ))]
async fn disconnect(State(core): State<CoreHandle>) -> ApiResult<Json<PolarAdjusterDto>> {
    core.polar_adjuster().disconnect().await?;
    Ok(Json(core.polar_adjuster().snapshot()))
}

/// Move one axis of the polar adjuster by hand.
#[utoipa::path(post, path = "/polar-alignment/adjuster/move", operation_id = "movePolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = PolarAdjusterMoveRequest,
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Move started", body = Job),
        (status = 409, description = "Not connected, in use by a session or another move, guiding active, or mount busy or read-only", body = Problem, content_type = "application/problem+json"),
        (status = 400, description = "Distance out of range (`polar-adjuster-move-range`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn move_axis(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<PolarAdjusterMoveRequest>,
) -> ApiResult<Response> {
    let job = core.polar_adjuster_move_job(request)?;
    Ok(job_response(&core, job, wait).await)
}

/// Stop both axes of the polar adjuster and wait until they rest.
///
/// Cancels a hand move, the way home or a calibration. An alignment session goes on without the
/// motors. Does nothing without a connection.
#[utoipa::path(post, path = "/polar-alignment/adjuster/stop", operation_id = "stopPolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Both axes rest", body = PolarAdjusterDto),
        (status = 502, description = "The stop was sent but not confirmed: an axis may still move", body = Problem, content_type = "application/problem+json")
    ))]
async fn stop(State(core): State<CoreHandle>) -> ApiResult<Json<PolarAdjusterDto>> {
    core.polar_adjuster().stop().await?;
    core.polar().note_motors_stopped();
    Ok(Json(core.polar_adjuster().snapshot()))
}

/// Store the present position of the polar adjuster as home, until it is disconnected.
#[utoipa::path(post, path = "/polar-alignment/adjuster/home", operation_id = "setPolarAdjusterHome", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    responses(
        (status = 200, description = "Home position stored", body = PolarAdjusterDto),
        (status = 409, description = "Not connected or in use", body = Problem, content_type = "application/problem+json")
    ))]
async fn set_home(State(core): State<CoreHandle>) -> ApiResult<Json<PolarAdjusterDto>> {
    core.polar_adjuster().set_home().await?;
    Ok(Json(core.polar_adjuster().snapshot()))
}

/// Return the polar adjuster to its stored home position.
#[utoipa::path(post, path = "/polar-alignment/adjuster/home/go", operation_id = "homePolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Move started", body = Job),
        (status = 409, description = "No home position (`polar-adjuster-no-home`), not connected, in use, guiding active, or mount busy or read-only", body = Problem, content_type = "application/problem+json")
    ))]
async fn go_home(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = core.polar_adjuster_home_job().await?;
    Ok(job_response(&core, job, wait).await)
}

/// Let the controller measure its axes from solved frames and store the result.
///
/// Moves both axes back and forth. The telescope must point north or south, away from the
/// zenith.
#[utoipa::path(post, path = "/polar-alignment/adjuster/calibrate", operation_id = "calibratePolarAdjuster", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body(content = Option<PolarAdjusterCalibrateRequest>),
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Calibration started", body = Job),
        (status = 409, description = "Not connected, in use, no camera or plate solver, guiding active, or mount busy or read-only", body = Problem, content_type = "application/problem+json"),
        (status = 400, description = "Exposure, binning or steps out of range", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "The adjuster has no calibration (`polar-adjuster-cannot-calibrate`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn calibrate(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    OptJson(request): OptJson<PolarAdjusterCalibrateRequest>,
) -> ApiResult<Response> {
    let job = core.polar_adjuster_calibrate_job(request.unwrap_or_default())?;
    Ok(job_response(&core, job, wait).await)
}

/// Announce a program that moves the axes itself, for the adjuster kind `external`.
///
/// Repeat it at least every 5 seconds as a sign of life; the answer says what to do now. After 15
/// seconds of silence the program counts as gone. When `stop` is true, stop both axes and repeat
/// the call with `stopped: true` until `stop` is false again.
#[utoipa::path(put, path = "/polar-alignment/adjuster/controller", operation_id = "announcePolarController", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    request_body = PolarControllerRequest,
    responses(
        (status = 200, description = "The open request, if there is one, and whether to stop", body = PolarControllerOrders),
        (status = 400, description = "Unusable name (`polar-controller-name`)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Another program is there already (`polar-controller-taken`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn announce_controller(
    State(core): State<CoreHandle>,
    Json(request): Json<PolarControllerRequest>,
) -> ApiResult<Json<PolarControllerOrders>> {
    Ok(Json(core.polar_adjuster().announce_controller(request)?))
}

/// Answer the open request once the axes rest again.
///
/// Repeating the same answer is fine.
#[utoipa::path(post, path = "/polar-alignment/adjuster/controller/answer", operation_id = "answerPolarController", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    request_body = PolarControllerAnswer,
    responses(
        (status = 200, description = "Accepted", body = PolarControllerOrders),
        (status = 409, description = "The request was answered differently, withdrawn or never made (`polar-controller-request-closed`)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed", body = Problem, content_type = "application/problem+json")
    ))]
async fn answer_controller(
    State(core): State<CoreHandle>,
    Json(answer): Json<PolarControllerAnswer>,
) -> ApiResult<Json<PolarControllerOrders>> {
    Ok(Json(core.polar_adjuster().answer_controller(answer)?))
}

/// Say goodbye as the program that moves the axes. An open request ends without the motors.
#[utoipa::path(delete, path = "/polar-alignment/adjuster/controller", operation_id = "dismissPolarController", tag = "polar-alignment",
    security(("bearer" = ["control"])),
    responses((status = 204, description = "The program is no longer listed")))]
async fn dismiss_controller(State(core): State<CoreHandle>) -> StatusCode {
    core.polar_adjuster().dismiss_controller();
    StatusCode::NO_CONTENT
}
